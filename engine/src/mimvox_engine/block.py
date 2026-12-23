"""A receiver's engine: makes the blocks of speech another computer's Mimvox sends (docs/protocol/11-receivers.md)."""

from __future__ import annotations

import asyncio
import json
import math
import re
import time
from pathlib import Path
from typing import Any

import soundfile as sf

from . import aio, backends, gpu_fallback, reflang, tts
from . import audio_util as au
from .backends import SynthParams
from .i18n import t
from .registry import REQUEST, Context, EngineError, method

HOLDER = "receiver"
_LANG = re.compile(r"[a-z]{2,3}(-[a-z0-9]{2,8}){0,2}", re.IGNORECASE | re.ASCII)  # it becomes part of a file's name
_STYLE = re.compile(r"[a-z]{1,20}", re.ASCII)
CARD_AGAIN_S = 300.0
TOLD_BYTES, TOLD_CHARS = 1 << 16, 4000  # a transcript is of 12 s at most
_NO_ROOM: dict[str, float] = {}  # since when a model runs on the processor of a computer with a card
_AT_WORK: dict[str, asyncio.Task[dict[str, Any]]] = {}
_FOLLOWED: list[Context | None] = [None]
_TOLD: list[dict[str, Any] | None] = [None]


def _device(ctx: Context) -> str:
    found = getattr(ctx, "device", None) or {}
    if found.get("backend") == "cpu" or gpu_fallback.on_cpu(gpu_fallback.SPEECH):
        return "cpu"
    return str(found.get("name") or found.get("backend") or "cpu")


def _state(ctx: Context) -> dict[str, Any]:
    installed = [b for b in backends.all_backends() if not b.blocked() and b.status() != "missing"]
    return {
        "device": _device(ctx),
        "models": [{"id": b.name, "status": b.status()} for b in installed],
        "busy": tts.is_busy() and tts.holder() != HOLDER,
    }


def _watch() -> None:
    ctx = _FOLLOWED[0]
    if ctx is not None and (now := _state(ctx)) != _TOLD[0]:
        _TOLD[0] = now
        ctx.emit("block.state", now)


@method("block.state")
async def block_state(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """What a host has to know of this computer; from the first request on, the event ``block.state`` tells changes."""
    _FOLLOWED[0], _TOLD[0] = ctx, _state(ctx)
    tts.WATCHERS.add(_watch)
    return dict(_TOLD[0])


@method("block.synth")
async def block_synth(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    commercial = params.get("commercial")
    if not isinstance(commercial, bool):
        raise EngineError("bad_request", "'commercial' must be true or false")
    backend = backends.by_name(_text(params, "backend"))
    if backend is None:
        raise EngineError("not_ready", t("tts.unavailable"), f"no voice model {params['backend'][:40]!r}")
    if commercial and backend.personal_only():
        raise EngineError("bad_request", t("licence.model", model=backend.label), reason="commercial")
    text, lang, clip = _text(params, "text"), _text(params, "lang"), Path(_text(params, "reference"))
    timbre = _text(params, "timbre") if params.get("timbre") else None
    given = params.get("params") or {}
    if not isinstance(given, dict):
        raise EngineError("bad_request", "'params' must be an object")
    quality = given.get("quality") or "best"
    style = _text(given, "style") if given.get("style") else None
    if not _LANG.fullmatch(lang) or quality not in ("best", "fast") or (style and not _STYLE.fullmatch(style)):
        raise EngineError("bad_request", "'lang', 'quality' or 'style' is none that Mimvox knows")
    how = SynthParams(
        out_path=Path(_text(params, "out")),
        temperature=_number(given, "temperature", 0.8, 0.0, 5.0),
        quality=quality,
        duration_factor=_number(given, "duration_factor", 1.0, 0.1, 10.0),
        first=bool(given.get("first")),
        reference_text=_text(given, "reference_text") if given.get("reference_text") else None,
        style=style,
        timbre=Path(timbre) if timbre else None,
        auto_stress=not commercial,
    )
    tts.check_backend_ready(backend)
    rid = str(REQUEST.get())
    with tts.holding(HOLDER, t("busy.receiver")):
        work = asyncio.get_running_loop().create_task(_make(ctx, backend, text, lang, clip, how), name=f"block-{rid}")
        _AT_WORK[rid] = work
        try:
            await asyncio.wait({work})
        except asyncio.CancelledError:
            work.cancel()
            raise
        finally:
            del _AT_WORK[rid]
        if work.cancelled():
            raise EngineError("cancelled", t("tts.cancelled"))
        return work.result()


async def _make(
    ctx: Context, backend: backends.TtsBackend, text: str, lang: str, clip: Path, how: SynthParams
) -> dict[str, Any]:
    for sound in filter(None, (clip, how.timbre)):
        if not await aio.run_io(_short, sound):
            raise EngineError("bad_request", t("backends.could_not_speak", model=backend.label), "no usable clip")
    if backend.transcript and not how.reference_text and not await aio.run_io(_transcript_fits, clip):
        raise EngineError("bad_request", t("backends.could_not_speak", model=backend.label), f"no transcript of {clip}")
    if time.monotonic() - _NO_ROOM.get(backend.name, math.inf) >= CARD_AGAIN_S:
        del _NO_ROOM[backend.name]
        await backend.try_card_again()
    await backend.prepare()
    began = time.monotonic()
    try:
        path = await backend.synthesize(text, lang, str(clip), how)
    finally:
        device = "cpu" if backend.on_cpu() else _device(ctx)
        if device == "cpu" != _device(ctx):
            _NO_ROOM.setdefault(backend.name, time.monotonic())
        else:
            _NO_ROOM.pop(backend.name, None)
    elapsed = time.monotonic() - began
    seconds = await aio.run_io(lambda: sf.info(path).duration)
    return {
        "path": path,
        "duration_s": round(seconds, 3),
        "elapsed_s": round(elapsed, 3),
        "device": device,
    }


def _short(clip: Path) -> bool:
    """A clip cut in Mimvox has 40 s at most, but a file a voice was imported from can be any length."""
    try:
        return not au.is_too_long(sf.info(clip))
    except RuntimeError:
        return False


def _transcript_fits(clip: Path) -> bool:
    """A transcript is valid only for its own clip's time and size, and for the recogniser its worker would use. This
    copy of the clip has a time of its own, and no Whisper or Omnilingual here should do the work again."""
    side = reflang.sidecar_path(clip)
    try:
        if side.stat().st_size > TOLD_BYTES:
            return False
        told = json.loads(side.read_text(encoding="utf-8"))
        st = clip.stat()
        if told["sig"][1] != st.st_size or not _is_transcript(told):
            return False
        if told["sig"] == [st.st_mtime_ns, st.st_size] and "asr" not in told:
            return True
        told["sig"] = [st.st_mtime_ns, st.st_size]
        told.pop("asr", None)
        tmp = side.with_name(side.name + ".tmp")
        tmp.write_text(json.dumps(told, ensure_ascii=False), encoding="utf-8")
        tmp.replace(side)
    except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError):
        return False
    return True


def _is_transcript(told: dict[str, Any]) -> bool:
    start, end, text, language = told["start"], told["end"], told["text"], told.get("language")
    return (
        told["version"] == reflang.SIDECAR_VERSION
        and all(isinstance(at, int | float) and not isinstance(at, bool) for at in (start, end))
        and 0 <= start < end <= au.LONGEST_S
        and isinstance(text, str)
        and 0 < len(text) <= TOLD_CHARS
        and (language is None or (isinstance(language, str) and len(language) <= 16))
    )


def _text(params: dict[str, Any], key: str) -> str:
    value = params.get(key)
    if not isinstance(value, str) or not value.strip():
        raise EngineError("bad_request", f"'{key}' must be a non-empty string")
    return value


def _number(params: dict[str, Any], key: str, default: float, least: float, most: float) -> float:
    value = params.get(key)
    if value is None:
        return default
    if (
        isinstance(value, bool)
        or not isinstance(value, int | float)
        or not (math.isfinite(value) and least <= value <= most)
    ):
        raise EngineError("bad_request", f"'{key}' must be a number from {least} to {most}")
    return float(value)


@method("block.cancel")
async def block_cancel(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    work = _AT_WORK.get(str(params.get("id")))
    if work is not None:
        work.cancel()
    return {}


def cancel_all() -> None:
    for work in list(_AT_WORK.values()):
        work.cancel()
