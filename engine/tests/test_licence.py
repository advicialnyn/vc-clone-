import json

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import audio_util as au
from mimvox_engine import config, licence, media, results

LABEL = "AI-generated with Mimvox, licence MVX-0427193"
TONE = np.full(24000, 0.1, np.float32)


@pytest.fixture(autouse=True)
def no_ffmpeg(monkeypatch):
    monkeypatch.setattr(media, "ffmpeg_path", lambda: None)
    monkeypatch.setattr(media, "ffprobe_path", lambda: None)


def comment(path):
    with sf.SoundFile(path) as f:
        return f.comment


def made(path, number):
    licence.load(number)
    au.write_wav(path, TONE, ai_generated=True)
    licence.load(None)
    return path


def test_the_tag_names_the_licence():
    licence.load(427193)
    assert au.ai_tag() == LABEL
    assert au.tag_licence(au.ai_tag()) == 427193
    assert au.tag_licence("AI-generated with Mimvox") is None
    licence.load(None)
    assert au.ai_tag() == "AI-generated with Mimvox"


def test_a_tag_with_a_licence_still_counts_as_ai_made(tmp_path):
    licence.load(427193)
    au.write_wav(tmp_path / "a.wav", np.zeros(24000, np.float32), ai_generated=True)
    licence.load(None)
    assert media.is_ai_generated(tmp_path / "a.wav")


def test_a_tag_that_only_starts_alike_is_not_ours(tmp_path):
    sf.write(tmp_path / "a.wav", TONE, 24000)
    with sf.SoundFile(tmp_path / "b.wav", "w", 24000, 1, "PCM_16", format="WAV") as f:
        f.comment = "AI-generated with MimvoxPro"
        f.write(TONE)
    assert not media.is_ai_generated(tmp_path / "b.wav")
    assert au.tag_licence("AI-generated with MimvoxPro, licence MVX-0000001") is None


def test_exporting_keeps_the_sources_licence(tmp_path):
    src = made(tmp_path / "a.wav", 427193)
    out = media.export(src, "flac", tmp_path / "a.flac")
    assert comment(out["path"]) == LABEL
    licence.load(11)
    assert comment(media.export(src, "flac", tmp_path / "b.flac")["path"]) == LABEL


def test_a_personal_file_stays_personal_in_commercial_mode(tmp_path):
    src = made(tmp_path / "a.wav", None)
    licence.load(427193)
    assert comment(media.export(src, "flac", tmp_path / "a.flac")["path"]) == au.AI_TAG


def test_the_sidecar_names_the_licence_of_a_file_without_a_tag(tmp_path):
    src = tmp_path / "a.wav"
    sf.write(src, TONE, 24000)
    licence.load(427193)
    results.record({"path": src, "format": "wav"}, {"kind": "speak", "ai_generated": True})
    licence.load(None)
    assert comment(media.export(src, "flac", tmp_path / "a.flac")["path"]) == LABEL


def test_every_sidecar_names_its_licence(tmp_path):
    def sidecar(name, fields):
        path = tmp_path / name
        results.record({"path": path, "format": "wav"}, fields)
        return json.loads(results.sidecar_path(path).read_text(encoding="utf-8"))

    assert sidecar("a.wav", {"kind": "speak", "ai_generated": True})["licence"] is None
    licence.load(427193)
    assert sidecar("b.wav", {"kind": "speak", "ai_generated": True})["licence"] == "MVX-0427193"
    assert sidecar("c.wav", {"kind": "redub", "ai_generated": False})["licence"] is None


def test_an_old_sidecar_reads_as_personal(tmp_path):
    src = tmp_path / "a.wav"
    sf.write(src, TONE, 24000)
    old = {"version": 1, "kind": "speak", "ai_generated": True}
    results.sidecar_path(src).write_text(json.dumps(old), encoding="utf-8")
    assert media.ai_comment(src) == au.AI_TAG


def test_a_join_names_a_licence_only_when_every_part_has_it(tmp_path):
    a, b = made(tmp_path / "a.wav", 427193), made(tmp_path / "b.wav", 427193)
    other, personal = made(tmp_path / "c.wav", 11), made(tmp_path / "d.wav", None)
    own = tmp_path / "own.wav"
    sf.write(own, TONE, 24000)
    assert media.joined_tag([a, b]) == LABEL
    assert media.joined_tag([a, other]) == au.AI_TAG
    assert media.joined_tag([a, personal]) == au.AI_TAG
    assert media.joined_tag([a, own]) == LABEL
    assert media.joined_tag([own]) is None


def test_a_saved_result_carries_the_current_licence(tmp_path):
    licence.load(427193)
    saved = media.save_result(config.DataDir(tmp_path / "data"), TONE, au.OUT_SR, "", "wav")
    assert comment(saved["path"]) == LABEL


def test_text_after_the_number_does_not_hide_it():
    assert au.tag_licence(LABEL + ", edited") == 427193
    assert au.tag_licence(LABEL + "1") is None


def test_an_edited_tag_is_not_passed_on(tmp_path):
    def edited(name, text):
        with sf.SoundFile(tmp_path / name, "w", 24000, 1, "PCM_16", format="WAV") as f:
            f.comment = text
            f.write(TONE)
        return tmp_path / name

    forged = edited("f.wav", LABEL + ", granted to someone else")
    plain = edited("p.wav", au.AI_TAG + ", MVX-0000011")
    real = made(tmp_path / "r.wav", 427193)
    assert media.ai_comment(forged) == LABEL
    assert media.joined_tag([forged, real]) == LABEL
    assert media.joined_tag([real, forged]) == LABEL
    assert media.joined_tag([forged, plain]) == au.AI_TAG
    assert media.joined_tag([plain, real]) == au.AI_TAG
    assert media.joined_tag([real, plain]) == au.AI_TAG


def test_a_books_m4b_names_the_licence_its_chapters_share(tmp_path, monkeypatch):
    from mimvox_engine import book

    metas = []

    def ffmpeg(cmd, *args):
        metas.append(cmd[cmd.index("-i", cmd.index("-i") + 1) + 1].read_text(encoding="utf-8"))
        return 1, b""

    monkeypatch.setattr(media, "ffmpeg_path", lambda: "ffmpeg")
    monkeypatch.setattr(media, "_ffmpeg_lists", lambda: (set(), set(), {"aac"}, "8"))
    monkeypatch.setattr(book, "_ffmpeg_with_progress", ffmpeg)
    data = config.DataDir(tmp_path / "data")
    gone = str(tmp_path / "gone.wav")  # the tag of a chapter file does not matter: the book's state does
    for numbers, tag in (
        ([427193, 427193], LABEL),
        ([427193, 11], au.AI_TAG),
        ([427193, 0], au.AI_TAG),
        ([427193, None], au.AI_TAG),
    ):
        chapters = [
            {"status": "done", "path": gone, "duration_s": 1, **({} if n is None else {"licence": n})} for n in numbers
        ]
        meta = {"title": "T", "folder": str(tmp_path), "chapters": [{"title": "A"}, {"title": "B"}]}
        book._make_m4b(data, "b", meta, {"chapters": chapters})
        assert f"comment={tag}\n" in metas[-1]
