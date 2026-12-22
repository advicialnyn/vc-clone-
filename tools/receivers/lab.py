"""Receivers on real computers: speed, order and what happens when one goes away (docs/protocol/11-receivers.md).

    python tools/receivers/lab.py speak --on arch --model zonos
    python tools/receivers/lab.py book --model dots                       the host alone
    python tools/receivers/lab.py book --model dots --with arch,debian
    python tools/receivers/lab.py dub --model dots --with arch
    python tools/receivers/lab.py trip --model zonos --on arch
    python tools/receivers/lab.py fault --model dots --with arch --what freeze

The computers are in ~/.config/mimvox-receivers-lab/machines.toml. Each has a test folder with the source in `src`, the
installed voice models in `data` and `mimvox-server`; the host's engine uses the runtime it names and a data folder of
its own.
"""

from __future__ import annotations

import argparse
import itertools
import json
import os
import queue
import re
import shlex
import statistics
import subprocess
import sys
import threading
import time
import tomllib
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Any, Self

ROOT = Path(__file__).resolve().parents[2]
MACHINES = Path.home() / ".config" / "mimvox-receivers-lab" / "machines.toml"
OUT = Path.home() / ".cache" / "mimvox-dev" / "rx-lab-out"
VOICES = {"en": ("docs/samples/reference.mp3", "Lab en")}
SPEAK_TEXT = (
    "The kettle had just begun to hum when somebody knocked twice on the kitchen door. "
    "Nobody ever came to the lighthouse in winter, so Gregory put down his cup and listened. "
    "Outside, the wind pushed long grey waves against the rocks, and the lamp turned slowly above them. "
    "He counted to ten, took the heavy coat from its hook, and opened the door. "
    "A girl with a wet notebook stood on the step and asked whether the ferry had already left. "
    "It had, of course, but there was soup on the stove and a dry chair by the window."
)
END_EVENTS = (
    "job.error",
    "tts.done",
    "tts.error",
    "book.done",
    "book.error",
    "book.paused",
    "redub.done",
    "redub.error",
    "redub.transcript",
    "train.done",
    "train.error",
)
BLOCK = re.compile(r"block (\S+) (\S+) (\d+) chars on (.+?) in ([\d.]+)s(?: tries (\d+))?")
MADE = re.compile(r": ([\d.]+)s for ([\d.]+)s of audio")


class LabError(Exception):
    pass


@dataclass
class Machine:
    name: str
    os: str
    dir: str
    ssh: list[str] = field(default_factory=list)
    address: str = "127.0.0.1"
    runtime: str = ""
    models: list[str] = field(default_factory=list)
    amd: bool = False
    port: int = 7862
    tunnel: int = 0  # a port here that SSH leads to the computer's own, past its firewall

    def reached(self) -> str:
        return f"127.0.0.1:{self.tunnel}" if self.tunnel else f"{self.address}:{self.port}"

    def path(self, *names: str) -> str:
        pure = PureWindowsPath if self.os == "windows" else PurePosixPath
        return str(pure(self.dir, *names))

    def command(self, args: Iterable[str], env: dict[str, str]) -> list[str]:
        args = list(args)
        if self.os == "windows":
            script = "".join(f'set "{k}={v}" && ' for k, v in env.items()) + subprocess.list2cmdline(args)
        else:
            script = " ".join(["env", *(shlex.quote(f"{k}={v}") for k, v in env.items()), shlex.join(args)])
        if not self.ssh:
            return ["sh", "-c", f"exec {script}"]
        ssh = ["ssh", "-T", "-o", "BatchMode=yes", "-o", "LogLevel=ERROR", "-o", "ServerAliveInterval=30"]
        return [*ssh, *self.ssh, script]

    def run(self, args: Iterable[str], check: bool = True) -> str:
        done = subprocess.run(
            self.command(args, {}),
            check=False,
            capture_output=True,
            text=True,
            errors="replace",
            stdin=subprocess.DEVNULL,
        )
        if check and done.returncode:
            raise LabError(f"{self.name}: {done.stderr.strip()[-400:]}")
        return done.stdout

    def fetch(self, there: str, here: Path) -> Path:
        here.parent.mkdir(parents=True, exist_ok=True)
        if not self.ssh:
            here.write_bytes(Path(there).read_bytes())
            return here
        source = there.replace("\\", "/")
        subprocess.run(
            ["scp", "-q", "-o", "BatchMode=yes", *self.ssh[:-1], f"{self.ssh[-1]}:{source}", str(here)],
            check=True,
            stderr=subprocess.DEVNULL,
        )
        return here

    def isolation(self) -> dict[str, str]:
        if self.os == "windows":
            return {"LOCALAPPDATA": self.path("localappdata")}
        return {
            "XDG_CONFIG_HOME": self.path("config"),
            "XDG_CACHE_HOME": self.path("cache"),
            "XDG_DATA_HOME": self.path("share"),
        }

    def source(self, *names: str) -> str:
        return self.path("src", *names) if self.ssh else str(ROOT.joinpath(*names))


def machines() -> dict[str, Machine]:
    table = tomllib.loads(MACHINES.read_text(encoding="utf-8"))
    return {m["name"]: Machine(**m) for m in table["machine"]}


class Engine:
    """The engine's JSON lines on a computer: replies by id, every event kept with the time it came."""

    def __init__(self, machine: Machine, log: Path, env: dict[str, str] | None = None) -> None:
        self.machine = machine
        self.log = log
        log.parent.mkdir(parents=True, exist_ok=True)
        if machine.runtime:
            runtime = machine.runtime
            text = Path(runtime).read_text(encoding="utf-8")
        else:
            runtime = machine.path("data", "runtime.toml")
            text = machine.run(["cmd", "/c", "type", runtime] if machine.os == "windows" else ["cat", runtime])
        python = tomllib.loads(text)["python"]["engine"]
        args = [python, "-m", "mimvox_engine", "serve", "--runtime", runtime, "--data-dir", machine.path("data")]
        if not machine.ssh:
            Path(machine.path("data")).mkdir(parents=True, exist_ok=True)
        env = {**machine.isolation(), "PYTHONPATH": machine.source("engine", "src"), **(env or {})}
        self.started = time.monotonic()
        self.proc = subprocess.Popen(
            machine.command(args, env),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=log.open("wb"),
            text=True,
            encoding="utf-8",
        )
        self.events: list[tuple[float, dict[str, Any]]] = []
        self.replies: dict[str, queue.Queue[dict[str, Any]]] = {}
        self.changed = threading.Condition()
        self.closed = False
        self.ids = itertools.count(1)
        threading.Thread(target=self._read, daemon=True).start()
        self.hello = self.wait(lambda e: e["event"] in ("ready", "failed"), 600)["data"]

    def _read(self) -> None:
        assert self.proc.stdout
        for line in self.proc.stdout:
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if "event" in msg:
                with self.changed:
                    self.events.append((time.monotonic(), msg))
                    self.changed.notify_all()
            elif msg.get("id") in self.replies:
                self.replies[msg["id"]].put(msg)
        with self.changed:
            self.closed = True
            self.changed.notify_all()

    def wait(self, wanted: Callable[[dict[str, Any]], bool], timeout: float, since: int = 0) -> dict[str, Any]:
        """The first event from place `since` on that is wanted."""
        end = time.monotonic() + timeout
        with self.changed:
            while True:
                for _, event in self.events[since:]:
                    if wanted(event):
                        return event
                since = len(self.events)
                left = end - time.monotonic()
                if self.closed:
                    raise LabError(f"{self.machine.name}: the engine ended, see {self.log}")
                if left <= 0:
                    raise LabError(f"{self.machine.name}: nothing within {timeout:.0f} s")
                self.changed.wait(left)

    def send(self, method: str, **params: Any) -> str:
        rid = f"lab-{next(self.ids)}"
        self.replies[rid] = queue.Queue()
        assert self.proc.stdin
        self.proc.stdin.write(json.dumps({"id": rid, "method": method, "params": params}) + "\n")
        self.proc.stdin.flush()
        return rid

    def call(self, method: str, timeout: float = 300, **params: Any) -> dict[str, Any]:
        rid = self.send(method, **params)
        try:
            reply = self.replies[rid].get(timeout=timeout)
        except queue.Empty:
            raise LabError(f"{method}: no answer within {timeout:.0f} s") from None
        if "error" in reply:
            raise LabError(f"{method}: {reply['error']}")
        return reply["result"]

    def job_end(self, job: str, timeout: float) -> dict[str, Any]:
        return self.wait(lambda e: e.get("job") == job and e["event"] in END_EVENTS, timeout)

    def voice(self, lang: str = "en") -> str:
        clip, name = VOICES[lang]
        for voice in self.call("voices.list")["voices"]:
            if voice["name"] == name:
                return voice["id"]
        here = self.machine.source(*clip.split("/"))
        return self.call("voices.import", name=name, reference_path=here, language=lang)["voice"]["id"]

    def speech_ready(self) -> None:
        if self.hello["models"]["tts"] == "loading":
            self.wait(lambda e: e["event"] == "models" and e["data"].get("tts") != "loading", 1200)

    def stop(self) -> None:
        if self.proc.poll() is None:
            try:
                self.send("shutdown")
                assert self.proc.stdin
                self.proc.stdin.close()
                self.proc.wait(40)
            except (OSError, subprocess.TimeoutExpired):
                self.proc.kill()

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *_: object) -> None:
        self.stop()


class Receiver:
    """`mimvox-server receive` in the test folder of a computer. Its address is kept in memory only."""

    def __init__(self, machine: Machine, out: Path) -> None:
        self.machine = machine
        self.log = out / f"receiver-{machine.name}.log"
        self.proc: subprocess.Popen[str] | None = None
        self.tunnel: subprocess.Popen[bytes] | None = None
        self.address = ""

    def start(self, new_code: bool = False) -> None:
        m = self.machine
        self.sweep()
        program = m.path("mimvox-server.exe" if m.os == "windows" else "mimvox-server")
        args = [program, "--data-dir", m.path("data"), "receive", "--port", str(m.port), "--name", m.name]
        if new_code:
            args.append("--new-code")
        env = {**m.isolation(), "MIMVOX_ENGINE_SRC": m.source("engine", "src")}
        if m.runtime:
            env["MIMVOX_RUNTIME"] = m.runtime
        self.proc = subprocess.Popen(
            m.command(args, env),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=self.log.open("ab"),
            text=True,
        )
        assert self.proc.stdout
        line = self.proc.stdout.readline().strip()
        if not line.startswith("mimvox://"):
            raise LabError(f"{m.name}: no address, see {self.log}")
        if m.tunnel and self.tunnel is None:
            through = f"{m.tunnel}:127.0.0.1:{m.port}"
            self.tunnel = subprocess.Popen(["ssh", "-N", "-o", "LogLevel=ERROR", "-L", through, *m.ssh])
            time.sleep(3)
        self.address = re.sub(r"^mimvox://[^/]+/", f"mimvox://{m.reached()}/", line)

    @property
    def code(self) -> str:
        return self.address.rsplit("/", 1)[1]

    def through(self, port: int) -> str:
        return f"mimvox://127.0.0.1:{port}/{self.code}"

    def processes(self, kind: str = "") -> list[tuple[int, str]]:
        """What runs from the test folder: `server`, `engine`, `worker` or all of it."""
        m = self.machine
        if m.os == "windows":
            script = (
                f"Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -like '*{m.dir}*' }} | "
                "ForEach-Object { '{0} {1}' -f $_.ProcessId, $_.CommandLine }"
            )
            text = m.run(["powershell", "-NoProfile", "-Command", script])
        else:
            text = m.run(["ps", "-eo", "pid=,args="])
        found = []
        for line in text.splitlines():
            pid, _, args = line.strip().partition(" ")
            if m.dir not in args or not pid.isdigit() or re.match(r"ps |\S*sh -c |powershell|ssh |\S*cmd", args):
                continue
            sort = "server" if "mimvox-server" in args else "engine" if "-m mimvox_engine" in args else "worker"
            if kind in ("", sort):
                found.append((int(pid), args))
        return found

    def signal(self, kind: str, name: str) -> None:
        pids = [str(pid) for pid, _ in self.processes(kind)]
        if not pids:
            raise LabError(f"{self.machine.name}: no {kind or 'process'} runs")
        if self.machine.os == "windows":
            self.machine.run(["taskkill", "/F", *(x for pid in pids for x in ("/PID", pid))], check=False)
        else:
            self.machine.run(["kill", f"-{name}", *pids], check=False)

    def files(self) -> list[str]:
        m = self.machine
        folder = m.path("data", "tmp", "receiver")
        if m.os == "windows":
            return m.run(["cmd", "/c", "dir", "/s", "/b", "/a-d", folder], check=False).splitlines()
        return m.run(["find", folder, "-type", "f"], check=False).splitlines()

    def sweep(self) -> None:
        if self.processes():
            self.signal("", "KILL")
            time.sleep(1)

    def stop(self) -> list[str]:
        """Stops it as a user would; what is left behind."""
        if self.processes("server"):
            self.signal("server", "INT")
        end = time.monotonic() + 40
        while self.processes() and time.monotonic() < end:
            time.sleep(1)
        left = [args for _, args in self.processes()] + self.files()
        self.sweep()
        if self.tunnel:
            self.tunnel.kill()
        return left

    def leaks(self, secrets: list[str]) -> list[str]:
        """Where a text or the code stands in the receiver's logs and process list."""
        m = self.machine
        own = self.log.read_text(encoding="utf-8", errors="replace")
        lists = "\n".join(args for _, args in self.processes())
        found = [f"stderr: {s[:12]}" for s in secrets if s in own]
        found += [f"process list: {s[:12]}" for s in secrets if s in lists]
        if m.os == "windows":
            return found
        for log in m.run(["find", m.path("data", "logs"), m.path("share"), "-type", "f"], check=False).splitlines():
            text = m.run(["cat", log], check=False)
            found += [f"{log}: {s[:12]}" for s in secrets if s in text]
        return found


class Proxy:
    def __init__(self, port: int, machine: Machine, delay_ms: float = 0) -> None:
        self.port = port
        program = str(ROOT / "tools" / "receivers" / "proxy.py")
        self.proc = subprocess.Popen(
            [sys.executable, program, "--listen", str(port), "--to", machine.reached(), "--delay-ms", str(delay_ms)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        assert self.proc.stdout
        self.proc.stdout.readline()

    def tell(self, line: str) -> str:
        assert self.proc.stdin
        assert self.proc.stdout
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()
        return self.proc.stdout.readline().strip()

    def stop(self) -> None:
        self.proc.kill()


def chapters(minutes: float) -> list[dict[str, str]]:
    """The reading presets as a book, without the parts whose numbers Whisper writes as digits."""
    found = []
    for name in ("pro", "standard", "quick"):
        text = (ROOT / "presets" / "en" / f"{name}.md").read_text(encoding="utf-8").split("---", 2)[2]
        for part in re.split(r"^## ", text, flags=re.MULTILINE)[1:]:
            title, _, body = part.partition("\n")
            if not re.search(r"umber|wister|voice message", title):
                found.append({"title": title.strip(), "text": body.strip()})
    book: list[dict[str, str]] = []
    words = 0
    for chapter in itertools.cycle(found):
        if words >= minutes * 150:
            break
        words += len(chapter["text"].split())
        book.append(chapter)
    return book


def plain(text: str) -> list[str]:
    return re.sub(r"[^\w\s]", "", re.sub(r"[-—–]", " ", text.lower())).split()


def errors(wanted: list[str], heard: list[str]) -> float:
    row = list(range(len(heard) + 1))
    for i, w in enumerate(wanted, 1):
        last, row[0] = row[0], i
        for j, h in enumerate(heard, 1):
            last, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, last + (w != h))
    return row[-1] / max(len(wanted), 1)


def listen(kind: str, segments: list[dict[str, Any]], out: Path, runtime: dict[str, Any]) -> list[Any]:
    job = out / f"{kind}.json"
    models = Path(runtime["paths"]["chatterbox_model"]).parent
    job.write_text(json.dumps({"models": str(models), "language": "en", "segments": segments}), encoding="utf-8")
    python = runtime["python"]["engine" if kind == "words" else "chatterbox"]
    program = str(ROOT / "tools" / "receivers" / "hear.py")
    done = subprocess.run([python, program, kind, str(job)], check=False, capture_output=True, text=True)
    if done.returncode:
        raise LabError(f"hear.py {kind}: {done.stderr[-600:]}")
    return json.loads(done.stdout.splitlines()[-1])


def alike(vectors: dict[str, list[list[float]]]) -> dict[str, float]:
    """The mean likeness of the voices of two segments, within every computer and between each two."""
    names, out = sorted(vectors), {}
    for i, a in enumerate(names):
        for b in names[i:]:
            same = itertools.combinations(vectors[a], 2)
            pairs = same if a == b else itertools.product(vectors[a], vectors[b])
            found = [sum(p * q for p, q in zip(x, y, strict=True)) for x, y in pairs]
            if found:
                out[a if a == b else f"{a} / {b}"] = round(statistics.mean(found), 3)
    return out


def logs(out: Path) -> str:
    return "".join(p.read_text(encoding="utf-8", errors="replace") for p in sorted(out.glob("host-*.log")))


def blocks(out: Path) -> list[tuple[str, str, int, float, int]]:
    return [(m[1], m[4], int(m[3]), float(m[5]), int(m[6] or 1)) for m in BLOCK.finditer(logs(out))]


def heard(out: Path, runtime: dict[str, Any], segments: list[dict[str, Any]], since: int) -> dict[str, Any]:
    wrong = []
    for s, said in zip(segments, listen("words", segments, out, runtime), strict=True):
        s["heard"], s["wer"] = said, round(errors(plain(s["text"]), plain(said)), 2)
        if s["wer"] > 0.34 and len(plain(s["text"])) > 3:
            wrong.append({k: s[k] for k in ("stem", "text", "heard", "wer")})
    places: dict[str, set[str]] = {}
    for stem, lane, *_ in blocks(out)[since:]:
        places.setdefault("_".join(stem.split("_")[: 2 if stem.startswith("c") else 1]), set()).add(lane)
    long = [s for s in segments if s["end"] - s["start"] > 2.5]
    groups: dict[str, list[list[float]]] = {}
    for s, vector in zip(long, listen("voices", long, out, runtime), strict=True):
        lanes = places.get(s["stem"], {"this computer"})
        s["on"] = sorted(lanes)
        if len(lanes) == 1:
            groups.setdefault(next(iter(lanes)), []).append(vector)
    (out / "segments.json").write_text(json.dumps(segments, indent=1, ensure_ascii=False), encoding="utf-8")
    wer = round(statistics.mean(s["wer"] for s in segments), 3)
    return {"segments": len(segments), "wer": wer, "misheard": wrong, "alike": alike(groups)}


def check(args: argparse.Namespace) -> None:
    """The words and voices of runs made with --no-check."""
    runtime = tomllib.loads(Path(machines()["host"].runtime).read_text(encoding="utf-8"))
    for unheard in sorted(OUT.glob("*/unheard.json")):
        out = unheard.parent
        kept = json.loads(unheard.read_text(encoding="utf-8"))
        found = json.loads((out / "report.json").read_text(encoding="utf-8"))
        found.update(heard(out, runtime, kept["segments"], kept["since"]))
        (out / "report.json").write_text(json.dumps(found, indent=1, ensure_ascii=False), encoding="utf-8")
        unheard.unlink()
        told = {k: found[k] for k in ("segments", "wer", "misheard", "alike")}
        print(out.name, json.dumps(told, ensure_ascii=False), flush=True)


class Host:
    """The host's engine with its receivers."""

    def __init__(self, args: argparse.Namespace, name: str) -> None:
        self.args = args
        self.out = OUT / f"{time.strftime('%m%d-%H%M%S')}-{name}"
        self.out.mkdir(parents=True)
        table = machines()
        self.machine = table["host"]
        self.runtime = tomllib.loads(Path(self.machine.runtime).read_text(encoding="utf-8"))
        self.receivers = [Receiver(table[n], self.out) for n in args.with_.split(",") if n]
        self.proxies: list[Proxy] = []
        self.runs = 0
        self.hogs: list[Hog] = []
        self.texts: list[str] = []
        self.book = self.job = ""
        self.engine = self.open()
        self.engine.speech_ready()
        self.voice = self.trained_voice() if args.trained else self.engine.voice()
        for shown in self.shown() if args.with_ else []:
            self.engine.call("receivers.remove", id=shown["id"])

    def open(self) -> Engine:
        self.runs += 1
        link = {"MIMVOX_LINK": str(Path(self.args.server).resolve())} if self.args.with_ else {}
        return Engine(self.machine, self.out / f"host-{self.runs}.log", link)

    def trained_voice(self) -> str:
        """A voice trained for a moment on a book of the lab's own: how good it is does not matter, its work does."""
        name = "Lab trained"
        for voice in self.engine.call("voices.list")["voices"]:
            if voice["name"] == name and voice["trained"]:
                return voice["id"]
        sound, _ = book_sound(self, 3)
        vid = self.engine.call("voices.create", name=name, language="en")["voice"]["id"]
        self.engine.call("dataset.add", voice_id=vid, part_index=1, path=str(sound), language="en")
        seen = len(self.engine.events)
        end = self.engine.job_end(self.engine.call("train.start", voice_id=vid, epochs=5)["job"], 3600)
        if end["event"] != "train.done":
            raise LabError(f"the training: {end}")
        self.engine.wait(lambda e: e["event"] == "models" and e["data"].get("tts") == "ready", 600, seen)
        return vid

    def add(self, line: str) -> str:
        before = {r["id"] for r in self.shown()}
        listed = self.engine.call("receivers.add", address=line)["receivers"]
        return next(r["id"] for r in listed if r["id"] not in before)

    def join(self, receiver: Receiver, proxy: Proxy | None = None) -> str:
        if not receiver.address:
            receiver.start()
        rid = self.add(receiver.through(proxy.port) if proxy else receiver.address)
        self.connected(rid)
        return rid

    def connected(self, rid: str, timeout: float = 180) -> None:
        end = time.monotonic() + timeout
        while not any(r["id"] == rid and self.usable(r) for r in self.shown()):
            if time.monotonic() > end:
                raise LabError(f"not usable after {timeout:.0f} s: {self.shown()}")
            time.sleep(0.3)

    def usable(self, shown: dict[str, Any]) -> bool:
        states = {m["id"]: m["status"] for m in shown.get("models") or []}
        return bool(shown["connected"]) and states.get(self.args.model) in ("ready", "idle")

    def shown(self) -> list[dict[str, Any]]:
        return self.engine.call("receivers.list")["receivers"]

    def proxy(self, receiver: Receiver, delay_ms: float = 0) -> Proxy:
        made = Proxy(7900 + len(self.proxies), receiver.machine, delay_ms)
        self.proxies.append(made)
        return made

    def start_book(self, minutes: float) -> tuple[str, str, list[dict[str, str]]]:
        book = chapters(minutes)
        self.texts = [s[:40] for c in book for s in c["text"].split(". ") if len(s) > 40]
        made = self.engine.call(
            "book.start",
            title=f"Lab {self.out.name}",
            chapters=book,
            voice_id=self.voice,
            language="en",
            model=self.args.model,
        )
        return made["id"], made["job"], book

    def logs(self) -> str:
        return logs(self.out)

    def blocks(self) -> list[tuple[str, str, int, float, int]]:
        return blocks(self.out)

    def models_s(self) -> float:
        """Seconds the host's own voice models worked."""
        return sum(float(m[1]) for m in MADE.finditer(self.logs()))

    def made(self, count: int, on: str, timeout: float = 600) -> None:
        """Returns once that computer has made so many blocks more."""
        first = sum(lane == on for _, lane, *_ in self.blocks())
        end = time.monotonic() + timeout
        while sum(lane == on for _, lane, *_ in self.blocks()) < first + count:
            if time.monotonic() > end:
                raise LabError(f"{on} made fewer than {count} blocks in {timeout:.0f} s")
            time.sleep(0.2)

    def check_book(self, bid: str, book: list[dict[str, str]], since: int = 0) -> dict[str, Any]:
        """Every sentence once, in order and heard as written, and one voice on every computer."""
        folder = Path(self.machine.path("data", "books", bid, "segments"))
        segments, problems = [], []
        for k, chapter in enumerate(book):
            made = json.loads((folder / f"{k + 1:03d}.json").read_text(encoding="utf-8"))
            text = " ".join(s["text"] for s in made["segments"] if s.get("kind") != "title")
            if plain(text) != plain(chapter["text"]):
                problems.append(f"chapter {k + 1}: its segments are not its text")
            path = Path(self.machine.path("data"), made["path"])
            for i, s in enumerate(made["segments"]):
                times = {"file": str(path), "start": s["start"], "end": s["end"]}
                segments.append({**times, "text": s["text"], "stem": f"c{k}_s{i}"})
        return {"problems": problems, **self.check(segments, since)}

    def check(self, segments: list[dict[str, Any]], since: int = 0) -> dict[str, Any]:
        if self.args.no_check:
            (self.out / "unheard.json").write_text(json.dumps({"segments": segments, "since": since}), encoding="utf-8")
            return {"unheard": len(segments)}
        return heard(self.out, self.runtime, segments, since)

    def shares(self, since: int = 0) -> dict[str, dict[str, float]]:
        table: dict[str, dict[str, float]] = {}
        for _, lane, chars, seconds, tries in self.blocks()[since:]:
            row = table.setdefault(lane, {"blocks": 0, "chars": 0, "seconds": 0.0, "again": 0})
            row["blocks"] += 1
            row["chars"] += chars
            row["seconds"] = round(row["seconds"] + seconds, 2)
            row["again"] += tries > 1
        return table

    def close(self) -> dict[str, Any]:
        codes = [r.code for r in self.receivers if r.address]
        codes += [c.replace("-", "") for c in codes]
        there = [r for r in self.receivers if r.address]
        leaks = {r.machine.name: r.leaks([*codes, *self.texts]) for r in there}
        lists = subprocess.run(["ps", "-eo", "args="], capture_output=True, text=True, check=True).stdout
        leaks["host"] = [
            f"{w}: a code" for w, t in (("log", self.logs()), ("processes", lists)) for c in codes if c in t
        ]
        for hog in self.hogs:
            hog.stop()
        self.engine.stop()
        time.sleep(3)
        after = {r.machine.name: r.files() for r in there}
        left = {r.machine.name: r.stop() for r in there}
        for proxy in self.proxies:
            proxy.stop()
        return {"leaks": leaks, "files after the host left": after, "left after stopping": left}

    def report(self, found: dict[str, Any]) -> None:
        (self.out / "report.json").write_text(json.dumps(found, indent=1, ensure_ascii=False), encoding="utf-8")
        print(json.dumps(found, indent=1, ensure_ascii=False))
        print(f"-> {self.out}")
        parts = ("leaks", "files after the host left", "left after stopping")
        if found.get("problems") or any(xs for part in parts for xs in found.get(part, {}).values()):
            raise LabError("see above")


def speak(args: argparse.Namespace) -> None:
    """One model alone on one computer: a first take with the model's load, then warm ones."""
    machine = machines()[args.on]
    with Engine(machine, OUT / "speak" / f"{machine.name}-{args.model}.log") as engine:
        took = time.monotonic() - engine.started
        print(f"{machine.name}: engine ready after {took:.0f} s, {engine.hello.get('device')}", flush=True)
        engine.speech_ready()
        voice = engine.voice()
        for take in range(args.takes):
            t0 = time.monotonic()
            job = engine.call("tts.generate", voice_id=voice, text=SPEAK_TEXT, language="en", model=args.model)["job"]
            end = engine.job_end(job, 3600)
            data = end["data"]
            if end["event"] != "tts.done":
                raise LabError(f"{machine.name} {args.model}: {data}")
            took, speech = time.monotonic() - t0, data["duration_s"]
            each = f"{took:.1f} s for {speech:.1f} s of speech, {took / speech:.2f}"
            print(f"{machine.name} {args.model} take {take}: {each}", flush=True)
            machine.fetch(data["path"], OUT / "speak" / f"{machine.name}-{args.model}-{take}.wav")


class Link:
    """`mimvox-server link` driven by hand: the network's share of a block, without the host's own models."""

    def __init__(self, server: str, address: str, log: Path) -> None:
        folder = OUT / "link"
        folder.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [server, "--data-dir", str(folder), "link"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=log.open("ab"),
            text=True,
        )
        self.lines: queue.Queue[dict[str, Any]] = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.send({"address": address})

    def _read(self) -> None:
        assert self.proc.stdout
        for line in self.proc.stdout:
            self.lines.put(json.loads(line))

    def send(self, message: dict[str, Any]) -> None:
        assert self.proc.stdin
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def until(self, wanted: Callable[[dict[str, Any]], bool], timeout: float) -> dict[str, Any]:
        end = time.monotonic() + timeout
        while True:
            try:
                line = self.lines.get(timeout=max(0.0, end - time.monotonic()))
            except queue.Empty:
                raise LabError(f"the link said nothing wanted within {timeout:.0f} s") from None
            if wanted(line):
                return line

    def stop(self) -> None:
        self.proc.kill()


def trip(args: argparse.Namespace) -> None:
    """Blocks sent one after another to a receiver: how long each takes and how long the model worked on it."""
    machine = machines()[args.on]
    receiver = Receiver(machine, OUT / "link")
    (OUT / "link").mkdir(parents=True, exist_ok=True)
    receiver.start()
    proxy = Proxy(7950, machine, args.delay_ms) if args.delay_ms else None
    link = Link(args.server, receiver.through(7950) if proxy else receiver.address, OUT / "link" / "link.log")
    try:
        link.until(lambda x: any(m["id"] == args.model and m["status"] != "loading" for m in x.get("models", [])), 180)
        clip = OUT / "link" / "clip.wav"
        source = str(ROOT / VOICES["en"][0])
        shape = ["-ac", "1", "-ar", "24000", str(clip)]
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", source, *shape], check=True)
        said = "For the twentieth time that evening, the two men shook hands."
        gaps = []
        for i, sentence in enumerate(SPEAK_TEXT.replace("? ", ". ").split(". ") * args.takes):
            out = OUT / "link" / f"{i}.wav"
            params = {"temperature": 0.6, "quality": "best", "duration_factor": None, "first": False}
            block = {"backend": args.model, "text": sentence, "lang": "en", "reference": str(clip), "out": str(out)}
            t0 = time.monotonic()
            link.send(
                {"id": i + 1, "op": "synth", **block, "params": {**params, "reference_text": said, "style": None}}
            )
            answer = link.until(lambda x, n=i + 1: x.get("id") == n, 300)
            took = time.monotonic() - t0
            if not answer["ok"]:
                raise LabError(f"block {i}: {answer}")
            done = answer["result"]
            gaps.append(took - done["elapsed_s"])
            each = f"{took:.2f} s, the model {done['elapsed_s']:.2f} s, the rest {gaps[-1]:.2f} s"
            print(
                f"block {i}: {len(sentence)} chars, {done['duration_s']:.1f} s of speech, "
                f"{out.stat().st_size // 1024} KB: {each}",
                flush=True,
            )
        print(f"median of the rest: {statistics.median(gaps):.3f} s")
    finally:
        link.stop()
        print("left:", receiver.stop())
        if proxy:
            proxy.stop()


def warm(host: Host) -> None:
    """Every model loaded and every lane measured, so that the run's time is that of the work."""
    _, job, _ = host.start_book(1.5)
    end = host.engine.job_end(job, 3600)
    if end["event"] != "book.done":
        raise LabError(f"the first book: {end['data']}")


def read(args: argparse.Namespace) -> None:
    """A book on the host alone or with receivers: its time, its words and its voices."""
    host = Host(args, f"book-{args.model}-{args.with_.replace(',', '-') or 'alone'}")
    found: dict[str, Any] = {"model": args.model, "with": args.with_}
    try:
        for receiver in host.receivers:
            receiver.start()
            host.join(receiver, host.proxy(receiver, args.delay_ms) if args.delay_ms else None)
        if not args.cold:
            warm(host)
        since, before, t0 = len(host.blocks()), host.models_s(), time.monotonic()
        gauges = {r.machine.name: Gauge(r.machine) for r in host.receivers if r.machine.amd}
        bid, job, book = host.start_book(args.minutes)
        end = host.engine.job_end(job, 7200)
        found["card_busy_percent"] = {name: gauge.stop() for name, gauge in gauges.items()}
        found["took_s"] = round(time.monotonic() - t0, 1)
        if end["event"] != "book.done":
            raise LabError(f"the book: {end}")
        found["host's models_s"] = round(host.models_s() - before, 1)
        found.update(end=end["data"], shares=host.shares(since))
    finally:
        found.update(host.close())
    found.update(host.check_book(bid, book, since))
    host.report(found)


class Gauge:
    """How busy a computer's AMD card is, looked at ten times a second."""

    def __init__(self, machine: Machine) -> None:
        look = "while cat /sys/class/drm/card*/device/gpu_busy_percent; do sleep 0.1; done"
        command = ["ssh", "-T", "-o", "LogLevel=ERROR", *machine.ssh, look]
        self.proc = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
        self.seen: list[int] = []
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        assert self.proc.stdout
        for line in self.proc.stdout:
            if line.strip().isdigit():
                self.seen.append(int(line))

    def stop(self) -> float | None:
        self.proc.kill()
        return round(statistics.mean(self.seen), 1) if self.seen else None


class Hog:
    """Another program on a computer's graphics card."""

    def __init__(self, machine: Machine, runtime: dict[str, Any], *args: str) -> None:
        python = runtime["python"].get("dots") or runtime["python"]["zonos"]
        program = machine.source("tools", "receivers", "hog.py")
        self.receiver = Receiver(machine, OUT)
        self.proc = subprocess.Popen(
            machine.command([python, program, *args], {}), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True
        )
        assert self.proc.stdout
        if self.proc.stdout.readline().strip() != "ready":
            raise LabError(f"{machine.name}: hog.py did not start")

    def stop(self) -> None:
        pids = [str(pid) for pid, args in self.receiver.processes() if "hog.py" in args]
        if pids:
            self.receiver.machine.run(["kill", "-KILL", *pids], check=False)
        self.proc.kill()


def runtime_of(machine: Machine) -> dict[str, Any]:
    return tomllib.loads(machine.run(["cat", machine.runtime or machine.path("data", "runtime.toml")]))


def pulled_cable(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    proxy.tell("freeze")
    time.sleep(45)
    proxy.tell("thaw")


def asleep(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    receiver.signal("", "STOP")
    time.sleep(45)
    receiver.signal("", "CONT")


def killed(kind: str) -> Callable[[Host, Receiver, Proxy], None]:
    def do(host: Host, receiver: Receiver, proxy: Proxy) -> None:
        host.made(4, receiver.machine.name)
        receiver.signal(kind, "KILL")
        if kind == "server":
            time.sleep(15)
            left = receiver.processes()
            if left:
                raise LabError(f"still running 15 s after the listener was killed: {left}")
            receiver.start()

    return do


def slow_start(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    time.sleep(10)
    host.join(receiver, proxy)


def paused(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    host.engine.call("book.pause", id=host.book)
    host.engine.job_end(host.job, 60)
    quiet = len(host.blocks())
    time.sleep(10)
    if len(host.blocks()) != quiet:
        raise LabError("blocks were made while the book was paused")
    host.job = host.engine.call("book.resume", id=host.book)["job"]


def cancelled(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    t0 = time.monotonic()
    host.engine.call("book.cancel", id=host.book)
    end = host.engine.job_end(host.job, 60)
    print(f"cancelled after {time.monotonic() - t0:.1f} s: {end['event']}", flush=True)
    host.job = host.engine.call("book.resume", id=host.book)["job"]


def host_gone(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    host.engine.proc.kill()
    time.sleep(8)
    left = receiver.files()
    if left:
        raise LabError(f"files on the receiver after the host was killed: {left}")
    listed = subprocess.run(["ps", "-eo", "args="], capture_output=True, text=True, check=True).stdout
    links = [x for x in listed.splitlines() if x.endswith(" link") and host.machine.dir in x]
    if links:
        raise LabError(f"links left on the host: {links}")
    host.engine = host.open()
    host.engine.speech_ready()
    host.connected(host.shown()[0]["id"])
    host.job = host.engine.call("book.resume", id=host.book)["job"]


def other_code(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    """The receiver made a new code: the host's old one no longer gets in, and the book goes on without it."""
    host.made(4, receiver.machine.name)
    rid = host.shown()[0]["id"]
    receiver.signal("server", "INT")
    time.sleep(5)
    receiver.sweep()
    receiver.start(new_code=True)
    end = time.monotonic() + 90
    while host.shown()[0]["reason"] != "refused":
        if time.monotonic() > end:
            raise LabError(f"the old code: {host.shown()}")
        time.sleep(0.5)
    host.engine.call("receivers.add", address=receiver.through(proxy.port))
    host.connected(rid)


def card_full(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    hog = Hog(receiver.machine, runtime_of(receiver.machine), "--leave-gb", "0.3")
    host.hogs.append(hog)
    time.sleep(30)
    hog.stop()


def receiver_busy(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    host.hogs.append(Hog(receiver.machine, runtime_of(receiver.machine), "--busy"))


def host_busy(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    host.made(4, receiver.machine.name)
    host.hogs.append(Hog(host.machine, host.runtime, "--busy"))


def second_host(host: Host, receiver: Receiver, proxy: Proxy) -> None:
    """Another host asks for the receiver in use: it hears by whom, and the first one's work goes on."""
    host.made(4, receiver.machine.name)
    link = {"MIMVOX_LINK": str(Path(host.args.server).resolve())}
    with Engine(machines()["other"], host.out / "other-host.log", link) as other:
        for shown in other.call("receivers.list")["receivers"]:
            other.call("receivers.remove", id=shown["id"])
        other.call("receivers.add", address=receiver.address)
        end = time.monotonic() + 60
        while (shown := other.call("receivers.list")["receivers"][0])["reason"] != "busy":
            if time.monotonic() > end:
                raise LabError(f"the second host does not hear that the receiver is in use: {shown}")
            time.sleep(0.5)
        print(f"the second host: {shown['reason']}, in use by {shown['by']}", flush=True)
        host.made(3, receiver.machine.name)


FAULTS: dict[str, Callable[[Host, Receiver, Proxy], None]] = {
    "freeze": pulled_cable,
    "sleep": asleep,
    "kill-server": killed("server"),
    "kill-engine": killed("engine"),
    "kill-worker": killed("worker"),
    "late": slow_start,
    "pause": paused,
    "cancel": cancelled,
    "host-gone": host_gone,
    "new-code": other_code,
    "card-full": card_full,
    "receiver-busy": receiver_busy,
    "host-busy": host_busy,
    "second-host": second_host,
}


def fault(args: argparse.Namespace) -> None:
    """Something goes wrong in the middle of a book, which has to be whole all the same."""
    host = Host(args, f"fault-{args.what}-{args.model}")
    receiver = host.receivers[0]
    found: dict[str, Any] = {"what": args.what, "model": args.model, "with": args.with_}
    try:
        receiver.start()
        proxy = host.proxy(receiver, args.delay_ms)
        if args.what != "late":
            host.join(receiver, proxy)
        warm(host)
        since, t0 = len(host.blocks()), time.monotonic()
        host.book, host.job, book = host.start_book(args.minutes)
        FAULTS[args.what](host, receiver, proxy)
        found["fault_over_s"] = round(time.monotonic() - t0, 1)
        found["shares then"] = host.shares(since)
        end = host.engine.job_end(host.job, 7200)
        found["took_s"] = round(time.monotonic() - t0, 1)
        if end["event"] != "book.done":
            raise LabError(f"the book: {end}")
        found.update(end=end["data"], shares=host.shares(since), receivers=host.shown())
    finally:
        found.update(host.close())
        (host.out / "report.json").write_text(json.dumps(found, indent=1, ensure_ascii=False), encoding="utf-8")
    found.update(host.check_book(host.book, book, since))
    host.report(found)


def book_sound(host: Host, minutes: float) -> tuple[Path, list[dict[str, Any]]]:
    """A sound file to dub: the chapters of the newest finished book, and its lines with their times."""
    books = Path(host.machine.path("data", "books"))
    done = [d for d in books.iterdir() if (d / "segments" / "004.json").is_file()]
    if not done:
        raise LabError("read a book first: its chapters are what is dubbed")
    lines: list[dict[str, Any]] = []
    listed, at = [], 0.0
    for made in sorted((max(done, key=lambda d: d.stat().st_mtime) / "segments").glob("*.json")):
        chapter = json.loads(made.read_text(encoding="utf-8"))
        path = Path(host.machine.path("data"), chapter["path"])
        listed.append(f"file '{path}'")
        lines += [{"start": at + s["start"], "end": at + s["end"], "text": s["text"]} for s in chapter["segments"]]
        at += chapter["duration_s"]
        if at > minutes * 60:
            break
    names, sound = host.out / "chapters.txt", host.out / "source.wav"
    names.write_text("\n".join(listed), encoding="utf-8")
    command = ["ffmpeg", "-v", "error", "-f", "concat", "-safe", "0", "-i", str(names), str(sound)]
    subprocess.run(command, check=True)
    return sound, lines


def dub(args: argparse.Namespace) -> None:
    """Every line of a sound file spoken again at its time."""
    host = Host(args, f"dub-{args.model}-{args.with_.replace(',', '-') or 'alone'}")
    found: dict[str, Any] = {"model": args.model, "with": args.with_}
    try:
        for receiver in host.receivers:
            receiver.start()
            host.join(receiver, host.proxy(receiver, args.delay_ms) if args.delay_ms else None)
        warm(host)
        sound, lines = book_sound(host, args.minutes)
        since, before, t0 = len(host.blocks()), host.models_s(), time.monotonic()
        started = host.engine.call(
            "redub.render",
            voice_id=host.voice,
            path=str(sound),
            mode="respeak",
            segments=lines,
            language="en",
            model=args.model,
            timing="keep",
        )
        end = host.engine.job_end(started["job"], 7200)
        found["took_s"] = round(time.monotonic() - t0, 1)
        if end["event"] != "redub.done":
            raise LabError(f"the dub: {end}")
        found["host's models_s"] = round(host.models_s() - before, 1)
        found.update(end={k: v for k, v in end["data"].items() if k != "segments"}, shares=host.shares(since))
        placed = result_lines(end["data"]["path"])
    finally:
        found.update(host.close())
    if [plain(x["text"]) for x in placed] != [plain(x["text"]) for x in lines]:
        found["problems"] = ["the result's lines are not the lines asked for"]
    segments = [{**x, "file": end["data"]["path"], "stem": f"s{i}"} for i, x in enumerate(placed)]
    late = [round(a["start"] - b["start"], 2) for a, b in zip(placed, lines, strict=False)]
    found.update(host.check(segments, since), latest_line_s=max(late, default=0))
    host.report(found)


def say(args: argparse.Namespace) -> None:
    """One long text in Speak, alone or with receivers."""
    host = Host(args, f"say-{args.model}-{args.with_.replace(',', '-') or 'alone'}")
    found: dict[str, Any] = {"model": args.model, "with": args.with_}
    try:
        for receiver in host.receivers:
            receiver.start()
            host.join(receiver, host.proxy(receiver, args.delay_ms) if args.delay_ms else None)
        warm(host)
        text = "\n\n".join(c["text"] for c in chapters(args.minutes))
        since, before, t0 = len(host.blocks()), host.models_s(), time.monotonic()
        started = host.engine.call("tts.generate", voice_id=host.voice, text=text, language="en", model=args.model)
        end = host.engine.job_end(started["job"], 7200)
        found["took_s"] = round(time.monotonic() - t0, 1)
        if end["event"] != "tts.done":
            raise LabError(f"the speech: {end}")
        found["host's models_s"] = round(host.models_s() - before, 1)
        found.update(speech_s=end["data"]["duration_s"], shares=host.shares(since))
    finally:
        found.update(host.close())
    whole = {"file": end["data"]["path"], "start": 0, "end": end["data"]["duration_s"], "text": text, "stem": "whole"}
    found.update(host.check([whole], since))
    host.report(found)


def result_lines(path: str) -> list[dict[str, Any]]:
    for beside in sorted(Path(path).parent.rglob(f"*{Path(path).stem}*.json")):
        kept = json.loads(beside.read_text(encoding="utf-8"))
        if isinstance(kept, dict) and kept.get("segments"):
            return kept["segments"]
    raise LabError(f"{path} has no lines beside it")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("speak", help="one model alone on one computer")
    one.add_argument("--on", required=True)
    one.add_argument("--takes", type=int, default=3)
    one.set_defaults(run=speak)
    book = commands.add_parser("book", help="a book, alone or with receivers")
    book.add_argument("--minutes", type=float, default=20)
    book.add_argument("--delay-ms", type=float, default=0, help="one way, through the proxy")
    book.add_argument("--cold", action="store_true", help="without a first short book")
    book.set_defaults(run=read)
    again = commands.add_parser("dub", help="the newest book's chapters spoken again, alone or with receivers")
    again.add_argument("--minutes", type=float, default=5)
    again.add_argument("--delay-ms", type=float, default=0, help="one way, through the proxy")
    again.set_defaults(run=dub)
    long = commands.add_parser("say", help="one long text in Speak, alone or with receivers")
    long.add_argument("--minutes", type=float, default=5)
    long.add_argument("--delay-ms", type=float, default=0, help="one way, through the proxy")
    long.set_defaults(run=say)
    commands.add_parser("check", help="hear the runs made with --no-check").set_defaults(run=check)
    wrong = commands.add_parser("fault", help="a book in the middle of which something goes wrong")
    wrong.add_argument("--what", choices=list(FAULTS), required=True)
    wrong.add_argument("--minutes", type=float, default=12)
    wrong.add_argument("--delay-ms", type=float, default=0, help="one way, through the proxy")
    wrong.set_defaults(run=fault)
    sent = commands.add_parser("trip", help="blocks one after another over the link alone")
    sent.add_argument("--on", required=True)
    sent.add_argument("--takes", type=int, default=2)
    sent.add_argument("--delay-ms", type=float, default=0, help="one way, through the proxy")
    sent.add_argument("--server", default=os.environ.get("MIMVOX_LINK", ""))
    sent.set_defaults(run=trip)
    for command in (one, book, again, long, wrong, sent):
        command.add_argument("--model", required=True)
    for command in (book, again, long, wrong):
        command.add_argument("--no-check", action="store_true", help="hear it later, with `check`")
        command.add_argument("--trained", action="store_true", help="with a trained voice, which only the host has")
        command.add_argument("--with", dest="with_", default="", metavar="NAMES")
        command.add_argument("--server", default=os.environ.get("MIMVOX_LINK", ""), help="mimvox-server for the link")
    args = parser.parse_args()
    try:
        args.run(args)
    except LabError as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
