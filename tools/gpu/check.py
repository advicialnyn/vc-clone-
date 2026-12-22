"""Check every speech model of an installed runtime on this machine's graphics card, without the app.

Each model speaks one sentence in the voice of docs/samples; Whisper (in the engine's environment) hears it back. The
report has the card, each environment's PyTorch, and per model: where it ran, load and speech time, the card's memory
at its peak and how many words Whisper heard.

    python3 tools/gpu/check.py [--data-dir DIR] [--models omnivoice,voxcpm] [--out report.txt] [--as-capability 6.1]

``--as-capability`` makes the workers choose the number format of a card with that compute capability, to try an older
card's choices on a newer one.
"""

from __future__ import annotations

import argparse
import difflib
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from pathlib import Path

REPO = Path(__file__).absolute().parents[2]
BACKENDS = REPO / "engine" / "src" / "mimvox_engine" / "backends"
MODELS = ("omnivoice", "voxcpm", "chatterbox", "zonos", "dots", "qwen", "holos")
TEXT = {
    "en": "The quick brown fox jumps over the lazy dog, and then it runs back into the quiet forest.",
    "uk": "Сьогодні тепла сонячна погода, і ми йдемо гуляти до парку біля річки.",
}
REFERENCE = {"en": REPO / "docs" / "samples" / "reference.mp3", "uk": REPO / "docs" / "samples" / "reference_uk.mp3"}
PROBE = (
    "import json, torch\n"
    "cuda = torch.cuda.is_available()\n"
    "print(json.dumps({'torch': torch.__version__, 'arch': torch.cuda.get_arch_list() if cuda else [],\n"
    "                  'capability': list(torch.cuda.get_device_capability()) if cuda else None}))\n"
)
WRAP = (
    "import runpy, sys, torch\n"
    "real = torch.cuda.get_device_capability\n"
    "def capability(*a, **k):\n"
    "    return ({major}, {minor}) if sys._getframe(1).f_code.co_name == 'model_dtype' else real(*a, **k)\n"
    "torch.cuda.get_device_capability = capability\n"
    "sys.argv = sys.argv[1:]\n"
    "runpy.run_path(sys.argv[0], run_name='__main__')\n"
)


class Worker:
    def __init__(self, python: Path, script: Path, args: list[str], env: dict[str, str], wrap: str) -> None:
        argv = [str(python), "-I", *(["-c", wrap] if wrap else []), str(script), *args, "--device", "cuda"]
        self.log = tempfile.TemporaryFile("w+", encoding="utf-8")  # noqa: SIM115 - read when the worker fails
        self.proc = subprocess.Popen(
            argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, text=True, encoding="utf-8", env=env
        )
        self.next_id = 0

    def call(self, op: str, **params: object) -> dict:
        self.next_id += 1
        self.proc.stdin.write(json.dumps({"id": self.next_id, "op": op, **params}) + "\n")
        self.proc.stdin.flush()
        for line in self.proc.stdout:
            try:
                reply = json.loads(line)
            except ValueError:
                continue
            if reply.get("id") == self.next_id and "progress" not in reply:
                if not reply.get("ok"):
                    raise RuntimeError(f"{op}: {reply.get('error')}")
                return reply["result"]
        self.log.seek(0)
        raise RuntimeError(f"{op}: the worker ended\n{self.log.read()[-3000:]}")

    def close(self) -> None:
        self.proc.stdin.close()
        try:
            self.proc.wait(60)
        except subprocess.TimeoutExpired:
            self.proc.kill()


class PeakMemory:
    """MB of the first card's memory in use at the highest above where it started, from nvidia-smi's own once-a-200-ms
    output."""

    QUERY = ("nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits")

    def __init__(self) -> None:
        first = subprocess.run(self.QUERY, capture_output=True, text=True, check=True).stdout.split()[0]
        self.idle = self.peak = int(first) if first.isdigit() else 0  # "[N/A]" on a GB10, which shares the RAM
        self.proc = subprocess.Popen([*self.QUERY, "-lms", "200"], stdout=subprocess.PIPE, text=True)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        for line in self.proc.stdout:
            if line.split() and line.split()[0].isdigit():
                self.peak = max(self.peak, int(line.split()[0]))

    def stop(self) -> int:
        self.proc.terminate()
        self.proc.wait()
        return self.peak - self.idle


def words(text: str) -> list[str]:
    return re.findall(r"\w+", text.lower())


def heard_share(said: str, heard: str) -> float:
    matcher = difflib.SequenceMatcher(a=words(said), b=words(heard))
    return sum(block.size for block in matcher.get_matching_blocks()) / max(1, len(words(said)))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--data-dir", type=Path, default=Path(os.environ.get("MIMVOX_DATA", "~/.local/share/mimvox")))
    ap.add_argument("--models", default=",".join(MODELS))
    ap.add_argument("--out", type=Path, default=Path("gpu-check.txt"))
    ap.add_argument("--as-capability", default="")
    args = ap.parse_args()
    data = args.data_dir.expanduser()
    runtime = tomllib.loads((data / "runtime.toml").read_text(encoding="utf-8"))
    pythons, paths = runtime["python"], runtime["paths"]
    major, _, minor = args.as_capability.partition(".")
    wrap = WRAP.format(major=major, minor=minor or 0) if major else ""
    work = Path(tempfile.mkdtemp(prefix="mimvox-gpu-check-"))
    lines = []

    def say(text: str) -> None:
        print(text, flush=True)
        lines.append(text)

    smi = subprocess.run(
        ["nvidia-smi", "--query-gpu=name,compute_cap,memory.total,driver_version", "--format=csv,noheader"],
        capture_output=True,
        text=True,
        check=False,
    )
    say(f"Card: {smi.stdout.strip() or 'nvidia-smi failed'}{' (as ' + args.as_capability + ')' if wrap else ''}")
    say(f"Device in runtime.toml: {json.dumps(runtime.get('device', {}))}")
    for name, python in pythons.items():
        probe = subprocess.run([python, "-I", "-c", PROBE], capture_output=True, text=True, check=False)
        say(f"PyTorch {name}: {probe.stdout.strip() or probe.stderr.strip()[-300:]}")

    engine = Path(pythons["engine"])
    convert = "import sys, soundfile as sf; x, r = sf.read(sys.argv[1]); sf.write(sys.argv[2], x, r)"
    refs = {lang: work / f"reference_{lang}.wav" for lang in REFERENCE}
    for lang, src in REFERENCE.items():
        subprocess.run([engine, "-I", "-c", convert, src, refs[lang]], check=True)
    env = dict(os.environ, HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", USE_HUB_KERNELS="0", PYTHONUNBUFFERED="1")
    omnivoice_args = ["--model-dir", paths["omnivoice_model"], "--whisper-dir", str(data / "runtime/models/whisper")]

    def hear(files: list[Path]) -> list[str]:
        ear = Worker(engine, BACKENDS / "omnivoice_worker.py", omnivoice_args, env, wrap)
        try:
            return [ear.call("inspect", ref=str(file), detect=False)["text"] or "" for file in files]
        finally:
            ear.close()

    transcript = dict(zip(refs, hear(list(refs.values()))))
    stretch = {
        lang: json.loads(ref.with_suffix(".omnivoice.json").read_text(encoding="utf-8")) for lang, ref in refs.items()
    }
    say("model | device | load s | speech s | audio s | card memory MB above idle | words heard | Whisper heard")
    done = []
    for name in args.models.split(","):
        lang = "uk" if name == "holos" else "en"
        out = work / f"{name}.wav"
        model_dir = paths.get(f"{name}_model")
        if not model_dir:
            say(f"{name} | not installed")
            continue
        peak = PeakMemory()
        try:
            if name == "omnivoice":
                worker = Worker(engine, BACKENDS / "omnivoice_worker.py", omnivoice_args, env, wrap)
                op = {"model_lang": lang, "ref_text": transcript[lang]}
            else:
                extra = {"HF_HOME": str(Path(model_dir) / "hf-home"), "PKUSEG_HOME": str(Path(model_dir) / "pkuseg")}
                script = BACKENDS / f"{name}_worker.py"
                worker = Worker(Path(pythons[name]), script, ["--model-dir", model_dir], env | extra, wrap)
                said_at = {"start": stretch[lang]["start"], "end": stretch[lang]["end"]}
                op = {} if name == "holos" else {"ref_text": transcript[lang], **said_at}
            loaded = worker.call("load")
            t0 = time.time()
            said = worker.call("synth", text=TEXT[lang], lang=lang, ref=str(refs[lang]), out=str(out), **op)
            speech_s = time.time() - t0
            worker.close()
        except RuntimeError as exc:
            worker.proc.kill()
            peak.stop()
            say(f"{name} | failed: {exc}")
            continue
        top = peak.stop()
        done.append(
            (
                name,
                lang,
                out,
                f"{loaded.get('device')} | {loaded.get('load_s')} | {speech_s:.1f} | {said.get('duration_s')} | {top}",
            )
        )
    for (name, lang, _out, row), heard in zip(done, hear([d[2] for d in done])):
        say(f"{name} | {row} | {heard_share(TEXT[lang], heard):.0%} | {heard}")
    bench = data / "runtime" / "llama" / "llama-bench"
    gguf = sorted((data / "runtime" / "models" / "hy-mt3").glob("*.gguf"))
    if bench.is_file() and gguf:
        site = next(engine.parents[1].glob("lib/python3*/site-packages"))
        libs = os.pathsep.join([*map(str, site.glob("nvidia/*/lib")), str(site / "torch" / "lib")])
        run = [bench, "-m", gguf[0], "-ngl", "99", "-p", "64", "-n", "32", "-o", "md"]
        done = subprocess.run(run, env=env | {"LD_LIBRARY_PATH": libs}, capture_output=True, text=True, check=False)
        say(f"Hy-MT3 on llama.cpp, with the engine's CUDA libraries:\n{done.stdout.strip() or done.stderr[-2000:]}")
    args.out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"Report: {args.out.absolute()}; audio: {work}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
