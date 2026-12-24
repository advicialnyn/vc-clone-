"""The other computers and cards that make speech for this Mimvox (docs/protocol/11-receivers.md)."""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import itertools
import json
import logging
import os
import re
import secrets
import subprocess
import sys
import unicodedata
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from . import aio, config, licence, rvc, voicefile
from . import audio_util as au
from .backends import TtsBackend
from .i18n import t
from .lanes import LANES, Attempt, Block, Busy, Lane, Refused
from .registry import Context, EngineError, method
from .workerproc import WorkerClient, WorkerDied, WorkerError, child_env

log = logging.getLogger("mimvox.receivers")

FILE = "receivers.json"
PORT = 7862
CARD = "mimvox-card://"
CANCEL_S = 30.0  # the link answers a cancel at once
LONGEST_WAIT_S = 30.0
MAX_MODELS = 32
MOST_AHEAD = 128
NO_CONVERTING_S = 300.0  # after a receiver could not convert

_ADDRESS = re.compile(
    r"mimvox://(?P<host>\[[0-9a-f:.]+(?:%[^\]\s]+)?\]|[^\s/@?#:\[\]]+)(?::(?P<port>\d{1,5}))?/(?P<code>[\w\s-]+)",
    re.IGNORECASE | re.ASCII,
)
_CODE = re.compile(r"[0-9A-HJKMNP-TV-Z]{26}")
_ALIKE = str.maketrans("OIL", "011")


def link_program() -> str | None:
    return os.environ.get("MIMVOX_LINK") or None


def _argv(program: str, data_dir: str | Path) -> list[str]:
    return [program, "--data-dir", str(data_dir), "link"]


def parse(line: Any) -> tuple[str, str]:
    """The address of a receiver with its code, and without it; a code alone has no place."""
    text = line.strip() if isinstance(line, str) else ""
    if re.fullmatch(re.escape(CARD) + r"\d{1,2}", text.lower()):
        return text.lower(), text.lower()
    found = _ADDRESS.fullmatch(text)
    code = re.sub(r"[\s-]", "", found["code"] if found else text).upper().translate(_ALIKE)
    port = int(found["port"] or PORT) if found else PORT
    if not 0 < port < 65536 or not _CODE.fullmatch(code):
        raise EngineError("bad_request", t("receivers.address"), reason="address")
    if not found:
        return code, ""
    place = f"mimvox://{found['host'].lower()}:{port}"
    return f"{place}/{code}", place


def allowed(place: str) -> bool:
    """Only other computers need the licence, a second card does not."""
    return licence.commercial() or place.startswith(CARD)


def _check_allowed(place: str) -> None:
    if not allowed(place):
        raise EngineError("bad_request", t("receivers.needs_licence"), reason="needs_licence")


@dataclasses.dataclass(frozen=True)
class Saved:
    id: str
    address: str
    name: str = ""
    on: bool = True
    trained_voices: bool = True  # they may be sent there


class VoiceFiles:
    """The trained voices as they are sent, each made for the first receiver and kept until the last one has it."""

    def __init__(self) -> None:
        self._made: dict[tuple, asyncio.Task[Path]] = {}
        self._users: dict[tuple, int] = {}
        self._names = itertools.count(1)

    @contextlib.asynccontextmanager
    async def of(self, voice: tuple, how: rvc.Conversion, folder: Path) -> AsyncIterator[Path]:
        if voice not in self._made:
            path = folder / f"{next(self._names)}{voicefile.SUFFIX}"
            self._made[voice] = aio.spawn(self._make(how, path), name="voice-file")
        self._users[voice] = self._users.get(voice, 0) + 1
        try:
            making = self._made[voice]
            await asyncio.wait({making})
            yield making.result()
        finally:
            self._users[voice] -= 1
            if not self._users[voice]:
                del self._users[voice]
                making = self._made.pop(voice)
                await asyncio.wait({making})  # a cancel would not stop the worker from writing it
                if making.exception() is None:
                    await aio.run_io(making.result().unlink)

    @staticmethod
    async def _make(how: rvc.Conversion, path: Path) -> Path:
        await aio.run_io(lambda: path.parent.mkdir(mode=0o700, parents=True, exist_ok=True))
        try:
            await how.worker.export(how.pth, how.index, path)
        except rvc.RvcError:
            await aio.run_io(lambda: path.unlink(missing_ok=True))
            raise
        return path


VOICE_FILES = VoiceFiles()


class Receiver(Lane):
    def __init__(self, saved: Saved, data_dir: str | Path) -> None:
        super().__init__()
        self.saved = saved
        self.data_dir = data_dir
        parse(saved.address)
        self.connected = False
        self.reason: str | None = None
        self.by: str | None = None
        self.called = ""
        self.system: str | None = None
        self.device: str | None = None
        self.models: dict[str, str] = {}
        self.busy = False
        self.blocks = 0
        self.speech_s = 0.0
        self._client: WorkerClient | None = None
        self._connections = 0
        self._no_room: set[str] = set()  # models that run on its processor although it has a card
        self.converts: str | None = None  # what it says of itself; an older Mimvox says nothing
        self._voices: dict[tuple, str] = {}  # the trained voices it has, by their hash
        self._sending: dict[tuple, asyncio.Task[None]] = {}
        self._trouble: tuple[str, float] | None = None  # why it does not convert now, and until when
        self._again: asyncio.TimerHandle | None = None
        self._wait = 1.0

    @property
    def place(self) -> str:
        return parse(self.saved.address)[1]

    @property
    def code(self) -> str:
        return parse(self.saved.address)[0].rpartition("/")[2]

    @property
    def label(self) -> str:  # type: ignore[override]
        host = self.place.removeprefix("mimvox://").rpartition(":")[0].strip("[]")
        return self.saved.name or self.called or host or self.place

    @property
    def _logged(self) -> str:
        return self.label or "a computer known by its code"

    def shown(self) -> dict[str, Any]:
        return {
            "id": self.saved.id,
            "address": self.place,
            "name": self.label,
            "on": self.saved.on,
            "connected": self.connected,
            "reason": "needs_licence" if self.saved.on and not allowed(self.place) else self.reason,
            "by": self.by,
            "system": self.system,
            "device": self.device,
            "models": [{"id": name, "status": status} for name, status in self.models.items()],
            "busy": self.connected and (self.busy or self.attempt is not None),
            "blocks": self.blocks,
            "speech_s": round(self.speech_s, 1),
            "trained_voices": self.gets_voices(),
            "converting": self.converting(),
        }

    def gets_voices(self) -> bool:
        return self.saved.trained_voices or self.place.startswith(CARD)

    def converting(self) -> str | None:
        """Whether it can give speech the sound of a trained voice: ``ready``, ``sending`` while a voice is on its way,
        ``missing`` without the Voice training part, ``old``, and for some minutes ``memory`` or ``failed``."""
        if not self.connected:
            return None
        if self.converts != "ready":
            return "missing" if self.converts else "old"
        if self._trouble is not None and asyncio.get_running_loop().time() < self._trouble[1]:
            return self._trouble[0]
        return "sending" if self._sending else "ready"

    async def _voice(self, client: WorkerClient, block: Block) -> str | None:
        """The hash of the block's trained voice when the receiver has it. Else it is sent, and this computer converts
        until it is there. A single short text is not worth sending one."""
        how = block.conversion
        if how is None or not self.gets_voices() or self.converting() not in ("ready", "sending"):
            return None
        voice = await aio.run_io(how.voice)
        if voice not in self._voices and voice not in self._sending and not block.alone:
            self._sending[voice] = aio.spawn(self._send(client, voice, how), name="voice-send")
        return self._voices.get(voice)

    async def _send(self, client: WorkerClient, voice: tuple, how: rvc.Conversion) -> None:
        try:
            async with VOICE_FILES.of(voice, how, Path(self.data_dir) / "tmp" / "voices") as path:
                done = await client.call("voice", {"path": str(path)}, retry=False)
            if self._client is client and self.connected:
                self._voices[voice] = str(done["sha256"])
                log.info("%s has the trained voice", self.label)
                LANES.take_back(self)  # what waits there was handed over without it
        except (WorkerError, WorkerDied, rvc.RvcError, OSError, KeyError) as exc:
            if getattr(exc, "code", None) != "lost" and not isinstance(exc, WorkerDied):
                log.warning("the trained voice was not sent to %s: %s", self.label, exc)
                self._no_converting("failed")
        finally:
            self._sending.pop(voice, None)
            RECEIVERS.changed()

    def _no_converting(self, why: str) -> None:
        self._trouble = why, asyncio.get_running_loop().time() + NO_CONVERTING_S

    def _stop_sending(self) -> None:
        for sending in self._sending.values():
            sending.cancel()

    def work_over(self) -> None:
        """What has arrived of a voice stays there, so the next work sends only the rest."""
        self._stop_sending()

    async def forget_voices(self) -> None:
        """They are deleted there, and no further block is converted there."""
        self._stop_sending()
        self._voices.clear()
        LANES.take_back(self)
        LANES.changed()
        if (client := self._client) is not None and self.connected:
            with contextlib.suppress(WorkerError, WorkerDied):
                await client.call("forget", retry=False, timeout=CANCEL_S)

    def usable(self, backend: TtsBackend) -> bool:
        return self.connected and not self.busy and self.models.get(backend.name) in ("ready", "idle")

    def on_card(self, backend: TtsBackend) -> bool:
        return self.device not in (None, "", "cpu") and backend.name not in self._no_room

    def open(self) -> None:
        """Runs the link, which connects by itself and again after a break."""
        program = link_program()
        if program is None or self._client is not None:
            return
        self._wait = 1.0
        self.worked()
        client = WorkerClient(
            "link",
            _argv(program, self.data_dir),
            child_env(),
            start_timeout=60.0,
            first_line={"address": self.saved.address, "commercial": licence.number() or None},
            on_event=lambda msg: self._heard(client, msg),
        )
        client.on_release.append(lambda: self._gone(client))
        self._client = client
        self._run(client)

    def _run(self, client: WorkerClient) -> None:
        self._again = None
        if self._client is client and not aio.closing():
            aio.spawn(self._start(client), name="link-start")

    async def _start(self, client: WorkerClient) -> None:
        if self._client is not client:
            return
        try:
            await client.start()
        except Exception as exc:
            log.warning("the link of %s did not start: %s", self._logged, exc)
            self._gone(client)

    def _gone(self, client: WorkerClient) -> None:
        if self._client is not client or self._again is not None or aio.closing():
            return
        self._again = asyncio.get_running_loop().call_later(self._wait, self._run, client)
        self._wait = min(2 * self._wait, LONGEST_WAIT_S)
        self._disconnected("lost")

    def _heard(self, client: WorkerClient, msg: dict[str, Any]) -> None:
        if self._client is not client or msg.get("event") != "state":
            return
        if not msg.get("connected"):
            self._disconnected(_clean(msg.get("reason")) or "lost", _clean(msg.get("by")))
            return
        self._wait = 1.0
        self.called = _clean(msg.get("name"))
        if not self.connected:
            log.info("%s is connected", self._logged)
            self._connections += 1
        self.connected, self.reason, self.by = True, None, None
        self.system = _clean(msg.get("system")) or None
        self.device = _clean(msg.get("device")) or self.device
        models = [m for m in msg.get("models") or [] if isinstance(m, dict)]
        self.models = {_clean(m.get("id")): _clean(m.get("status")) for m in models[:MAX_MODELS]}
        self.busy = bool(msg.get("busy"))
        self.converts = _clean(msg.get("converts")) or None
        if not self.models:  # its engine starts again and deletes what it was sent
            self._voices.clear()
        takes = msg.get("ahead")
        self.takes = min(max(takes, 0), MOST_AHEAD) if isinstance(takes, int) else 0
        RECEIVERS.changed()

    def _disconnected(self, reason: str | None, by: str | None = None) -> None:
        if self.connected or reason not in (None, self.reason):
            log.info("%s is not connected: %s", self._logged, reason or "turned off")
        self.connected, self.reason, self.by = False, reason, by or None
        self.models, self.busy, self.converts = {}, False, None
        self._voices.clear()
        self._no_room.clear()
        RECEIVERS.changed()

    async def close(self) -> None:
        client, self._client = self._client, None
        if self._again is not None:
            self._again.cancel()
            self._again = None
        if self.attempt is not None and self.attempt.task is not None:
            self.attempt.task.cancel()
        self._stop_sending()
        self._trouble = None
        for ahead in self.queue:
            assert ahead.task is not None
            ahead.task.cancel()
        self._disconnected(None)
        if client is not None:
            await client.close()

    async def make(self, attempt: Attempt) -> Path:
        block, client = attempt.block, self._client
        assert client is not None
        cold = self.models.get(block.backend.name) == "idle"
        attempt.cold = True
        clip = block.clip()
        await LANES.transcript(block, clip)
        how, voice = block.conversion, await self._voice(client, block)
        if attempt.lost:
            raise asyncio.CancelledError
        given = asyncio.get_running_loop().time()
        ahead = attempt.queued
        attempt.cold = cold and not ahead
        if not ahead:
            attempt.began = given
        p, connection = block.params, self._connections
        RECEIVERS.tell()
        try:
            done = await client.call(
                "synth",
                {
                    "backend": block.backend.name,
                    "text": block.text,
                    "lang": block.lang,
                    "commercial": licence.commercial(),
                    "reference": str(clip),
                    "params": {
                        "temperature": p.temperature,
                        "quality": p.quality,
                        "duration_factor": p.duration_factor,
                        "first": p.first,
                        "reference_text": p.reference_text,
                        "style": p.style,
                    },
                    **({"timbre": str(p.timbre)} if p.timbre else {}),
                    **(
                        {"convert": {"voice": voice, "index_rate": how.index_rate, "pitch": how.pitch}}
                        if how is not None and voice is not None
                        else {}
                    ),
                    "out": str(attempt.out),
                },
                retry=False,
            )
        except asyncio.CancelledError:
            if not await client.settled(CANCEL_S):
                await client.stop(graceful=False)
            raise
        except WorkerError as exc:
            if exc.code == "bad_request":
                raise Refused(str(exc)) from exc
            if exc.code == "busy":
                raise Busy(str(exc)) from exc
            if exc.code == "lost" and self._client is client and self._connections == connection:
                self._disconnected("lost")
            raise
        except WorkerDied as exc:
            raise WorkerError("lost", str(exc)) from exc
        seconds, ran = await aio.run_io(_check_sound, attempt.out), attempt.ran()
        if how is not None and voice is not None:
            attempt.converted = done.get("converted") is True
            trouble = done.get("trouble")
            if trouble in ("memory", "failed"):
                self._no_converting(trouble)
            elif not attempt.converted:
                self._voices = {sig: sha for sig, sha in self._voices.items() if sha != voice}
        if done.get("device") == "cpu":
            self._no_room.add(block.backend.name)
        else:
            self._no_room.discard(block.backend.name)
        whole = asyncio.get_running_loop().time() - given
        worked = _between(done.get("elapsed_s"), whole)
        if ahead:  # after a break several come at once
            if worked < whole:
                self.learn(block, worked if attempt.queued else max(ran, worked))
        else:
            self.learn(block, worked if cold else ran)
            if not cold:
                self.way(ran, worked)
        if not attempt.lost:
            self.blocks += 1
            self.speech_s += seconds
        return attempt.out

    def freed(self) -> None:
        RECEIVERS.tell()


class Receivers:
    def __init__(self) -> None:
        self.ctx: Context | None = None
        self.found: list[Receiver] = []
        self.cards: list[dict[str, str]] = []
        self._writing: asyncio.Lock | None = None

    def listed(self) -> dict[str, Any]:
        return {"receivers": [r.shown() for r in self.found], "cards": self.cards}

    def tell(self) -> None:
        if self.ctx is not None:
            self.ctx.emit("receivers", self.listed())

    def changed(self) -> None:
        self.tell()
        LANES.changed()

    async def start(self, ctx: Context) -> None:
        if link_program() is None:
            return
        self.ctx = ctx
        async with self._change(ctx):  # a request to change the list waits until it is read
            for saved in await aio.run_io(_read, _path(ctx)):
                with contextlib.suppress(EngineError):
                    self.found.append(Receiver(saved, ctx.data_dir))
            self._turn()
        self.cards = await other_cards(ctx)
        if self.found or self.cards:
            self.tell()

    def _turn(self) -> None:
        LANES.receivers[:] = used = [r for r in self.found if r.saved.on and allowed(r.place)]
        for r in used:
            r.open()

    @contextlib.asynccontextmanager
    async def _change(self, ctx: Context) -> Any:
        """The file first: what cannot be kept is not begun."""
        if link_program() is None:
            raise EngineError("not_ready", t("receivers.unavailable"))
        if self._writing is None:
            self._writing = asyncio.Lock()
        async with self._writing:
            yield

    async def _save(self, ctx: Context, wanted: list[Saved]) -> None:
        await aio.run_io(_write, _path(ctx), wanted)

    async def add(self, ctx: Context, line: Any) -> None:
        async with self._change(ctx):
            address, place = parse(line)
            _check_allowed(place)
            code = address.rpartition("/")[2]
            same = [r for r in self.found if (r.place == place if r.place and place else r.code == code)]
            old = same[0] if same else None
            if old is not None:
                address = address if place else old.saved.address  # the whole address says more than its code
                await self._replace(ctx, old, dataclasses.replace(old.saved, address=address, on=True))
                return
            saved = Saved(secrets.token_hex(4), address)
            await self._save(ctx, [*(r.saved for r in self.found), saved])
            self.found.append(Receiver(saved, ctx.data_dir))
            self._turn()
        self.changed()

    async def _replace(self, ctx: Context, old: Receiver, saved: Saved) -> None:
        await self._save(ctx, [saved if r is old else r.saved for r in self.found])
        again = saved.on != old.saved.on or saved.address != old.saved.address
        old.saved = saved
        if again:
            LANES.receivers[:] = [r for r in LANES.receivers if r is not old]
            await old.close()
        self._turn()
        self.changed()

    async def set(self, ctx: Context, rid: Any, on: Any, name: Any, trained_voices: Any = None) -> None:
        if not isinstance(on, bool | None) or not isinstance(name, str | None):
            raise EngineError("bad_request", "'on' must be true or false and 'name' a string")
        if not isinstance(trained_voices, bool | None):
            raise EngineError("bad_request", "'trained_voices' must be true or false")
        async with self._change(ctx):
            old = self._one(rid)
            if on:
                _check_allowed(old.place)
            keep = old.saved
            wanted = dataclasses.replace(
                keep,
                on=keep.on if on is None else on,
                name=keep.name if name is None else name.strip()[:80],
                trained_voices=keep.trained_voices if trained_voices is None else trained_voices,
            )
            await self._replace(ctx, old, wanted)
            if keep.trained_voices and not old.gets_voices():
                await old.forget_voices()

    async def remove(self, ctx: Context, rid: Any) -> None:
        async with self._change(ctx):
            old = self._one(rid)
            await self._save(ctx, [r.saved for r in self.found if r is not old])
            self.found.remove(old)
            self._turn()
            await old.close()

    def _one(self, rid: Any) -> Receiver:
        found = next((r for r in self.found if r.saved.id == rid), None)
        if found is None:
            raise EngineError("not_found", t("receivers.unknown"))
        return found

    async def close(self) -> None:
        LANES.receivers.clear()
        await asyncio.gather(*(r.close() for r in self.found))


RECEIVERS = Receivers()


def _clean(value: Any) -> str:
    """Words of another computer, as they are shown and logged."""
    kept = "".join(c for c in str(value or "") if unicodedata.category(c) != "Cc")
    return kept[:64].strip()


def _between(told: Any, ran: float) -> float:
    """The time a receiver tells, unless this computer measured less."""
    known = isinstance(told, int | float) and not isinstance(told, bool) and 0 <= told <= ran
    return float(told) if known else ran


def _check_sound(path: Path) -> float:
    """Its length in seconds. Raises for a file that would end the whole job later. A take of a wrong length is not the
    receiver's fault: it is judged as one of this computer would be, and one without sound is made on another."""
    with sf.SoundFile(path) as fh:
        if fh.format not in ("WAV", "WAVEX") or not 8000 <= fh.samplerate <= 192_000 or fh.channels > 2:
            raise ValueError(f"no usable sound: {fh.format}, {fh.samplerate} Hz, {fh.channels} channels")
        if au.is_too_long(fh):
            raise ValueError(f"the sound is too long: {fh.frames} samples")
        if not fh.frames:
            raise Refused("the take has no sound")
        sound = fh.read(dtype="float32")
        if len(sound) != fh.frames or not np.isfinite(sound).all():
            raise ValueError("the sound is broken")
        return float(fh.frames / fh.samplerate)


def _path(ctx: Context) -> Path:
    return Path(ctx.data_dir) / FILE


def _read(path: Path) -> list[Saved]:
    try:
        kept = json.loads(path.read_text(encoding="utf-8"))["receivers"]
        return [
            Saved(
                str(r["id"]),
                str(r["address"]),
                str(r.get("name") or ""),
                bool(r.get("on")),
                r.get("trained_voices") is not False,
            )
            for r in kept
        ]
    except FileNotFoundError:
        return []
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        log.warning("cannot read %s: %s", path, type(exc).__name__)
        return []


def _write(path: Path, wanted: list[Saved]) -> None:
    tmp = path.with_name(path.name + ".tmp")
    tmp.unlink(missing_ok=True)
    os.close(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
    if sys.platform == "win32":
        _owner_only(tmp)
    with tmp.open("w", encoding="utf-8") as fh:
        json.dump({"receivers": [dataclasses.asdict(s) for s in wanted]}, fh, ensure_ascii=False, indent=2)
    tmp.replace(path)


def _owner_only(path: Path) -> None:
    """A data folder outside the user's profile gives its files to every user of the computer."""
    system = Path(os.environ.get("SYSTEMROOT") or r"C:\Windows") / "System32"

    def run(program: str, *args: str) -> str:
        return subprocess.run(
            [str(system / program), *args],
            capture_output=True,
            encoding="utf-8",
            errors="replace",
            timeout=30,
            check=True,
            stdin=subprocess.DEVNULL,
            creationflags=aio.NO_WINDOW,
        ).stdout

    try:
        me = re.search(r"S-1-[\d-]+", run("whoami.exe", "/user", "/fo", "csv", "/nh"))
        if me is None:
            raise OSError("no user")
        run("icacls.exe", str(path), "/reset")  # /inheritance:r leaves entries that are not inherited
        run("icacls.exe", str(path), "/inheritance:r", "/grant:r", f"*{me[0]}:F")
    except (OSError, subprocess.SubprocessError) as exc:  # a drive without access lists, such as exFAT
        log.warning("%s can be read by the other users of this computer: %s", FILE, type(exc).__name__)


# The driver itself is asked: nvidia-smi lists the cards in another order than CUDA numbers them.
_CARDS = """
import ctypes, json, sys
cuda = ctypes.CDLL("nvcuda.dll" if sys.platform == "win32" else "libcuda.so.1")
count, device, name = ctypes.c_int(), ctypes.c_int(), ctypes.create_string_buffer(256)
names = []
if cuda.cuInit(0) == 0 and cuda.cuDeviceGetCount(ctypes.byref(count)) == 0:
    for n in range(count.value):
        cuda.cuDeviceGet(ctypes.byref(device), n)
        cuda.cuDeviceGetName(name, 256, device)
        names.append(name.value.decode("utf-8", "replace"))
print(json.dumps(names))
"""


async def other_cards(ctx: Context) -> list[dict[str, str]]:
    """The NVIDIA cards beside the first one, which the engine uses."""
    if config.backend(ctx.runtime) != "cuda" or not sys.platform.startswith(("linux", "win32")):
        return []
    try:
        done = await aio.run_io(
            subprocess.run,
            [sys.executable, "-I", "-c", _CARDS],
            capture_output=True,
            text=True,
            timeout=30,
            check=True,
            stdin=subprocess.DEVNULL,
            creationflags=aio.NO_WINDOW,
        )
        names = json.loads(done.stdout)
    except (OSError, ValueError, subprocess.SubprocessError):
        log.debug("the graphics cards could not be counted", exc_info=True)
        return []
    return [{"address": f"{CARD}{n}", "name": str(name)} for n, name in enumerate(names) if n > 0]


async def start(ctx: Context) -> None:
    await RECEIVERS.start(ctx)


async def shutdown() -> None:
    await RECEIVERS.close()


@method("receivers.list")
async def receivers_list(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    return RECEIVERS.listed()


@method("receivers.add")
async def receivers_add(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    await RECEIVERS.add(ctx, params.get("address"))
    return RECEIVERS.listed()


@method("receivers.set")
async def receivers_set(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    await RECEIVERS.set(ctx, params.get("id"), params.get("on"), params.get("name"), params.get("trained_voices"))
    return RECEIVERS.listed()


@method("receivers.remove")
async def receivers_remove(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    await RECEIVERS.remove(ctx, params.get("id"))
    return RECEIVERS.listed()
