"""Edit's Studio: a recording as a project of tracks (one for each speaker, music, effects), and the mix of what
is left of them after the user's changes."""

from __future__ import annotations

import contextlib
import hashlib
import json
import logging
import math
import re
import shutil
import threading
import time
import uuid
from collections.abc import Collection, Iterator
from pathlib import Path
from typing import Any, NamedTuple

import numpy as np
import soundfile as sf

from .. import aio, components, config, dubmix, licence, media, pathcheck, paths, results, speech
from .. import audio_util as au
from ..i18n import t
from ..registry import Context, EngineError, method
from . import transcribe, video
from .handlers import _path, _reg_job, ranges

log = logging.getLogger("mimvox.redub.tracks")

SR = 48000  # Bandit v2's rate
STEMS = ("speech", "music", "effects")
KEEP = 5
PEAKS_PER_S = 50
FADE_S = 0.005  # a cut in the middle of a sound clicks without it
STEP = 60 * SR
MAX_CLIPS = 5000

_adding = threading.Lock()


class Clip(NamedTuple):
    file: Path
    start: int
    offset: int
    length: int


def installed(data: config.DataDir) -> bool:
    return not components.off("tracks") and speech.tracks_ready(data.root)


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


def _store(project: Path, name: str, y: np.ndarray) -> dict[str, Any]:
    """``y`` (channels, n) as ``<name>.flac``, with the loudest sample of every 1/50 s in ``<name>.peaks``, a byte
    each: 255 times its square root, which keeps steps enough for a quiet track."""
    dest, n = project / f"{name}.flac", int(y.shape[-1])
    part = dest.with_name(dest.name + ".part")
    hop = SR // PEAKS_PER_S
    peaks = []
    with sf.SoundFile(part, "w", SR, y.shape[0], subtype="PCM_16", format="FLAC") as out:
        for a in range(0, n, STEP):
            block = np.clip(np.asarray(y[:, a : a + STEP], dtype=np.float32), -1.0, 1.0)
            out.write(block.T)
            loud = np.abs(block).max(axis=0)
            loud = np.pad(loud, (0, -len(loud) % hop))
            peaks.append((np.sqrt(loud.reshape(-1, hop).max(axis=1)) * 255).astype(np.uint8))
    part.replace(dest)
    shown = dest.with_suffix(".peaks")
    shown.write_bytes(np.concatenate(peaks).tobytes())
    return {"file": dest.name, "path": dest, "peaks": shown, "duration_s": round(n / SR, 3)}


def _write_info(project: Path, info: dict[str, Any]) -> None:
    part = project / "project.json.part"
    part.write_text(json.dumps(info, ensure_ascii=False, default=paths.json_default), encoding="utf-8")
    part.replace(project / "project.json")


def _allowed() -> None:
    if components.blocked("tracks"):
        raise EngineError("bad_request", t("licence.tracks"), reason="commercial")


def _project(data: config.DataDir, params: dict[str, Any]) -> tuple[Path, dict[str, Any]]:
    _allowed()
    pid = params.get("project")
    if not isinstance(pid, str) or not re.fullmatch(r"[0-9a-f]{12}", pid):
        raise EngineError("bad_request", "'project' must be the id that redub.tracks gave")
    folder = data.tracks / pid
    try:
        info = json.loads((folder / "project.json").read_text(encoding="utf-8"))
        (folder / "project.json").touch()
    except (OSError, ValueError) as exc:
        raise EngineError("not_found", t("redub.tracks_gone"), str(exc), reason="tracks_gone") from exc
    return folder, info


def _forget_old(data: config.DataDir, keep: Collection[str] = ()) -> None:
    """All but those in ``keep`` and the ``KEEP`` others used last."""

    def used(folder: Path) -> float:
        try:
            return (folder / "project.json").stat().st_mtime
        except OSError:
            return 0.0

    others = (p for p in data.tracks.iterdir() if p.is_dir() and p.name not in keep)
    for folder in sorted(others, key=used, reverse=True)[KEEP:]:
        pathcheck.remove_tree(folder, ignore_errors=True)


def _new_project(
    data: config.DataDir,
    source: Path,
    split: dict[str, Path],
    speakers: list[Path],
    seconds: float,
    tag: str | None,
    keep: Collection[str] = (),
) -> dict[str, Any]:
    pid = uuid.uuid4().hex[:12]
    folder = data.tracks / pid
    folder.mkdir(parents=True)
    try:
        tracks = [
            {"track": "speaker", "number": k + 1, **_store(folder, f"speaker-{k + 1}", np.load(npy, mmap_mode="r"))}
            for k, npy in enumerate(speakers)
        ]
        tracks += [{"track": k, **_store(folder, k, np.load(split[k], mmap_mode="r"))} for k in ("music", "effects")]
        info = {
            "source": source,
            "duration_s": round(seconds, 3),
            "has_video": bool(media.probe(source).get("has_video")),
            "tags": {track["file"]: tag for track in tracks},
        }
        _write_info(folder, info)
    except BaseException:
        pathcheck.remove_tree(folder, ignore_errors=True)
        raise
    _forget_old(data, keep)
    return {"id": pid, "folder": folder, "tracks": tracks, **{k: info[k] for k in ("duration_s", "has_video")}}


@method("redub.tracks")
async def redub_tracks(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    path = _path(params)
    keep = params.get("keep") or []
    if not isinstance(keep, list) or not all(isinstance(pid, str) for pid in keep):
        raise EngineError("bad_request", "'keep' must be a list of project ids")
    data = config.data_dir(ctx)
    _allowed()
    if not await aio.run_io(installed, data):
        raise EngineError("not_ready", t("redub.tracks_missing"), reason="tracks_missing")
    tag = await aio.run_io(media.ai_comment, path)  # the source's own: the tracks are its sound

    async def work(job: str, finish: Any) -> None:
        t0 = time.time()
        workdir = data.tmp / job
        stages = [("decode", 4.0), ("load_model", 4.0), ("split", 62.0), ("speakers", 24.0), ("save", 6.0)]
        emit = transcribe.Emit(ctx, job, ranges(stages))
        try:
            emit.stage("decode", 0)
            mix, frames = await aio.run_io(_decode, path, workdir)
            outs = {name: workdir / f"{name}.npy" for name in STEMS}

            def progress(stage: str, pct: float) -> None:
                if stage in ("load_model", "split", "speakers"):
                    emit.stage(stage, pct)

            sp = speech.get(ctx.runtime, data.root)
            seconds = frames / SR
            res = await sp.separate_tracks(mix, outs, seconds, progress)
            emit.stage("speakers", 0)
            found = await sp.separate_speakers(outs["speech"], workdir, seconds, progress)
            emit.stage("save", 0)
            project = await aio.run_io(
                _new_project, data, path, outs, [Path(p) for p in found["files"]], seconds, tag, keep
            )
            elapsed = round(time.time() - t0, 2)
            log.info(
                "job %s (tracks): %.1fs of %s split into %d tracks in %.1fs on %s",
                job,
                seconds,
                path.name,
                len(project["tracks"]),
                elapsed,
                res["device"],
            )
            finish(
                "redub.done",
                {
                    "path": project["tracks"][0]["path"],
                    "mode": "tracks",
                    "project": project,
                    "duration_s": project["duration_s"],
                    "elapsed_s": elapsed,
                    "device": res["device"],
                    "timings_s": emit.timings(),
                },
            )
        finally:
            await aio.run_io(pathcheck.remove_tree, workdir, ignore_errors=True)

    return {"job": _reg_job(ctx, work, speech_job=True)}


@method("redub.tracks_add")
async def redub_tracks_add(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    path = _path(params)
    data = config.data_dir(ctx)
    folder, _ = await aio.run_io(_project, data, params)

    def add() -> dict[str, Any]:
        probed = media.probe(path)
        if not probed["has_audio"]:
            raise EngineError("bad_request", t("redub.no_usable_audio"))
        channels = 1 if int(probed.get("channels") or 0) == 1 else 2
        y = media.decode_pcm(path, SR, channels=channels).reshape(channels, -1)
        if not y.shape[-1]:
            raise EngineError("bad_request", t("redub.no_usable_audio"))
        added = _store(folder, f"own-{uuid.uuid4().hex[:8]}", y)
        tag = media.ai_comment(path)
        with _adding:
            _, info = _project(data, params)
            info["tags"][added["file"]] = tag
            _write_info(folder, info)
        return {**added, "name": path.name}

    return await aio.run_io(add)


def _samples(clip: dict[str, Any], key: str) -> int:
    v = clip.get(key, 0)
    if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v) or v < 0:
        raise EngineError("bad_request", f"'{key}' of a clip must be a number of seconds")
    return round(v * SR)


def _clips(folder: Path, info: dict[str, Any], params: dict[str, Any]) -> list[Clip]:
    """The clips that are heard. Blocking."""
    tracks = params.get("tracks")
    if not isinstance(tracks, list) or not all(isinstance(x, dict) for x in tracks):
        raise EngineError("bad_request", "'tracks' must be a list of tracks with their clips")
    out = []
    for track in tracks:
        clips = track.get("clips")
        if not isinstance(clips, list) or not all(isinstance(c, dict) for c in clips):
            raise EngineError("bad_request", "'clips' must be a list")
        for c in clips if not track.get("muted") else []:
            if not isinstance(c.get("file"), str) or c["file"] not in info["tags"]:
                raise EngineError("bad_request", "'file' of a clip must be a file of this project")
            clip = Clip(folder / c["file"], *(_samples(c, k) for k in ("start_s", "offset_s", "length_s")))
            if clip.length:
                out.append(clip)
    if len(out) > MAX_CLIPS:
        raise EngineError("bad_request", f"at most {MAX_CLIPS} clips")
    if not out:
        raise EngineError("bad_request", t("redub.tracks_silent"))
    return out


def _total(info: dict[str, Any], clips: list[Clip]) -> int:
    """Sound added past the end makes a recording longer, not a video."""
    own = round(info["duration_s"] * SR)
    return own if info["has_video"] else max(own, *(c.start + c.length for c in clips))


def _blocks(clip: Clip) -> Iterator[tuple[int, np.ndarray]]:
    """(position in the mix, (channels, n)) pieces with a short fade at both ends."""
    fade = max(1, min(int(FADE_S * SR), clip.length // 2))
    with sf.SoundFile(clip.file) as f:
        length = min(clip.length, max(0, f.frames - clip.offset))
        f.seek(min(clip.offset, f.frames))
        for a in range(0, length, STEP):
            y = f.read(min(STEP, length - a), dtype="float32", always_2d=True).T
            at = np.arange(a, a + y.shape[1], dtype=np.float32)
            yield clip.start + a, y * np.clip(np.minimum(at + 1, length - at) / fade, 0.0, 1.0)


def _mix(info: dict[str, Any], clips: list[Clip]) -> np.ndarray:
    total = _total(info, clips)
    channels = 1
    for file in {c.file for c in clips}:
        channels = max(channels, sf.info(file).channels)
    out = np.zeros((channels, total), dtype=np.float32)
    for clip in clips:
        for at, block in _blocks(clip):
            fits = min(block.shape[1], max(0, total - at))
            out[:, at : at + fits] += block[:, :fits]
    return dubmix.limit(out, SR)[0]


@method("redub.tracks_preview")
async def redub_tracks_preview(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    data = config.data_dir(ctx)

    def make() -> dict[str, Any]:
        folder, info = _project(data, params)
        clips = _clips(folder, info, params)
        key = hashlib.sha256(repr([(c.file.name, *c[1:]) for c in clips]).encode()).hexdigest()[:16]
        dest = folder / f"preview-{key}.wav"
        if not dest.is_file():
            au.write_wav(dest, _mix(info, clips), SR)
        for old in folder.glob("preview-*.wav"):
            if old != dest:
                with contextlib.suppress(OSError):  # Windows: the app may still be playing it
                    old.unlink()
        return {"path": dest, "duration_s": round(_total(info, clips) / SR, 3)}

    return await aio.run_io(make)


@method("redub.tracks_export")
async def redub_tracks_export(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    data = config.data_dir(ctx)
    folder, info = await aio.run_io(_project, data, params)
    clips = await aio.run_io(_clips, folder, info, params)
    out_fmt = await aio.run_io(media.output_format, params)
    source = Path(info["source"])
    if params.get("output") == "video":
        source = await aio.run_io(config.input_file, info["source"], "path", t("redub.file_gone"))
    out = await aio.run_io(video.options, {"output": params.get("output"), "keep_background": False}, source)
    tag = media.join_tags(info["tags"][c.file.name] for c in clips)

    async def work(job: str, finish: Any) -> None:
        t0 = time.time()
        workdir = data.tmp / job
        emit = transcribe.Emit(ctx, job, ranges([("mix", 40.0), ("mux", 30.0), ("save", 30.0)]))
        made = workdir / f"video.{out.container}"

        # In one step at the end: a cancelled export leaves nothing in the results.
        def save(mix: np.ndarray) -> tuple[dict[str, Any], dict[str, Any]]:
            also = (out.container,) if out.video else ()
            saved = media.save_result(data, mix, SR, "redub_", out_fmt, also, tag or False)
            video_path = None
            if out.video:
                video_path = Path(saved["path"]).with_suffix("." + out.container)
                shutil.move(made, video_path)
            fields = {
                "kind": "redub",
                "mode": "tracks",
                "source_name": source.name,
                "duration_s": au.duration_s(mix, SR),
                "elapsed_s": round(time.time() - t0, 2),
                "video_path": video_path,
            }
            made_under = licence.read_label(au.tag_licences(tag))
            results.record(saved, {**fields, "ai_generated": tag is not None, "licence": made_under})
            return saved, fields

        try:
            emit.stage("mix", 0)
            mix = await aio.run_io(_mix, info, clips)
            if out.video:
                emit.stage("mux", 0)
                wav = await aio.run_io(video.write_mix_wav, workdir / "mix.wav", mix, SR)
                await aio.run_io(video.mux, source, wav, made, out.container, None, None, tag or False)
            emit.stage("save", 0)
            saved, fields = await aio.run_io(save, mix)
            emit.stage("save", 100)
            video_path = fields["video_path"]
            log.info("job %s (tracks export): %.1fs -> %s", job, fields["duration_s"], video_path or saved["path"])
            finish("redub.done", {**saved, **{k: v for k, v in fields.items() if k != "kind"}})
        finally:
            await aio.run_io(pathcheck.remove_tree, workdir, ignore_errors=True)

    return {"job": _reg_job(ctx, work, speech_job=True, exclusive=False)}
