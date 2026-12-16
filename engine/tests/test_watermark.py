import asyncio
import itertools
import json
import subprocess
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import accent, config, licence, loudmark, media, results, tts, videoexport, watermark
from mimvox_engine import audio_util as au
from mimvox_engine.backends import TtsBackend
from mimvox_engine.redub import render, video
from mimvox_engine.registry import EngineError
from scipy.signal import resample_poly
from test_loudmark import NUMBER, voice

MODELS = ["omnivoice", "voxcpm", "chatterbox", "zonos", "dots"]
MARK = watermark.mark  # the real one: a fixture replaces it


@pytest.fixture
def real_mark(marked, monkeypatch):
    monkeypatch.setattr(watermark, "mark", MARK)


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


def test_speak_marks_each_segment_and_tags_the_result(tmp_path, marked):
    events = speak(tmp_path, "omnivoice")
    done = next(d for e, d in events if e == "tts.done")
    assert [p.name for p in marked] == ["s0_tts.wav", "s1_tts.wav"]
    assert comment(done["path"]) == au.AI_TAG
    assert all(comment(d["path"]) == au.AI_TAG for e, d in events if e == "tts.chunk")
    side = json.loads(results.sidecar_path(done["path"]).read_text(encoding="utf-8"))
    assert side["ai_generated"] is True
    assert results.ai_generated(done["path"])


@pytest.mark.parametrize("name", MODELS)
def test_every_models_speech_is_marked(monkeypatch, tmp_path, marked, name):
    assert any(e == "tts.done" for e, _ in speak(tmp_path, name))
    assert [p.name for p in marked] == ["s0_tts.wav", "s1_tts.wav"]
    marked.clear()
    monkeypatch.setattr(render, "_load_trimmed", lambda path: (np.full(render.SR // 2, 0.1, np.float32), render.SR))
    monkeypatch.setattr(media, "time_stretch", lambda y, sr, rate: None)
    segs = [{"start": 0.5, "end": 1.0, "text": "First one."}, {"start": 1.2, "end": 2.0, "text": "Second."}]
    clips = []
    add = loudmark.add
    monkeypatch.setattr(loudmark, "add", lambda *a: clips.append(len(a[0])) or add(*a))
    track, _ = asyncio.run(
        render.respeak(
            segs, 3.0, "ref.wav", 0.8, "best", None, "", "", 0.0, tmp_path, lambda *a, **k: None, backend=Backend(name)
        )
    )
    assert len(clips) == 2
    assert np.abs(track).max() > 0.05
    assert not list(tmp_path.glob("*_wm.wav"))


@pytest.mark.parametrize(("rate", "channels", "subtype"), [(24000, 1, "PCM_16"), (44100, 2, "PCM_24")])
def test_a_marked_file_names_its_licence(tmp_path, real_mark, rate, channels, subtype):
    path = tmp_path / "speech.wav"
    x = voice(20, rate)
    sf.write(path, x if channels == 1 else np.stack([x, x * 0.5], 1), rate, subtype)
    before = sf.info(path)
    licence.load(NUMBER)
    asyncio.run(watermark.mark(path))
    assert asyncio.run(watermark.read(path)) == {"found": True, "number": NUMBER}
    after = sf.info(path)
    for field in ("samplerate", "frames", "channels", "subtype", "format"):
        assert getattr(after, field) == getattr(before, field)
    assert comment(path) == au.ai_tag(NUMBER)
    assert [p.name for p in tmp_path.iterdir()] == ["speech.wav"]


def test_without_a_licence_the_mark_says_mimvox(tmp_path, real_mark):
    path = tmp_path / "speech.wav"
    sf.write(path, voice(20), loudmark.SR)
    asyncio.run(watermark.mark(path))
    assert asyncio.run(watermark.read(path)) == {"found": True, "number": 0}


def test_a_clip_is_marked_in_memory(tmp_path):
    licence.load(NUMBER)
    x = voice(20, 24000)
    y = asyncio.run(watermark.mark_clip(x, 24000))
    assert y.shape == x.shape and not np.array_equal(x, y)
    assert loudmark.find(au.resample(y, 24000, loudmark.SR))[0] == NUMBER
    assert asyncio.run(watermark.mark_clip(x[:2000], 24000)).shape == (2000,)
    assert list(tmp_path.iterdir()) == []


def test_a_clip_that_cannot_be_marked_is_an_error(monkeypatch):
    monkeypatch.setattr(loudmark, "add", lambda *a: 1 / 0)
    with pytest.raises(EngineError, match="could not be marked"):
        asyncio.run(watermark.mark_clip(voice(1, 24000), 24000))


def test_a_clip_too_short_to_mark_is_only_tagged(tmp_path, real_mark):
    path = tmp_path / "click.wav"
    sf.write(path, voice(0.09, 24000), 24000)
    before = sf.read(path)[0]
    asyncio.run(watermark.mark(path))
    assert np.array_equal(sf.read(path)[0], before)
    assert comment(path) == au.AI_TAG


def test_speech_that_cannot_be_marked_is_an_error(tmp_path, real_mark, monkeypatch):
    def broken(*args):
        raise ValueError("no")

    monkeypatch.setattr(loudmark, "add", broken)
    path = tmp_path / "speech.wav"
    sf.write(path, voice(1), loudmark.SR)
    with pytest.raises(EngineError, match="could not be marked"):
        asyncio.run(watermark.mark(path))
    assert comment(path) == ""


@pytest.mark.parametrize("name", ["long.wav", "long.mka"])
def test_a_long_file_is_read_in_stretches(tmp_path, monkeypatch, name):
    if name.endswith("mka") and not (media.ffmpeg_path() and media.ffprobe_path()):
        pytest.skip("needs ffmpeg")
    path = tmp_path / "long.wav"
    rate = 8000
    sf.write(path, np.repeat(np.float32([0.1, 0.2, 0.3]), 600 * rate), rate)
    if name.endswith("mka"):
        subprocess.run([media.ffmpeg_path(), "-v", "error", "-i", path, "-c:a", "flac", tmp_path / name], check=True)
    heard = []

    def find(x):
        heard.append((len(x), round(float(np.median(x)), 1)))
        return (NUMBER, 9.0) if heard[-1][1] == 0.3 else (None, 0.0)

    monkeypatch.setattr(loudmark, "find", find)
    assert asyncio.run(watermark.read(tmp_path / name)) == {"found": True, "number": NUMBER}
    assert heard == [(600 * loudmark.SR, level) for level in (0.1, 0.2, 0.3)]


@pytest.mark.parametrize("converted", [False, True])
def test_a_dub_is_marked_after_its_last_change(tmp_path, monkeypatch, real_mark, converted):
    class Long(Backend):
        async def synthesize(self, text, lang, ref, params):
            sf.write(params.out_path, voice(22, 24000), 24000)
            return params.out_path

    class Rvc:
        async def convert(self, src, dst, *args, **kwargs):
            sf.write(dst, *sf.read(src))

    monkeypatch.setattr(render, "_trim_clip", lambda y, sr: y)
    monkeypatch.setattr(
        media, "time_stretch", lambda y, sr, rate: (resample_poly(y, 100, round(100 * rate)).astype(np.float32), "fake")
    )
    licence.load(NUMBER)
    segs = [{"start": 0.0, "end": 20.0, "text": "One long line."}]
    args = (Rvc() if converted else None, "", "", 0.0, tmp_path, lambda *a, **k: None)
    track, stats = asyncio.run(render.respeak(segs, 20.0, "ref.wav", 0.8, "best", *args, backend=Long("omnivoice")))
    assert stats["stretched"] == 1
    number, lead = loudmark.read(au.resample(track, render.SR, loudmark.SR))
    assert number == NUMBER and lead >= loudmark.LEAD_MIN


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
