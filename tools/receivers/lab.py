"""Receivers on real computers: speed, order and what happens when one goes away (docs/protocol/11-receivers.md).

    python tools/receivers/lab.py speak --on arch --model zonos

The computers are in ~/.config/mimvox-receivers-lab/machines.toml. Each has a test folder with the source in `src` and
the installed voice models in `data`; the host's engine uses the runtime it names and a data folder of its own.
"""

from __future__ import annotations

import argparse
import itertools
import json
import queue
import shlex
import subprocess
import sys
import threading
import time
import tomllib
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath, PureWindowsPath
from typing import Any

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
END_EVENTS = ("job.error", "tts.done", "tts.error", "book.done", "book.error", "book.paused", "redub.done",
              "redub.error", "redub.transcript")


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
        return ["ssh", "-T", "-o", "BatchMode=yes", "-o", "LogLevel=ERROR", "-o", "ServerAliveInterval=30", *self.ssh,
                script]

    def run(self, args: Iterable[str], check: bool = True) -> str:
        done = subprocess.run(self.command(args, {}), capture_output=True, text=True, stdin=subprocess.DEVNULL)
        if check and done.returncode:
            raise LabError(f"{self.name}: {done.stderr.strip()[-400:]}")
        return done.stdout

    def fetch(self, there: str, here: Path) -> Path:
        here.parent.mkdir(parents=True, exist_ok=True)
        if not self.ssh:
            here.write_bytes(Path(there).read_bytes())
            return here
        source = there.replace("\\", "/")
        subprocess.run(["scp", "-q", "-o", "BatchMode=yes", *self.ssh[:-1], f"{self.ssh[-1]}:{source}", str(here)],
                       check=True, stderr=subprocess.DEVNULL)
        return here

    def isolation(self) -> dict[str, str]:
        if self.os == "windows":
            return {"LOCALAPPDATA": self.path("localappdata")}
        return {"XDG_CONFIG_HOME": self.path("config"), "XDG_CACHE_HOME": self.path("cache"),
                "XDG_DATA_HOME": self.path("share")}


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
            reader = ["cmd", "/c", "type", runtime] if machine.os == "windows" else ["cat", runtime]
            text = machine.run(reader)
        python = tomllib.loads(text)["python"]["engine"]
        source = str(ROOT / "engine" / "src") if not machine.ssh else machine.path("src", "engine", "src")
        args = [python, "-m", "mimvox_engine", "serve", "--runtime", runtime, "--data-dir", machine.path("data")]
        if not machine.ssh:
            Path(machine.path("data")).mkdir(parents=True, exist_ok=True)
        env = {**machine.isolation(), "PYTHONPATH": source, **(env or {})}
        self.started = time.monotonic()
        self.proc = subprocess.Popen(machine.command(args, env), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=log.open("wb"), text=True, encoding="utf-8")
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
        here = str(ROOT / clip) if not self.machine.ssh else self.machine.path("src", *clip.split("/"))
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

    def __enter__(self) -> Engine:
        return self

    def __exit__(self, *_: object) -> None:
        self.stop()


def speak(args: argparse.Namespace) -> None:
    """One model alone on one computer: a first take with the model's load, then warm ones."""
    machine = machines()[args.on]
    with Engine(machine, OUT / "speak" / f"{machine.name}-{args.model}.log") as engine:
        print(f"{machine.name}: engine ready after {time.monotonic() - engine.started:.0f} s, "
              f"{engine.hello.get('device')}", flush=True)
        engine.speech_ready()
        voice = engine.voice()
        for take in range(args.takes):
            t0 = time.monotonic()
            job = engine.call("tts.generate", voice_id=voice, text=SPEAK_TEXT, language="en", model=args.model)["job"]
            end = engine.job_end(job, 3600)
            data = end["data"]
            if end["event"] != "tts.done":
                raise LabError(f"{machine.name} {args.model}: {data}")
            took = time.monotonic() - t0
            print(f"{machine.name} {args.model} take {take}: {took:.1f} s for {data['duration_s']:.1f} s of speech, "
                  f"{took / data['duration_s']:.2f}", flush=True)
            machine.fetch(data["path"], OUT / "speak" / f"{machine.name}-{args.model}-{take}.wav")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    one = commands.add_parser("speak", help="one model alone on one computer")
    one.add_argument("--on", required=True)
    one.add_argument("--model", required=True)
    one.add_argument("--takes", type=int, default=3)
    one.set_defaults(run=speak)
    args = parser.parse_args()
    try:
        args.run(args)
    except LabError as error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
