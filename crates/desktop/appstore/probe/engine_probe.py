"""Drives the real engine: ``engine_probe.py [step]...``. Without PROBE_RESOURCES it runs on PROBE_RUNTIME, outside
the sandbox, for comparison."""

import difflib
import json
import os
import queue
import re
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

RES = Path(os.environ["PROBE_RESOURCES"])
INSTALLED = os.environ.get("PROBE_RUNTIME")
HOME = Path(os.environ.get("PROBE_HOME") or Path.home() / "probe")
DATA = HOME / "data"
ROOT = DATA / "runtime"  # where the engine looks for the translator
SPEECH = RES / "speech"
STORE = (RES / "runtime/zonos-code").is_dir()  # run.sh store


def link(source, target, deep=False):
    """As storeruntime.rs lays Applio out: real folders where it writes, links to the bundled files."""
    target.mkdir(parents=True, exist_ok=True)
    for item in source.iterdir():
        to = target / item.name
        if item.is_dir() and (deep or item.name in ("rvc", "logs", "models")):
            link(item, to, deep or item.name == "models")
        elif not to.exists():
            to.symlink_to(item)


def connect_store():
    shutil.rmtree(HOME, ignore_errors=True)
    ROOT.mkdir(parents=True)
    bundled = RES / "runtime"
    link(bundled / "applio-src", ROOT / "applio")
    link(RES / "applio/rvc/models", ROOT / "applio/rvc/models", deep=True)
    (ROOT / "models").symlink_to(RES / "models")
    names = ("engine", "applio", "holos", "voxcpm", "chatterbox", "zonos", "dots")
    python = {"rvc" if n == "applio" else n: next((bundled / n / "bin").glob("python3.??")) for n in names}
    paths = {"root": ROOT, "applio": ROOT / "applio", "llama": bundled / "llama/llama-server"}
    paths |= {"ffmpeg": bundled / "ffmpeg", "zonos_code": bundled / "zonos-code"}
    lines = ["[python]", *(f"{k} = {json.dumps(str(v))}" for k, v in python.items())]
    lines += ["[paths]", *(f"{k} = {json.dumps(str(v))}" for k, v in paths.items())]
    parts = ["speech", "omnivoice", "training", "translation", "native_accent", "music_removal", "ukrainian"]
    parts += ["voxcpm", "chatterbox", "zonos"]
    lines += ["[device]", 'backend = "mps"', 'vendor = "apple"']
    lines += ["[setup]", "runtime_version = 11", f"components = {json.dumps(parts)}"]
    (HOME / "runtime.toml").write_text("\n".join(lines) + "\n")
    return python["engine"]


def connect():
    """Links from a writable folder to the read-only bundle; only Applio's logs are real."""
    shutil.rmtree(HOME, ignore_errors=True)
    (ROOT / "applio").mkdir(parents=True)
    source = Path(INSTALLED) if INSTALLED else RES / "runtime"
    for name in ("models", "llama", "ffmpeg"):
        (ROOT / name).symlink_to(source / name)
    applio = source / ("applio" if INSTALLED else "applio-src")
    for item in applio.iterdir():
        if item.name not in ("logs", ".git"):
            (ROOT / "applio" / item.name).symlink_to(item)
    (ROOT / "applio/logs").mkdir()
    mute = applio.parent / "applio/logs/mute" if INSTALLED else applio / "mute"
    if mute.exists():
        shutil.copytree(mute, ROOT / "applio/logs/mute")
    for name in ("reference", "zero_shot"):
        if (applio / "logs" / name).exists():
            (ROOT / "applio/logs" / name).symlink_to(applio / "logs" / name)

    def python(env, version):
        return source / env / (".venv/bin/python" if INSTALLED else f"bin/python{version}")

    config = {
        "python": {
            "engine": python("engine", "3.14"),
            "rvc": python("applio", "3.12"),
            "holos": python("holos", "3.14"),
        },
        "paths": {
            "applio": ROOT / "applio",
            "omnivoice_model": ROOT / "models/omnivoice",
            "converter_model": ROOT / "models/chatterbox",
            "holos_model": ROOT / "models/holos",
        },
        "device": {"backend": "mps", "vendor": "apple"},
    }
    lines = []
    for section, values in config.items():
        lines += [f"[{section}]", *(f"{k} = {json.dumps(str(v))}" for k, v in values.items())]
    parts = ["speech", "omnivoice", "training", "translation", "native_accent", "music_removal", "ukrainian"]
    lines += ["[setup]", "runtime_version = 10", f"components = {json.dumps(parts)}"]
    (HOME / "runtime.toml").write_text("\n".join(lines) + "\n")
    return config["python"]["engine"]


class Engine:
    def __init__(self, python):
        env = {**os.environ, "PYTHONPATH": str(RES / "engine/src"), "PYTHONPYCACHEPREFIX": str(DATA / "cache/pycache")}
        env.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1")
        if not STORE:
            env.update(APPLIO_LOGS_DIR=str(ROOT / "applio/logs"), APPLIO_CONFIG_DIR=str(HOME))
        if (RES / "runtime/engine/nltk_data").exists():
            env["NLTK_DATA"] = str(RES / "runtime/engine/nltk_data")
        self.log = (HOME / "engine.log").open("wb")
        args = ["-m", "mimvox_engine", "serve", "--runtime", HOME / "runtime.toml", "--data-dir", DATA]
        self.proc = subprocess.Popen(
            [python, *args], env=env, cwd=HOME, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log
        )
        self.inbox, self.n, self.held = queue.Queue(), 0, []
        threading.Thread(target=self._read, daemon=True).start()
        self.wait(lambda m: m.get("event") == "ready", 120)
        self.wait(lambda m: m.get("event") == "models" and m["data"]["tts"] != "loading", 300)

    def _read(self):
        for line in self.proc.stdout:
            self.inbox.put(json.loads(line))
        self.inbox.put(None)

    def wait(self, wanted, limit):
        end = time.monotonic() + limit
        for m in self.held:
            if wanted(m):
                self.held.remove(m)
                return m
        while True:
            m = self.inbox.get(timeout=max(0.1, end - time.monotonic()))
            if m is None:
                raise RuntimeError(f"the engine ended with {self.proc.wait()}")
            if wanted(m):
                return m
            self.held.append(m)

    def ask(self, method, limit=300, **params):
        self.n += 1
        key = str(self.n)
        self.proc.stdin.write(json.dumps({"id": key, "method": method, "params": params}).encode() + b"\n")
        self.proc.stdin.flush()
        m = self.wait(lambda m: m.get("id") == key, limit)
        if "error" in m:
            raise RuntimeError(f"{method}: {m['error']}")
        return m["result"]

    def job(self, method, limit=900, **params):
        job = self.ask(method, **params)["job"]
        kinds = ("done", "error", "transcript", "paused")
        m = self.wait(lambda m: m.get("job") == job and m.get("event", "").rsplit(".")[-1] in kinds, limit)
        if m["event"].endswith("error"):
            raise RuntimeError(f"{method}: {m['data']}")
        return m["data"]


def text_of(segments):
    return " ".join(s["text"].strip() for s in segments)


class Steps:
    def __init__(self, engine):
        self.e = engine
        self.voice = engine.ask("voices.import", name="Probe", language="en", reference_path=str(SPEECH / "take1.wav"))
        self.voice = self.voice["voice"]["id"]
        self.last = None

    def _speak(self, text, language, **kw):
        done = self.e.job("tts.generate", voice_id=self.voice, text=text, language=language, **kw)
        self.last = done["path"]
        return done["path"], done.get("duration_s")

    def omnivoice(self):
        path, s = self._speak("The quick brown fox jumps over the lazy dog.", "en", model="omnivoice")
        return f"{s} s of speech; heard: {text_of(self.e.job('redub.transcribe', path=path)['segments'])!r}"

    def models(self):
        said = []
        for model in ("voxcpm", "chatterbox", "zonos"):
            path, s = self._speak("The quick brown fox jumps over the lazy dog.", "en", model=model)
            heard = text_of(self.e.job("redub.transcribe", path=path, language="en")["segments"])
            said.append(f"{model} {s} s {heard!r}")
        return "; ".join(said)

    def repeated(self):
        """How many words Whisper hears wrong: the same texts often enough to compare two runs."""
        texts = [
            "The quick brown fox jumps over the lazy dog.",
            "Please leave the blue box on the table and take the green one home.",
            "Nobody expected the old violin to sound so bright after forty years.",
            "The train was late again, so we drank coffee on the platform.",
        ]
        wrong = total = 0
        for text in texts * 3:
            path, _ = self._speak(text, "en", model="omnivoice")
            said = text_of(self.e.job("redub.transcribe", path=path, language="en")["segments"])
            want, got = (re.sub(r"[^a-z ]", "", x.lower()).split() for x in (text, said))
            same = sum(b.size for b in difflib.SequenceMatcher(None, want, got).get_matching_blocks())
            wrong, total = wrong + len(want) - same, total + len(want)
        return f"{wrong} of {total} words heard wrong"

    def holos(self):
        path, s = self._speak("Сьогодні чудовий день, щоб прочитати книжку.", "uk")
        return f"{s} s of speech; heard: {text_of(self.e.job('redub.transcribe', path=path)['segments'])!r}"

    def dub(self):
        path = str(SPEECH / "take2.wav")
        done = self.e.job("redub.dub", path=path, voice_id=self.voice, target_language="de", source_language="en")
        return f"heard: {text_of(self.e.job('redub.transcribe', path=done['path'])['segments'])!r}"

    def native(self):
        _path, s = self._speak("This is the native accent.", "en", accent="native-us")
        return f"{s} s by Chatterbox's converter"

    def music(self):
        path = str(SPEECH / "take3.wav")
        done = self.e.job("redub.dub", path=path, voice_id=self.voice, target_language="de", keep_background=True)
        return f"separated and dubbed, {done.get('duration_s')} s"

    def train(self):
        for i, take in enumerate(sorted(SPEECH.glob("take*.wav")), 1):
            self.e.ask("dataset.add", voice_id=self.voice, part_index=i, path=str(take))
        done = self.e.job("train.start", limit=3000, voice_id=self.voice, epochs=2)
        self.e.wait(lambda m: m.get("event") == "models" and m["data"] == {"tts": "ready", "rvc": "ready"}, 300)
        return json.dumps(done)[:300]

    def convert(self):
        done = self.e.job("redub.render", voice_id=self.voice, path=str(SPEECH / "take2.wav"), mode="convert")
        return f"{done.get('duration_s')} s by the trained voice"


def main():
    python = connect_store() if STORE else connect()
    engine = Engine(python)
    failed = False
    steps = Steps(engine)
    for name in sys.argv[1:] or ("omnivoice", "holos", "dub", "native", "music", "train", "convert"):
        began = time.monotonic()
        try:
            print(f"PASS {name}: {getattr(steps, name)()} ({time.monotonic() - began:.1f} s)", flush=True)
        except Exception as e:
            failed = True
            print(f"FAIL {name}: {str(e)[:900]} ({time.monotonic() - began:.1f} s)", flush=True)
    try:
        engine.ask("shutdown", limit=30)
        engine.proc.stdin.close()
        print(f"engine ended with {engine.proc.wait(30)}")
    finally:
        if engine.proc.poll() is None:
            engine.proc.kill()
    print((HOME / "engine.log").read_text(errors="replace")[-int(os.environ.get("PROBE_LOG", "9000")) :])
    for log in (DATA / "tmp").glob("train_*.log"):
        print(f"--- {log.name}\n{log.read_text(errors='replace')[-int(os.environ.get('PROBE_LOG', '2500')) :]}")
    sys.exit(failed)


main()
