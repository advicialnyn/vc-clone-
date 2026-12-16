"""The inaudible mark and the ``AI_TAG`` comment on generated speech."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from . import aio, licence, loudmark, media
from . import audio_util as au
from .i18n import t
from .registry import EngineError, system_error

MIN_S = 0.1
STRETCH_S = 600.0


def _mark(path: Path, number: int) -> None:
    info = sf.info(path)
    x, sr = sf.read(path, dtype="float32", always_2d=True)
    if len(x) >= MIN_S * sr:
        x = loudmark.add(x, sr, number)
    au.write_wav(path, x.T, sr, ai_generated=True, subtype=info.subtype)


async def mark(path: str | Path) -> None:
    """Marks and tags the WAV ``path`` in place."""
    try:
        await aio.run_io(_mark, Path(path), licence.number())
    except Exception as exc:
        detail = f"{type(exc).__name__}: {exc}"
        raise system_error(exc) or EngineError("internal", t("watermark.failed"), detail) from exc


async def mark_clip(x: np.ndarray, sr: int, path: Path) -> np.ndarray:
    """``x`` marked, through the WAV ``path`` (removed after)."""
    await aio.run_io(au.write_wav, path, x, sr)
    try:
        await mark(path)
        return (await aio.run_io(au.read_mono, path))[0]
    finally:
        await aio.run_io(path.unlink, missing_ok=True)


def _read(path: str | Path) -> int | None:
    last = media.probe(path)["duration_s"] - STRETCH_S
    for start in (0.0, last / 2, last) if last > 0 else (0.0,):
        x, _ = media.read_audio(path, loudmark.SR, STRETCH_S, start)
        number = loudmark.find(x)[0] if len(x) else None
        if number is not None:
            return number
    return None


async def read(path: str | Path) -> dict[str, Any]:
    """``{"found", "number"}`` of any audio or video; number 0 is Mimvox without a licence. A file over 10 minutes is
    read at its start, middle and end."""
    number = await aio.run_io(_read, path)
    return {"found": number is not None, "number": number}
