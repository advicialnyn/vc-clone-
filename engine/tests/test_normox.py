import asyncio
import os
import re
from pathlib import Path
from types import SimpleNamespace

import pytest
from mimvox_engine import narration, normox
from mimvox_engine.registry import EngineError

MODELS = os.environ.get("MIMVOX_NORMOX_MODELS")


@pytest.fixture(autouse=True)
def no_models(monkeypatch):
    monkeypatch.setattr(normox, "_models", [None])
    monkeypatch.setattr(normox, "_readers", {})


@pytest.fixture
def models(monkeypatch):
    if not MODELS or not Path(MODELS).is_dir():
        pytest.skip("MIMVOX_NORMOX_MODELS names no folder with normox-<code>.safetensors")
    monkeypatch.setattr(normox, "_models", [Path(MODELS)])


def changes(line, said):
    return [(line[c.start : c.end], c.said) for c in normox._changes(line, said)]


def test_a_language_is_offered_only_with_its_model(tmp_path):
    engine = tmp_path / "engine" / ".venv" / "bin" / "python"
    normox.configure({"python": {"engine": str(engine)}})
    assert normox.languages() == ["hi", "id", "ja", "ko", "zh"]
    folder = tmp_path / "models" / "normox"
    folder.mkdir(parents=True)
    (folder / "normox-uk.safetensors").touch()
    assert "uk" in normox.languages() and "en" not in normox.languages()


def test_changes_are_whole_words():
    assert changes("He ran 5 km.", "He ran five kilometers.") == [("5 km", "five kilometers")]
    assert changes("5 cats, 6 dogs", "Five cats, six dogs") == [("5", "Five"), ("6", "six")]
    assert changes("in 1509-1547 he", "in fifteen oh-nine to fifteen forty-seven he") == [
        ("1509-1547", "fifteen oh-nine to fifteen forty-seven")
    ]


def test_an_insertion_takes_its_neighbour_along():
    assert changes("a b", "a x b") == [("a", "a x")]
    assert changes("b", "x b") == [("b", "x b")]
    assert changes("a x b", "a b") == [("a x", "a")]


def test_a_space_that_comes_or_goes_belongs_to_the_change():
    assert changes("60 km/jam.", "enam puluh kilometer per jam.") == [("60 km/jam", "enam puluh kilometer per jam")]
    assert changes("di 1 ora.", "di un'ora.") == [("1 ora", "un'ora")]


def test_style_marks_and_phonemes_never_change():
    assert changes("[B EY1 S] 5", "[B EY one S] five") == []
    text = "[laugh] 2000人 [whisper]\n\n5km\r\n"
    found = normox.pieces(text, "zh")
    assert "".join(p.text for p in found) == "[laugh] 两千人 [whisper]\n\n五公里\r\n"
    assert "".join(p.text if p.was is None else p.was for p in found) == text


def test_a_language_without_normox_or_a_failure_keeps_the_text(monkeypatch):
    assert normox.read("5 км", "bg") == "5 км"
    assert normox.read("5 км", "uk") == "5 км"
    monkeypatch.setattr(normox, "pieces", lambda *_: 1 / 0)
    assert normox.read("5km", "zh") == "5km"


def test_it_is_used_only_when_asked_for():
    assert asyncio.run(normox.say("5km", "zh", on=False)) == "5km"
    assert normox.asked({}) is False
    with pytest.raises(EngineError):
        normox.asked({"normox": "yes"})


def test_the_method_gives_the_changed_parts():
    answer = asyncio.run(normox.text_normox(None, {"text": "跑了5km。", "language": "zh"}))
    assert answer == {"pieces": [{"text": "跑了"}, {"text": "五公里", "was": "5km"}, {"text": "。"}]}
    with pytest.raises(EngineError):
        asyncio.run(normox.text_normox(None, {"text": "5 км", "language": "bg"}))


def test_the_changes_give_what_normox_says(models):
    for lang in normox.languages():
        lines = (normox.LANGUAGES / lang / "test.txt").read_text(encoding="utf-8").splitlines()
        for line in lines:
            if line and not line.startswith("#"):
                text = re.sub(r"\{([^|}]*)\|[^}]*\}", r"\1", line)
                assert normox.read(text, lang) == normox._reader(lang).read(text)


def test_it_reads_before_the_text_is_cut():
    """segment_text ends a segment at the full stop of "ca.", and the words after it are what Normox needs."""
    seen = []

    def read(text):
        seen.append(text)
        return text.replace("ca. 45 Min.", "circa fünfundvierzig Minuten")

    segs = narration.voiced_segments(None, "Den Kuchen ca. 45 Min. backen.", len, read=read)
    assert seen == ["Den Kuchen ca. 45 Min. backen."]
    assert " ".join(s[0] for s in segs) == "Den Kuchen circa fünfundvierzig Minuten backen."


def test_a_unit_in_brackets_is_no_style_mark():
    assert changes("4.5[m] high", "four point five meters high") == [("4.5[m]", "four point five meters")]
    assert changes("[laugh] 5", "[laugh] five") == [("5", "five")]


def spoken(*parts):
    return [SimpleNamespace(said=said, options=options) for said, *options in parts]


def test_an_unsure_change_comes_with_its_other_readings():
    change = normox._Change(3, 7, "п'ять кілометрів", 3)
    parts = spoken(
        ("По ",), ("п'ять кілометрів", ("п'ять кілометрів", 0.6), ("п'яти кілометрах", 0.39), ("п'ятьох", 0.01))
    )
    assert normox._doubt(change, parts) == (False, ("п'яти кілометрах",))
    parts[1].options = [("п'ять кілометрів", 0.95), ("п'яти кілометрах", 0.05)]
    assert normox._doubt(change, parts) == (True, ())
    # Doubt about another place of the line is not this change's.
    late = spoken(("По п'ять кілометрів і ",), ("три", ("три", 0.5), ("трьох", 0.5)))
    assert normox._doubt(change, late) == (True, ())


def test_another_reading_keeps_the_capital_and_what_stands_beside_it():
    change = normox._Change(0, 8, "Drugiego maja", 0)
    parts = spoken(("Drugiego", ("drugiego", 0.7), ("drugi", 0.3)), (" maja",))
    assert normox._doubt(change, parts) == (False, ("Drugi maja",))


def test_the_method_tells_what_it_is_not_sure_of(monkeypatch):
    found = [normox.Piece("По "), normox.Piece("сьому", "7", False, ("сьоме",)), normox.Piece("п'ять", "5")]
    monkeypatch.setattr(normox, "pieces", lambda *_: found)
    answer = asyncio.run(normox.text_normox(None, {"text": "По 7 5", "language": "zh"}))
    assert answer["pieces"][1:] == [
        {"text": "сьому", "was": "7", "sure": False, "others": ["сьоме"]},
        {"text": "п'ять", "was": "5"},
    ]


@pytest.mark.parametrize("sign", "’ʼ‘`´")
def test_another_apostrophe_is_no_change(sign):
    assert changes(f"Don{sign}t go, it{sign}s John{sign}s.", "Don't go, it's John's.") == []
    assert changes(f"It{sign}s 5.", "It's five.") == [("5", "five")]
    # The rules of a language without a model leave the sign as it is.
    assert changes(f"John{sign}s 5.", f"John{sign}s five.") == [("5", "five")]
