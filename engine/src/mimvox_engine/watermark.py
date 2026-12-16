"""The inaudible mark and the ``AI_TAG`` comment on generated speech."""

from __future__ import annotations

import asyncio
import threading
from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from . import aio, licence, loudmark, media
from . import audio_util as au
from .i18n import t
from .registry import Context, EngineError, failure, method, system_error

MIN_S = 0.1
_running: set[str] = set()


def _mark_clip(x: np.ndarray, sr: int, number: int) -> np.ndarray:
    return loudmark.add(x, sr, number) if len(x) >= MIN_S * sr else x


def _mark(path: Path, number: int) -> None:
    info = sf.info(path)
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    au.write_wav(path, _mark_clip(x, sr, number).T, sr, ai_generated=True, subtype=info.subtype)


def _failed(exc: Exception) -> EngineError:
    detail = f"{type(exc).__name__}: {exc}"
    return system_error(exc) or EngineError("internal", t("watermark.failed"), detail)


async def mark(path: str | Path) -> None:
    """Marks and tags the WAV ``path`` in place."""
    try:
        await aio.run_io(_mark, Path(path), licence.number())
    except Exception as exc:
        raise _failed(exc) from exc


async def mark_clip(x: np.ndarray, sr: int) -> np.ndarray:
    """``x`` marked, without a file."""
    try:
        return await aio.run_io(_mark_clip, x, sr, licence.number())
    except Exception as exc:
        raise _failed(exc) from exc


def _check(path: Path, seconds: float, tick: loudmark.Tick) -> dict[str, Any]:
    def sound(start: float, length: float) -> np.ndarray:
        return media.read_audio(path, loudmark.SR, length, start)[0]

    def label(number: int) -> str | None:
        return licence.label(number) if number else None

    marks = loudmark.find(sound, seconds, tick)
    numbers = {m.number for m in marks}
    tag = media.own_tag(path)
    return {
        "found": bool(marks) or tag is not None,
        "readable": bool(marks),
        "licence": label(*numbers) if len(numbers) == 1 else None,
        "tag": label(au.tag_licence(tag) or 0) if tag else None,
        "marks": [{"licence": label(m.number), "start": m.start, "end": m.end} for m in marks],
        "seconds": seconds,
    }


async def _run(ctx: Context, job: str, path: Path, seconds: float) -> None:
    stop = threading.Event()
    shown, searched = (-1, ""), False

    def tick(stage: str, done: float) -> None:
        nonlocal shown, searched
        if stop.is_set():
            raise InterruptedError
        searched = searched or stage == "search"
        low, high = (50, 90) if stage == "search" else (90, 100) if searched else (0, 50)
        now = (max(shown[0], int(low + (high - low) * done)), stage)
        if now != shown:
            shown = now
            ctx.emit("watermark.progress", {"stage": stage, "pct": now[0]}, job=job)

    def end(event: str, data: dict[str, Any]) -> None:
        _running.discard(job)  # free before the app can see the end and start the next one
        ctx.emit(event, data, job=job)

    work = asyncio.ensure_future(aio.run_io(_check, path, seconds, tick))
    try:
        end("watermark.done", await asyncio.shield(work))
    except asyncio.CancelledError:
        stop.set()
        await asyncio.wait([work])
        end("watermark.error", {"code": "cancelled", "message": t("watermark.cancelled")})
    except Exception as exc:
        end("watermark.error", failure(exc, t("watermark.not_checked")))


@method("watermark.read")
async def watermark_read(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    path = await aio.run_io(media._check_file, params.get("path"))
    info = await aio.run_io(media.probe, path)
    if not info["has_audio"]:
        raise EngineError("bad_request", t("media.no_audio_track"))
    if _running:
        raise EngineError("busy", t("watermark.busy"))

    async def run(job: str) -> None:
        await _run(ctx, job, path, info["duration_s"])

    job = ctx.start_job(run)
    _running.add(job)
    return {"job": job}


@method("watermark.cancel")
async def watermark_cancel(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    job = params.get("job")
    if job is not None and not isinstance(job, str):
        raise EngineError("bad_request", "'job' must be a job id")
    hit = [j for j in _running if job in (None, j)]
    for j in hit:
        ctx.cancel(j)
    return {"cancelled": bool(hit)}
