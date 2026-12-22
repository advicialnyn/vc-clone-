"""A receiver's engine: makes the blocks of speech another computer's Mimvox sends (docs/protocol/11-receivers.md)."""

from __future__ import annotations

import asyncio
import json
import time
from pathlib import Path
from typing import Any

import soundfile as sf

from . import aio, backends, gpu_fallback, licence, reflang, tts
from .backends import SynthParams
from .i18n import t
from .registry import REQUEST, Context, EngineError, method

HOLDER = "receiver"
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
    if licence.commercial():
        raise EngineError("bad_request", t("receivers.commercial"), reason="commercial")
    backend = backends.by_name(_text(params, "backend"))
    if backend is None:
        raise EngineError("not_ready", t("tts.unavailable"), f"no voice model {params['backend']!r}")
    text, lang, clip = _text(params, "text"), _text(params, "lang"), Path(_text(params, "reference"))
    timbre = params.get("timbre")
    given = params.get("params") or {}
    how = SynthParams(
        out_path=Path(_text(params, "out")),
        temperature=float(given.get("temperature", 0.8)),
        quality=str(given.get("quality") or "best"),
        duration_factor=float(given.get("duration_factor") or 1.0),
        first=bool(given.get("first")),
        reference_text=given.get("reference_text") or None,
        style=given.get("style") or None,
        timbre=Path(timbre) if timbre else None,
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
    if backend.transcript and not how.reference_text and not await aio.run_io(_transcript_fits, clip):
        raise EngineError("bad_request", t("backends.could_not_speak", model=backend.label), f"no transcript of {clip}")
    await backend.prepare()
    began = time.monotonic()
    path = await backend.synthesize(text, lang, str(clip), how)
    elapsed = time.monotonic() - began
    seconds = await aio.run_io(lambda: sf.info(path).duration)
    return {
        "path": path,
        "duration_s": round(seconds, 3),
        "elapsed_s": round(elapsed, 3),
        "device": "cpu" if backend.on_cpu() else _device(ctx),
    }


def _transcript_fits(clip: Path) -> bool:
    """A transcript is valid only for its own clip's time and size, and for the recogniser its worker would use. This
    copy of the clip has a time of its own, and no Whisper or Omnilingual here should do the work again."""
    if reflang.read_sidecar(clip) is not None:
        return True
    side = reflang.sidecar_path(clip)
    try:
        told = json.loads(side.read_text(encoding="utf-8"))
        st = clip.stat()
        if told["sig"][1] != st.st_size:
            return False
        told["sig"] = [st.st_mtime_ns, st.st_size]
        told.pop("asr", None)
        tmp = side.with_name(side.name + ".tmp")
        tmp.write_text(json.dumps(told, ensure_ascii=False), encoding="utf-8")
        tmp.replace(side)
    except (OSError, ValueError, KeyError, IndexError, TypeError, AttributeError):
        return False
    return True


def _text(params: dict[str, Any], key: str) -> str:
    value = params.get(key)
    if not isinstance(value, str) or not value.strip():
        raise EngineError("bad_request", f"'{key}' must be a non-empty string")
    return value


@method("block.cancel")
async def block_cancel(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    work = _AT_WORK.get(str(params.get("id")))
    if work is not None:
        work.cancel()
    return {}


def cancel_all() -> None:
    for work in list(_AT_WORK.values()):
        work.cancel()
