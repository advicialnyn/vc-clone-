import asyncio
import os
import re
from pathlib import Path
from types import SimpleNamespace

import pytest
from mimvox_engine import cast, config, narration, normox, tts, voices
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


def test_every_language_is_offered_before_its_model_is_there():
    assert normox.languages() == sorted(folder.name for folder in normox.LANGUAGES.iterdir())
    assert len(normox.languages()) == 16


def test_changes_are_whole_words():
    assert changes("He ran 5 km.", "He ran five kilometers.") == [("5 km", "five kilometers")]
    assert changes("5 cats, 6 dogs", "Five cats, six dogs") == [("5", "Five"), ("6", "six")]
    assert changes("in 1509-1547 he", "in fifteen oh-nine to fifteen forty-seven he") == [
        ("1509-1547", "fifteen oh-nine to fifteen forty-seven")
    ]


def test_the_dot_of_an_abbreviation_is_not_the_full_stop():
    assert changes("On Jan. 5 he had 7 lb.", "On January fifth he had seven pounds.") == [
        ("Jan. 5", "January fifth"),
        ("7 lb", "seven pounds"),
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


@pytest.mark.parametrize(
    ("spoken", "said"), [(None, "I ran 5 km."), ("I ran five kilometers.", "I ran five kilometers.")]
)
def test_the_words_of_highlighted_places_are_spoken_and_the_text_is_kept(monkeypatch, tmp_path, spoken, said):
    async def nothing(*_):
        return None

    data = config.DataDir(tmp_path)
    data.reference("v").parent.mkdir(parents=True)
    data.reference("v").touch()
    monkeypatch.setattr(tts, "check_backend_ready", lambda _: None)
    monkeypatch.setattr(voices, "read_meta", lambda *_: {"name": "Anna"})
    monkeypatch.setattr(voices, "check_commercial", nothing)
    monkeypatch.setattr(tts.reflang, "fields", lambda *_: {})
    monkeypatch.setattr(tts, "_generate", lambda *args: args)
    monkeypatch.setattr(tts, "start_exclusive", lambda _ctx, body, _busy: body("job"))
    ctx = SimpleNamespace(data_dir=tmp_path, runtime=None, device={}, emit=lambda *_, **__: None)
    params = {"text": "I ran 5 km.", "voice_id": "v", "language": "en", "spoken": spoken}
    passed = asyncio.run(tts.tts_generate(ctx, params))["job"]
    segments = next(a for a in passed if isinstance(a, list))
    about = next(a for a in passed if isinstance(a, dict) and "kind" in a)
    assert ("".join(s.text for s in segments), about["text"]) == (said, "I ran 5 km.")
    with pytest.raises(EngineError):
        asyncio.run(tts.tts_generate(ctx, {**params, "spoken": 5}))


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

    def read(text, within=None):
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


def reading(before, was, after, said):
    return {"before": before, "was": was, "after": after, "said": said}


def test_an_unsure_place_is_known_by_what_stands_around_it(monkeypatch):
    long = "а" * 60
    parts = [normox.Piece(long + " "), normox.Piece("сьому", "7", False, ("сьоме",)), normox.Piece(" " + long)]
    monkeypatch.setattr(normox, "pieces", lambda line, _: parts if "7" in line else [normox.Piece(line)])
    found = normox.unsure(f"Перший.\n\n{long} 7 {long}", "uk")
    assert found == [{**reading("а" * 39 + " ", "7", " " + "а" * 39, "сьому"), "others": ["сьоме"]}]


def test_a_pick_goes_to_its_place_only():
    def spoken(text, *picks):
        spans = normox._picked(text, list(picks))
        return [(text[a:b], a, said) for (a, b), said in sorted(spans.items())]

    picks = [reading("З ", "3", " по 7.", "третього"), reading("З 3 по ", "7", ".", "сьоме")]
    assert spoken("З 3 по 7.\n\nІ ще. З 3 по 7.", *picks) == [("3", 2, "третього"), ("7", 7, "сьоме")]
    assert spoken("Було 13 по 7.", reading("", "3", " по 7.", "три")) == []
    assert spoken("5\n\n15", reading("", "5", "", "п'ять")) == [("5", 0, "п'ять")]
    far = "б" * normox._AROUND
    assert spoken(f"а{far}5{far}а", reading(far, "5", far, "п'ять")) == [("5", 41, "п'ять")]
    assert normox.picks_for(["З 3 по 7."], [*picks, reading("", "9", "", "дев'ять")]) == picks


def test_a_pick_takes_the_place_of_what_normox_says(monkeypatch):
    def pieces(text, _):  # says every 3 as "три", and "7 км" as one place
        parts = re.split(r"(3|7 км)", text)
        said = {"3": "три", "7 км": "сім кілометрів"}
        return [normox.Piece(said[p], p) if p in said else normox.Piece(p) for p in parts if p]

    monkeypatch.setattr(normox, "pieces", pieces)
    monkeypatch.setattr(normox, "languages", lambda: ["uk"])
    line = "З 3 до 3, потім 7 км."
    second = [reading("З 3 до ", "3", ", потім 7 км.", "третьої")]
    assert normox.read(line, "uk", second) == "З три до третьої, потім сім кілометрів."
    parts = ["З 3", "до 3 потім 7 км."]
    first, rest = (
        normox.read(part, "uk", second, line, where) for part, where in zip(parts, cast.origins(line, parts))
    )
    assert (first, rest) == ("З три", "до третьої потім сім кілометрів.")
    assert normox.read(line, "uk", [reading("З 3 до 3, потім ", "7", " км.", "сьомий")]).endswith("потім сьомий км.")


def test_readings_are_checked():
    assert normox.readings({}) is None and normox.readings({"readings": []}) == []
    good = reading("", "5", "", "п'ять")
    assert normox.readings({"readings": [{**good, "more": 1}]}) == [good]
    for bad in ("x", [1], [{"was": "5"}], [{**good, "said": " "}], [{**good, "was": ""}]):
        with pytest.raises(EngineError):
            normox.readings({"readings": bad})


def test_picking_what_normox_says_changes_nothing_and_another_reading_only_its_place(models):
    met = 0
    for lang in normox.languages():
        lines = (normox.LANGUAGES / lang / "test.txt").read_text(encoding="utf-8").splitlines()
        lines = [re.sub(r"\{([^|}]*)\|[^}]*\}", r"\1", line) for line in lines if line and not line.startswith("#")]
        for line in map(narration.clean_text, lines):
            whole = normox.read(line, lang)
            for place in normox.unsure(line, lang):
                assert normox.read(line, lang, [place]) == whole
                assert (
                    normox.read(line, lang, [{**place, "said": "<<here>>"}]).replace("<<here>>", place["said"]) == whole
                )
                met += 1
    assert met > 20
