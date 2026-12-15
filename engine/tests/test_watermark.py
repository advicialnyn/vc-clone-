import asyncio
import itertools
import json
import subprocess
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import accent, config, media, results, tts, videoexport, watermark
from mimvox_engine import audio_util as au
from mimvox_engine.backends import TtsBackend
from mimvox_engine.redub import render, video


def comment(path):
    with sf.SoundFile(path) as f:
        return f.comment


class Backend(TtsBackend):
    def __init__(self, name):
        self.name = name

    def count_tokens(self, s):
        return len(s)

    async def synthesize(self, text, lang, ref, params):
        t = np.arange(int(0.5 * 24000)) / 24000
        sf.write(params.out_path, (0.3 * np.sin(2 * np.pi * 200 * t)).astype(np.float32), 24000)
        return params.out_path


class Ctx:
    def __init__(self):
        self.events = []

    def emit(self, event, data, job=None):
        self.events.append((event, data))


def speak(tmp_path, name):
    data = config.DataDir(tmp_path / "data")
    segs = [tts.Segment("One.", 100), tts.Segment("Two.", 0)]
    ctx = Ctx()
    args = (ctx, "job", data, Backend(name), "en", tmp_path / "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0)
    asyncio.run(tts._generate(*args, "wav", accent.Choice("own")))
    return ctx.events


def test_only_chatterbox_speech_no_converter_touched_goes_unmarked():
    assert not watermark.needed("chatterbox", converted=False)
    assert watermark.needed("chatterbox", converted=True)
    assert watermark.needed("zonos", converted=False) and watermark.needed("dots", converted=False)
    assert watermark.needed("omnivoice", converted=False)
    assert watermark.needed("voxcpm", converted=False)


def test_speak_marks_each_segment_and_tags_the_result(tmp_path, marked):
    events = speak(tmp_path, "omnivoice")
    done = next(d for e, d in events if e == "tts.done")
    assert [p.name for p in marked] == ["s0_tts.wav", "s1_tts.wav"]
    assert comment(done["path"]) == au.AI_TAG
    assert all(comment(d["path"]) == au.AI_TAG for e, d in events if e == "tts.chunk")
    side = json.loads(results.sidecar_path(done["path"]).read_text(encoding="utf-8"))
    assert side["ai_generated"] is True
    assert results.ai_generated(done["path"])


def test_chatterbox_speech_keeps_its_own_mark(tmp_path, marked):
    events = speak(tmp_path, "chatterbox")
    assert any(e == "tts.done" for e, _ in events)
    assert marked == []


@pytest.mark.parametrize(("name", "marks"), [("omnivoice", 2), ("chatterbox", 0)])
def test_respeak_marks_each_clip_unless_chatterbox_marked_it(monkeypatch, tmp_path, marked, name, marks):
    monkeypatch.setattr(render, "_load_trimmed", lambda path: (np.full(render.SR // 2, 0.1, np.float32), render.SR))
    monkeypatch.setattr(media, "time_stretch", lambda y, sr, rate: None)
    segs = [{"start": 0.5, "end": 1.0, "text": "First one."}, {"start": 1.2, "end": 2.0, "text": "Second."}]
    track, _ = asyncio.run(
        render.respeak(
            segs, 3.0, "ref.wav", 0.8, "best", None, "", "", 0.0, tmp_path, lambda *a, **k: None, backend=Backend(name)
        )
    )
    assert len(marked) == marks
    assert np.abs(track).max() > 0.05
    assert not list(tmp_path.glob("*_wm.wav"))


def test_converted_speech_is_marked_but_quiet_chunks_stay_as_they_were(tmp_path, marked):
    class Rvc:
        async def convert(self, src, dst, *args, **kwargs):
            sf.write(dst, sf.read(src)[0], render.SR)

    clip = render.trained_converter(Rvc(), "", "", 0.0)
    source = np.zeros(render.SR, np.float32)
    source[: render.SR // 2] = 0.2
    asyncio.run(render.convert(source, tmp_path, clip, lambda *a, **k: None))
    assert [p.name for p in marked] == ["c0_out.wav"]
    asyncio.run(render.convert(np.zeros(render.SR, np.float32), tmp_path, clip, lambda *a, **k: None))
    assert len(marked) == 1


class FakeFfmpeg:
    def __init__(self):
        self.cmds = []

    def __call__(self, cmd, timeout=3600.0, data=None):
        self.cmds.append(cmd)
        Path(cmd[-1]).write_bytes(b"x")
        return subprocess.CompletedProcess(cmd, 0, b"", b"")


@pytest.fixture
def ffmpeg(monkeypatch):
    fake = FakeFfmpeg()
    monkeypatch.setattr(media, "_run", fake)
    monkeypatch.setattr(media, "ffmpeg_path", lambda: Path("ffmpeg"))
    monkeypatch.setattr(media, "ffprobe_path", lambda: None)
    monkeypatch.setattr(media, "_ffmpeg_lists", lambda: (set(), set(), {"libmp3lame"}, "8"))
    return fake


def tag_in(cmd):
    return any(a == "-metadata" and b == f"comment={au.AI_TAG}" for a, b in itertools.pairwise(cmd))


def test_an_export_carries_the_tag_only_when_its_source_is_generated_speech(tmp_path, ffmpeg):
    tone = np.full(4410, 0.1, np.float32)
    made, recorded, own = tmp_path / "made.wav", tmp_path / "recorded.wav", tmp_path / "own.wav"
    au.write_wav(made, tone, ai_generated=True)
    au.write_wav(recorded, tone)
    au.write_wav(own, tone)
    results.record({"path": recorded, "format": "wav"}, {"kind": "speak", "ai_generated": True})
    for src in (made, recorded, own):
        media.export(src, "mp3")
    assert [tag_in(c) for c in ffmpeg.cmds] == [True, True, False]
    assert all(c[c.index("-map_metadata") + 1] == "-1" for c in ffmpeg.cmds)
    media.export(own, "mp3", tmp_path / "forced.mp3", ai_generated=True)
    assert tag_in(ffmpeg.cmds[-1])


def test_a_saved_result_is_tagged_unless_it_is_the_users_own_sound(tmp_path, ffmpeg):
    data = config.DataDir(tmp_path / "data")
    tone = np.full(4410, 0.1, np.float32)
    wav = media.save_result(data, tone, au.OUT_SR, "", "wav")
    assert comment(wav["path"]) == au.AI_TAG
    mp3 = media.save_result(data, tone, au.OUT_SR, "", "mp3")
    assert comment(mp3["path_play"]) == au.AI_TAG and tag_in(ffmpeg.cmds[-1])
    own = media.save_result(data, tone, au.OUT_SR, "redub_", "mp3", ai_generated=False)
    assert comment(own["path_play"]) == "" and not tag_in(ffmpeg.cmds[-1])


def test_without_ffmpeg_an_export_of_generated_speech_keeps_the_tag(tmp_path, monkeypatch):
    monkeypatch.setattr(media, "ffmpeg_path", lambda: None)
    monkeypatch.setattr(media, "ffprobe_path", lambda: None)
    src = tmp_path / "made.wav"
    au.write_wav(src, np.full(4410, 0.1, np.float32), ai_generated=True)
    out = media.export(src, "flac")
    assert comment(out["path"]) == au.AI_TAG


def test_video_commands_carry_the_tag_only_for_generated_speech(tmp_path):
    for flag in (True, False):
        remux = videoexport.remux_command("ffmpeg", tmp_path / "v.mp4", tmp_path / "o.mkv", "mkv", flag)
        assert tag_in(remux) is flag
        show = videoexport.slideshow_command(
            "ffmpeg",
            tmp_path / "l",
            tmp_path / "a.wav",
            tmp_path / "o.mp4",
            "mp4",
            videoexport._X264,
            None,
            1.0,
            None,
            flag,
        )
        assert tag_in(show) is flag
    attempt = video._Attempt(None, True, None)
    mux = video.mux_command("ffmpeg", "v.mp4", "a.wav", tmp_path / "o.mp4", "mp4", ("aac", []), 0.0, None, attempt)
    assert tag_in(mux)
