import asyncio
import json
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import media, results, speech
from mimvox_engine.redub import tracks
from mimvox_engine.registry import EngineError

SR = 48000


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


class FakeWorker:
    """Writes a third of the mix into each track as .npy files of the mix's shape, as the real worker does."""

    def __init__(self):
        self.seconds = None

    async def separate_tracks(self, audio_npy, outs, seconds, progress):
        self.seconds = seconds
        mix = np.load(audio_npy)
        for out in outs.values():
            np.save(out, mix / 3)
        progress("split", 100)
        return {"device": "cpu"}


@pytest.fixture
def stereo(tmp_path):
    path = tmp_path / "scene.wav"
    t = np.arange(int(1.5 * SR)) / SR
    left, right = 0.3 * np.sin(2 * np.pi * 220 * t), 0.2 * np.sin(2 * np.pi * 330 * t)
    sf.write(path, np.stack([left, right], axis=1).astype(np.float32), SR)
    return path


def model(ctx):
    path = speech.tracks_path(ctx.data_dir)
    path.parent.mkdir(parents=True)
    path.write_bytes(b"weights")


def test_without_the_model_it_says_what_to_install(tmp_path, stereo):
    with pytest.raises(EngineError) as err:
        asyncio.run(tracks.redub_tracks(Ctx(tmp_path), {"path": str(stereo)}))
    assert (err.value.code, err.value.reason) == ("not_ready", "tracks_missing")
    assert "Settings > Modules" in err.value.message


@pytest.mark.skipif(media.ffmpeg_path() is None or media.ffprobe_path() is None, reason="needs ffmpeg and ffprobe")
def test_a_split_saves_three_results_with_the_source_channels(tmp_path, stereo, monkeypatch):
    ctx = Ctx(tmp_path)
    model(ctx)
    worker = FakeWorker()
    monkeypatch.setattr(speech, "get", lambda runtime, root: worker)
    job = asyncio.run(tracks.redub_tracks(ctx, {"path": str(stereo), "output_format": "flac"}))["job"]
    asyncio.run(ctx.jobs[job](job))
    event, done = ctx.events[-1]
    assert event == "redub.done", done
    assert [t["track"] for t in done["tracks"]] == ["speech", "music", "effects"]
    assert done["path"] == done["tracks"][0]["path"] and done["mode"] == "tracks"
    assert worker.seconds == pytest.approx(1.5, abs=0.01)
    for t in done["tracks"]:
        y, sr = sf.read(t["path"])
        assert (sr, y.shape[1]) == (SR, 2) and Path(t["path"]).suffix == ".flac"
        assert Path(t["path"]).name.startswith(f"{t['track']}_")
        side = json.loads(results.sidecar_path(t["path"]).read_text(encoding="utf-8"))
        assert (side["mode"], side["track"], side["source_name"]) == ("tracks", t["track"], "scene.wav")
        assert side["ai_generated"] is False
    assert not any((tmp_path / "data" / "tmp").glob("job-*"))
