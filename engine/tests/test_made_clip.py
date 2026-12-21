import asyncio
import json
import types
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import config, design, tts, voices
from mimvox_engine.backends import clone, native
from mimvox_engine.backends.omnivoice import OMNIVOICE
from mimvox_engine.registry import EngineError
from test_jobs import Engine
from test_speech_models import install, probe


@pytest.fixture(autouse=True)
def fresh(monkeypatch):
    monkeypatch.setattr(tts, "_ACTIVE", [None])
    monkeypatch.setattr(tts, "_HOLDER", [None])
    monkeypatch.setattr(OMNIVOICE, "status", lambda: "missing")
    for b in clone._ALL:
        b._status, b._runtime = "missing", {}
    yield
    for b in clone._ALL:
        b._status, b._runtime = "missing", {}


@pytest.fixture
def root(tmp_path):
    config.DataDir(tmp_path / "data").ensure()
    return tmp_path / "data"


def _tone(path, seconds):
    t = np.linspace(0, seconds, int(24000 * seconds), endpoint=False)
    sf.write(path, (0.2 * np.sin(2 * np.pi * 180 * t)).astype(np.float32), 24000)


def designed_voice(root, made_by="qwen"):
    clip = root.parent / "sample.wav"
    _tone(clip, 5.0)
    ctx = types.SimpleNamespace(data_dir=str(root))
    vid = voices.import_voice(ctx, {"name": "Deep", "reference_path": str(clip), "language": "en"})["voice"]["id"]
    voices.update_meta(config.DataDir(root), vid, lambda meta: meta.update(designed_by=made_by))
    return vid


@pytest.fixture
def heard(monkeypatch):
    """What each model was asked: the designer's prompt, then dots.tts's reading."""
    said = []

    async def design_(text, lang, description, out_path):
        said.append(("design", text, lang, description))
        _tone(out_path, 4.0)
        return str(out_path)

    async def synthesize(text, lang, reference, params):
        said.append(("dots", text, lang, Path(reference).name, params.reference_text, Path(params.timbre).name))
        _tone(params.out_path, 6.0)
        return str(params.out_path)

    for maker in (clone.QWEN, clone.VOXCPM, OMNIVOICE):
        monkeypatch.setattr(maker, "design", design_)
    monkeypatch.setattr(clone.DOTS, "synthesize", synthesize)
    return said


def make(root, vid, language):
    async def go():
        srv = Engine(root)
        await design.voices_make_reference(srv, {"id": vid, "language": language})
        return await srv.end()

    return asyncio.run(go())


def test_the_clip_takes_the_pronunciation_of_a_native_designer(root, monkeypatch, heard):
    probe(install(root.parent, "qwen", "dots"))
    monkeypatch.setattr(OMNIVOICE, "status", lambda: "ready")
    monkeypatch.setattr(design.accent, "clip_f0", lambda path: 120.0)
    vid = designed_voice(root)
    ended = make(root, vid, "ru")
    said, read = design.SENTENCES["ru"]
    assert heard == [
        ("design", said, "ru", "male"),
        ("dots", read, "ru", "native.wav", said, "reference.wav"),
    ], "Qwen3-TTS before OmniVoice, whose speech is for non-commercial use only"
    assert [e for e, _ in ended] == ["voices.make_reference.done"]
    assert ended[0][1]["references"] == ["ru"] and ended[0][1]["language"] == "ru"
    vdir = config.DataDir(root).voice(vid)
    assert (vdir / "reference_ru.wav").is_file()
    assert json.loads((vdir / "voice.json").read_text())["clips_designed_by"] == {"ru": "qwen"}
    assert not any((root / "tmp").iterdir()) and not tts.is_busy()


def test_a_bundled_recording_gives_the_pronunciation_where_there_is_one(root, monkeypatch, heard):
    probe(install(root.parent, "voxcpm", "dots"))
    monkeypatch.setattr(design.accent, "clip_f0", lambda path: 230.0)
    vid = designed_voice(root, "voxcpm")
    assert [e for e, _ in make(root, vid, "uk")] == ["voices.make_reference.done"]
    man, woman = native.clips()["uk"]
    assert heard == [("dots", man.text, "uk", woman.path.name, woman.text, "reference.wav")]


def test_every_language_of_dots_tts_gets_a_clip():
    assert set(design.clip_languages()) == clone.DOTS.languages
    for lang, (said, read) in design.SENTENCES.items():
        assert lang not in native.clips() and said != read, lang


@pytest.mark.parametrize(
    ("installed", "language", "code"),
    [
        (("qwen", "dots"), "he", "bad_request"),
        (("qwen", "dots"), "", "bad_request"),
        (("qwen",), "ru", "not_ready"),
        (("dots",), "ru", "not_ready"),
    ],
    ids=["dots.tts does not speak it", "no language", "no dots.tts", "no designer that speaks it"],
)
def test_refusals(root, heard, installed, language, code):
    probe(install(root.parent, *installed))
    vid = designed_voice(root)
    with pytest.raises(EngineError) as e:
        make(root, vid, language)
    assert e.value.code == code and heard == []


def test_it_waits_for_no_other_generation(root, monkeypatch, heard):
    probe(install(root.parent, "qwen", "dots"))
    monkeypatch.setattr(tts, "_ACTIVE", ["job-1"])
    with pytest.raises(EngineError) as e:
        make(root, designed_voice(root), "ru")
    assert e.value.code == "busy" and heard == []


def test_a_failed_take_changes_nothing(root, monkeypatch, heard):
    probe(install(root.parent, "qwen", "dots"))

    async def nothing_said(text, lang, reference, params):
        raise RuntimeError("worker died")

    monkeypatch.setattr(clone.DOTS, "synthesize", nothing_said)
    vid = designed_voice(root)
    ((event, data),) = make(root, vid, "ru")
    assert event == "voices.make_reference.error" and data["code"] == "internal"
    assert "Russian" in data["message"] and "worker" not in data["message"]
    assert not (config.DataDir(root).voice(vid) / "reference_ru.wav").exists()
    assert not any((root / "tmp").iterdir()) and not tts.is_busy()


@pytest.mark.parametrize(("made_by", "designed"), [("qwen", True), ("unknown", True), ("none", False), (None, False)])
def test_the_list_says_which_voices_a_model_made(root, made_by, designed):
    vid = designed_voice(root, made_by)
    assert voices.describe(config.DataDir(root), vid)["designed"] is designed
