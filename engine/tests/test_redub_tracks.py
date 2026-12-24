import asyncio
import json
import os
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import audio_util as au
from mimvox_engine import config, licence, media, results, speakers, speech
from mimvox_engine.redub import tracks, video
from mimvox_engine.registry import EngineError

SR = 48000
needs_ffmpeg = pytest.mark.skipif(
    media.ffmpeg_path() is None or media.ffprobe_path() is None, reason="needs ffmpeg and ffprobe"
)


class Ctx:
    def __init__(self, tmp_path):
        self.data_dir = str(tmp_path / "data")
        self.runtime = {}
        self.events = []
        self.jobs = {}

    def emit(self, event, data, job=None):
        self.events.append((event, data))

    def start_job(self, fn):
        job = f"job-{len(self.jobs) + 1}"
        self.jobs[job] = fn
        return job

    def finish(self, started):
        asyncio.run(self.jobs[started["job"]](started["job"]))
        event, done = self.events[-1]
        assert event == "redub.done", done
        return done


class FakeWorker:
    """Half of the mix is speech, a quarter music and a quarter effects; the first second of the speech is one person's
    and the rest another's."""

    async def separate_tracks(self, audio_npy, outs, seconds, progress):
        mix = np.load(audio_npy)
        for name, share in (("speech", 0.5), ("music", 0.25), ("effects", 0.25)):
            np.save(outs[name], mix * share)
        progress("split", 100)
        return {"device": "cpu"}

    async def separate_speakers(self, speech_npy, folder, seconds, progress):
        speech_ = np.load(speech_npy)
        files = []
        for k, part in enumerate((slice(0, SR), slice(SR, None))):
            y = np.zeros_like(speech_)
            y[:, part] = speech_[:, part]
            files.append(str(Path(folder) / f"speaker-{k + 1}.npy"))
            np.save(files[-1], y)
        progress("speakers", 100)
        return {"device": "cpu", "files": files}


def sine(path, seconds, hz=220, comment=None):
    t = np.arange(int(seconds * SR)) / SR
    y = np.stack([0.3 * np.sin(2 * np.pi * hz * t), 0.2 * np.sin(2 * np.pi * 1.5 * hz * t)]).astype(np.float32)
    with sf.SoundFile(path, "w", SR, 2, "PCM_16") as out:
        if comment:
            out.comment = comment
        out.write(y.T)
    return y


@pytest.fixture
def split(tmp_path, monkeypatch):
    """(ctx, the project, the source's samples) of a recording of 3 s."""
    ctx = Ctx(tmp_path)
    monkeypatch.setattr(speech, "tracks_ready", lambda _root: True)
    monkeypatch.setattr(speech, "get", lambda runtime, root: FakeWorker())
    source = tmp_path / "scene.wav"
    y = sine(source, 3.0)
    done = ctx.finish(asyncio.run(tracks.redub_tracks(ctx, {"path": str(source)})))
    assert not any((tmp_path / "data" / "tmp").glob("job-*"))
    return ctx, done["project"], y


def whole(project):
    """The edit that changes nothing."""
    seconds = project["duration_s"]
    return [
        {"clips": [{"file": x["file"], "start_s": 0.0, "offset_s": 0.0, "length_s": seconds}]}
        for x in project["tracks"]
    ]


def preview(ctx, project, edit):
    got = asyncio.run(tracks.redub_tracks_preview(ctx, {"project": project["id"], "tracks": edit}))
    y, sr = sf.read(got["path"], dtype="float32", always_2d=True)
    assert sr == SR and len(y) == round(got["duration_s"] * SR)
    return y.T


def test_without_the_models_it_says_what_to_install(tmp_path):
    sine(tmp_path / "a.wav", 1.0)
    with pytest.raises(EngineError) as err:
        asyncio.run(tracks.redub_tracks(Ctx(tmp_path), {"path": str(tmp_path / "a.wav")}))
    assert (err.value.code, err.value.reason) == ("not_ready", "tracks_missing")
    assert "Settings > Modules" in err.value.message


def test_commercial_mode_leaves_it_out(tmp_path):
    sine(tmp_path / "a.wav", 1.0)
    licence.load(427193)
    try:
        with pytest.raises(EngineError) as err:
            asyncio.run(tracks.redub_tracks(Ctx(tmp_path), {"path": str(tmp_path / "a.wav")}))
    finally:
        licence.load(None)
    assert err.value.reason == "commercial"


@needs_ffmpeg
def test_a_split_gives_a_track_for_each_speaker_music_and_effects(split):
    _, project, y = split
    assert [(x["track"], x.get("number")) for x in project["tracks"]] == [
        ("speaker", 1),
        ("speaker", 2),
        ("music", None),
        ("effects", None),
    ]
    assert (project["duration_s"], project["has_video"]) == (3.0, False)
    total = sum(sf.read(x["path"], dtype="float32")[0].T for x in project["tracks"])
    assert np.abs(total - y).max() < 1e-3
    peaks = np.frombuffer(Path(project["tracks"][0]["peaks"]).read_bytes(), dtype=np.uint8)
    assert len(peaks) == 150 and peaks[:50].min() > 90 and peaks[50:].max() == 0


@needs_ffmpeg
def test_the_mix_of_an_untouched_split_is_the_recording(split):
    ctx, project, y = split
    fade = int(tracks.FADE_S * SR)
    assert np.abs(preview(ctx, project, whole(project)) - y)[:, fade:-fade].max() < 1e-3


@needs_ffmpeg
def test_muted_and_removed_parts_are_not_heard(split):
    ctx, project, y = split
    edit = whole(project)
    edit[2]["muted"] = True
    file = project["tracks"][0]["file"]
    edit[0]["clips"] = [
        {"file": file, "start_s": 0.0, "offset_s": 0.0, "length_s": 0.25},
        {"file": file, "start_s": 0.75, "offset_s": 0.75, "length_s": 2.25},
    ]
    got = preview(ctx, project, edit)
    assert np.abs(got[:, SR // 2 - 4800 : SR // 2] - y[:, SR // 2 - 4800 : SR // 2] * 0.25).max() < 1e-3
    assert np.abs(got[:, 2 * SR : 2 * SR + 4800] - y[:, 2 * SR : 2 * SR + 4800] * 0.75).max() < 1e-3


@needs_ffmpeg
def test_own_audio_is_heard_where_it_was_put_and_makes_a_recording_longer(split, tmp_path):
    ctx, project, _ = split
    own = sine(tmp_path / "own.wav", 1.0, hz=500)
    added = asyncio.run(tracks.redub_tracks_add(ctx, {"project": project["id"], "path": str(tmp_path / "own.wav")}))
    assert (added["duration_s"], added["name"]) == (1.0, "own.wav") and Path(added["peaks"]).stat().st_size == 50
    edit = [{"clips": [{"file": added["file"], "start_s": 2.5, "offset_s": 0.0, "length_s": 1.0}]}]
    got = preview(ctx, project, edit)
    assert got.shape[1] == round(3.5 * SR) and not got[:, : int(2.5 * SR)].any()
    fade = int(tracks.FADE_S * SR)
    assert np.abs(got[:, int(2.5 * SR) :] - own)[:, fade:-fade].max() < 1e-3


@needs_ffmpeg
def test_only_the_last_preview_is_kept(split):
    ctx, project, _ = split
    edit = whole(project)
    preview(ctx, project, edit)
    edit[0]["muted"] = True
    preview(ctx, project, edit)
    assert len(list(Path(project["folder"]).glob("preview-*"))) == 1


@needs_ffmpeg
def test_an_export_is_a_result_with_the_licence_of_what_is_heard(split, tmp_path):
    ctx, project, _ = split
    sine(tmp_path / "made.wav", 1.0, comment=au.ai_tag((427193,)))
    added = asyncio.run(tracks.redub_tracks_add(ctx, {"project": project["id"], "path": str(tmp_path / "made.wav")}))
    own = {"clips": [{"file": added["file"], "start_s": 0.0, "offset_s": 0.0, "length_s": 1.0}]}
    for edit, made in (([*whole(project), {**own, "muted": True}], False), ([*whole(project), own], True)):
        params = {"project": project["id"], "tracks": edit, "output_format": "flac"}
        done = ctx.finish(asyncio.run(tracks.redub_tracks_export(ctx, params)))
        assert (done["mode"], done["video_path"], Path(done["path"]).suffix) == ("tracks", None, ".flac")
        side = json.loads(results.sidecar_path(done["path"]).read_text(encoding="utf-8"))
        assert (side["mode"], side["source_name"], side["ai_generated"]) == ("tracks", "scene.wav", made)
        assert side["licence"] == ("MVX-0427193" if made else None)
        assert media.is_ai_generated(done["path"]) is made


@needs_ffmpeg
def test_a_cancelled_video_export_leaves_no_result(split, monkeypatch):
    ctx, project, _ = split
    outputs = Path(ctx.data_dir) / "outputs"

    def stopped(*_args):
        raise asyncio.CancelledError

    monkeypatch.setattr(video, "options", lambda *_args: SimpleNamespace(video=True, container="mp4"))
    monkeypatch.setattr(video, "mux", stopped)
    params = {"project": project["id"], "tracks": whole(project), "output": "video"}
    started = asyncio.run(tracks.redub_tracks_export(ctx, params))
    asyncio.run(ctx.jobs[started["job"]](started["job"]))
    event, data = ctx.events[-1]
    assert (event, data["code"]) == ("redub.error", "cancelled")
    assert not list(outputs.glob("*"))

    monkeypatch.setattr(video, "mux", lambda _source, _wav, dest, *_args: dest.write_bytes(b"video"))
    done = ctx.finish(asyncio.run(tracks.redub_tracks_export(ctx, params)))
    assert Path(done["video_path"]) == Path(done["path"]).with_suffix(".mp4")
    assert Path(done["video_path"]).read_bytes() == b"video"
    assert not any((Path(ctx.data_dir) / "tmp").glob("job-*"))


@needs_ffmpeg
@pytest.mark.parametrize(
    ("edit", "words"),
    [
        ([], "no sound left"),
        ([{"muted": True, "clips": []}], "no sound left"),
        ([{"clips": [{"file": "../project.json", "length_s": 1}]}], "file of this project"),
        ([{"clips": [{"file": "music.flac", "length_s": -1}]}], "number of seconds"),
        ([{"clips": 5}], "must be a list"),
        (None, "must be a list"),
    ],
)
def test_a_wrong_edit_is_refused(split, edit, words):
    ctx, project, _ = split
    with pytest.raises(EngineError, match=words):
        preview(ctx, project, edit)


@pytest.mark.parametrize("pid", ["../../voices", "0123456789ab", None])
def test_a_project_that_is_not_there(tmp_path, pid):
    with pytest.raises(EngineError):
        asyncio.run(tracks.redub_tracks_preview(Ctx(tmp_path), {"project": pid, "tracks": []}))


def test_the_projects_used_last_are_kept(tmp_path):
    data = config.DataDir(tmp_path)
    for i in range(tracks.KEEP + 2):
        folder = data.tracks / f"{i:012x}"
        folder.mkdir(parents=True)
        info = folder / "project.json"
        info.write_text("{}", encoding="utf-8")
        os.utime(info, (1000 + i, 1000 + i))
    tracks._forget_old(data)
    assert sorted(int(p.name, 16) for p in data.tracks.iterdir()) == list(range(2, tracks.KEEP + 2))


def test_the_projects_still_needed_are_kept_beside_the_last_ones(tmp_path):
    data = config.DataDir(tmp_path)
    for i in range(tracks.KEEP + 3):
        folder = data.tracks / f"{i:012x}"
        folder.mkdir(parents=True)
        info = folder / "project.json"
        info.write_text("{}", encoding="utf-8")
        os.utime(info, (1000 + i, 1000 + i))
    tracks._forget_old(data, [f"{0:012x}", f"{2:012x}"])
    left = sorted(int(p.name, 16) for p in data.tracks.iterdir())
    assert left == [0, 2, *range(3, tracks.KEEP + 3)]


@pytest.mark.parametrize("keep", ["0123456789ab", [1]])
def test_the_projects_to_keep_are_a_list_of_ids(tmp_path, keep):
    source = tmp_path / "a.wav"
    source.write_bytes(b"RIFF")
    with pytest.raises(EngineError, match="keep"):
        asyncio.run(tracks.redub_tracks(Ctx(tmp_path), {"path": str(source), "keep": keep}))


def said(*spans, people=3, seconds=10):
    """Probabilities with ``(person, start, end)`` spoken."""
    probs = np.full((seconds * 100, people), 0.01)
    for who, a, b in spans:
        probs[int(a * 100) : int(b * 100), who] = 0.9
    return probs


def test_people_are_numbered_as_they_first_speak():
    count, owner, overlaps = speakers.plan(said((2, 1, 4), (0, 5, 9), (1, 9.2, 9.5)))
    assert (count, overlaps) == (2, [])
    # half a second of a third person is not a track, and each pause goes to the nearest voice
    assert owner[0] == owner[420] == 0 and owner[480] == owner[930] == owner[-1] == 1


def test_one_voice_or_none_is_one_track():
    for probs in (said(), said((1, 2, 5))):
        count, owner, overlaps = speakers.plan(probs)
        assert (count, overlaps) == (1, []) and not owner.any()


def test_a_long_overlap_is_separated_in_pieces_and_a_short_one_not_at_all():
    count, owner, overlaps = speakers.plan(
        said((0, 0, 50), (1, 5, 45), (1, 48, 49.9), (0, 52, 55), (1, 54.9, 60), seconds=60)
    )
    assert count == 2
    assert [o[:2] for o in overlaps] == [(500, 2500), (2500, 4500), (4800, 4990)]
    assert (owner[500:4500] == -1).all() and (owner[5490:5500] >= 0).all()


def test_the_speakers_add_up_to_the_speech_and_get_their_own_voice():
    rng = np.random.default_rng(1)
    n = 6 * SR
    t = np.arange(n) / SR
    first = np.where(t < 4, np.sin(2 * np.pi * 300 * t), 0) * 0.3
    second = np.where(t > 3, np.sin(2 * np.pi * 1900 * t), 0) * 0.2
    both = (np.stack([first + second, 0.5 * first + second]) + rng.normal(0, 1e-3, (2, n))).astype(np.float32)
    count, owner, overlaps = speakers.plan(said((0, 0, 4), (1, 3, 6), people=2, seconds=6))
    outs = [np.zeros_like(both) for _ in range(count)]

    def separate(piece):  # the voices come out in no order, at any loudness
        at = np.arange(len(piece)) / 16000 + 1.5
        return np.stack([np.sin(2 * np.pi * 1900 * at) * (at > 3), 0.1 * np.sin(2 * np.pi * 300 * at) * (at < 4)])

    speakers.split(both, count, owner, overlaps, outs, separate, lambda: None, lambda _pct: None)
    assert np.abs(sum(outs) - both).max() < 1e-4
    a, b = int(3.2 * SR), int(3.8 * SR)
    assert np.abs(outs[0][:, a:b] - np.stack([first, 0.5 * first])[:, a:b]).max() < 0.02
    assert np.abs(outs[1][:, a:b] - np.stack([second, second])[:, a:b]).max() < 0.02
