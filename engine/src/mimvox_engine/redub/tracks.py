"""Edit's Split tracks: a recording into speech, music and effects with Bandit v2."""

from __future__ import annotations

import logging
import time
from pathlib import Path
from typing import Any

import numpy as np

from .. import aio, components, config, licence, media, pathcheck, results, speech
from .. import audio_util as au
from ..i18n import t
from ..registry import Context, EngineError, method
from . import transcribe
from .handlers import _path, _reg_job, ranges

log = logging.getLogger("mimvox.redub.tracks")

SR = 48000  # Bandit v2's rate
TRACKS = ("speech", "music", "effects")


def installed(data: config.DataDir) -> bool:
    return not components.off("tracks") and speech.tracks_path(data.root).is_file()


def _decode(path: Path, folder: Path) -> tuple[Path, int]:
    """``<folder>/mix.npy``: float32 ``(channels, n)`` at 48 kHz, at most stereo; returns (path, n)."""
    info = media.probe(path)
    if not info["has_audio"] or float(info["duration_s"] or 0) < 0.2:
        raise EngineError("bad_request", t("redub.no_usable_audio"))
    channels = 1 if int(info.get("channels") or 0) == 1 else 2
    y = media.decode_pcm(path, SR, channels=channels).reshape(channels, -1)
    if y.shape[-1] < SR * 0.2:
        raise EngineError("bad_request", t("redub.no_usable_audio"))
    folder.mkdir(parents=True, exist_ok=True)
    out = folder / "mix.npy"
    np.save(out, np.ascontiguousarray(y, dtype=np.float32))
    return out, int(y.shape[-1])


def _save(data: config.DataDir, npy: Path, track: str, fmt: str, tag: str | None) -> dict[str, Any]:
    return media.save_result(data, np.load(npy, mmap_mode="r"), SR, f"{track}_", fmt, (), tag or False)


@method("redub.tracks")
async def redub_tracks(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    path = _path(params)
    data = config.data_dir(ctx)
    if not await aio.run_io(installed, data):
        raise EngineError("not_ready", t("redub.tracks_missing"), reason="tracks_missing")
    out_fmt = await aio.run_io(media.output_format, params)
    tag = await aio.run_io(media.ai_comment, path)  # the source's own: the tracks are its sound
    made_under = au.tag_licences(tag)

    async def work(job: str, finish: Any) -> None:
        t0 = time.time()
        workdir = data.tmp / job
        emit = transcribe.Emit(ctx, job, ranges([("decode", 4.0), ("load_model", 4.0), ("split", 84.0), ("save", 8.0)]))
        try:
            emit.stage("decode", 0)
            mix, frames = await aio.run_io(_decode, path, workdir)
            outs = {name: workdir / f"{name}.npy" for name in TRACKS}

            def progress(stage: str, pct: float) -> None:
                if stage in ("load_model", "split"):
                    emit.stage(stage, pct)

            sp = speech.get(ctx.runtime, data.root)
            res = await sp.separate_tracks(mix, outs, frames / SR, progress)
            emit.stage("save", 0)
            duration = round(frames / SR, 2)
            elapsed = round(time.time() - t0, 2)
            tracks = []
            for i, name in enumerate(reversed(TRACKS)):  # speech last: the newest result is listed first
                saved = await aio.run_io(_save, data, outs[name], name, out_fmt, tag)
                fields = {
                    "kind": "redub",
                    "mode": "tracks",
                    "track": name,
                    "source_name": path.name,
                    "duration_s": duration,
                    "elapsed_s": elapsed,
                    "ai_generated": tag is not None,
                    "licence": licence.read_label(made_under),
                }
                await aio.run_io(results.record, saved, fields)
                tracks.insert(0, {"track": name, **saved})
                emit.stage("save", 100.0 * (i + 1) / len(TRACKS))
            log.info(
                "job %s (tracks): %.1fs of %s split in %.1fs on %s", job, duration, path.name, elapsed, res["device"]
            )
            finish(
                "redub.done",
                {
                    **tracks[0],
                    "mode": "tracks",
                    "tracks": tracks,
                    "duration_s": duration,
                    "elapsed_s": elapsed,
                    "device": res["device"],
                    "timings_s": emit.timings(),
                },
            )
        finally:
            await aio.run_io(pathcheck.remove_tree, workdir, ignore_errors=True)

    return {"job": _reg_job(ctx, work, speech_job=True)}
