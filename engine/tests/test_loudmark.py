import hashlib

import numpy as np
import pytest
from mimvox_engine import loudmark
from scipy.signal import butter, resample_poly, sosfilt

NUMBER = 427193


def voice(seconds, rate=loudmark.SR, seed=0):
    """Syllables of buzz and hiss with pauses: the mark needs sound that changes as speech does."""
    rng = np.random.default_rng(seed)
    n = int(seconds * rate)
    t = np.arange(n) / rate
    pitch = np.cumsum(120 + 25 * np.sin(2 * np.pi * 0.4 * t)) / rate
    sound = (pitch % 1 - 0.5) + 0.3 * rng.normal(0, 1, n)
    syllables = np.repeat(rng.uniform(0, 1, n // (rate // 5) + 1) ** 2, rate // 5)[:n]
    sound = sosfilt(butter(1, 3000, fs=rate, output="sos"), sound) * np.convolve(syllables, np.ones(400) / 400, "same")
    return (0.3 * sound / np.abs(sound).max()).astype(np.float32)


def beat(seconds, seed=6):
    """A loop of 125 beats a minute, which repeats just as the mark's blocks do."""
    rng = np.random.default_rng(seed)
    bar = int(1.92 * loudmark.SR)
    x = np.zeros(bar)
    for at in range(0, bar, bar // 16):
        t = np.arange(bar - at) / loudmark.SR
        x[at:] += rng.uniform(0, 1) * rng.normal(0, 1, len(t)) * np.exp(-t * 40)
        x[at:] += rng.uniform(0, 1) * np.sign(np.sin(2 * np.pi * rng.integers(80, 900) * t)) * np.exp(-t * 8)
    n = int(seconds * loudmark.SR)
    x = np.tile(x / np.abs(x).max(), n // bar + 1)[:n]
    return (0.3 * x + 1e-4 * rng.normal(0, 1, n)).astype(np.float32)


def find(x, tick=lambda stage, done: None):
    asked = []

    def sound(start, seconds):
        asked.append(seconds)
        return x[int(start * loudmark.SR) :][: int(seconds * loudmark.SR)]

    marks = loudmark.find(sound, len(x) / loudmark.SR, tick)
    assert max(asked) < 150
    return marks


@pytest.fixture
def one_speed(monkeypatch):
    monkeypatch.setattr(loudmark, "_TEMPOS", [])


@pytest.fixture(scope="module")
def marked():
    return loudmark.add(voice(40), loudmark.SR, NUMBER)


def test_the_number_is_read_back(marked):
    assert find(marked) == [(NUMBER, 0, pytest.approx(40, abs=3))]
    found = loudmark.read(marked)
    assert found.number == NUMBER and found.sure()
    assert found.lead > 2 * loudmark.LEAD_MIN


def test_sound_without_a_mark_has_no_number(one_speed):
    assert not loudmark.read(voice(40)).sure()
    assert not loudmark.read(np.zeros(loudmark.SR)).sure()
    assert find(voice(40)) == find(np.zeros(0, np.float32)) == find(np.zeros(70 * loudmark.SR, np.float32)) == []


def test_music_that_repeats_with_the_mark_has_no_number(one_speed):
    assert find(beat(120)) == []


def test_twenty_marked_seconds_in_ten_minutes_are_found():
    x = voice(600, seed=9)
    part = slice(313 * loudmark.SR, 333 * loudmark.SR)
    x[part] = loudmark.add(x[part], loudmark.SR, NUMBER)
    assert find(x) == [(NUMBER, pytest.approx(313, abs=8), pytest.approx(333, abs=8))]


def test_every_number_in_a_join_is_found_where_it_is():
    parts = [(50, 11), (40, None), (60, NUMBER), (50, 0), (50, 11)]
    sounds = [voice(s, seed=i) for i, (s, _) in enumerate(parts)]
    x = [y if n is None else loudmark.add(y, loudmark.SR, n) for y, (_, n) in zip(sounds, parts)]
    near = lambda start, end: (pytest.approx(start, abs=8), pytest.approx(end, abs=8))  # noqa: E731
    assert find(np.concatenate(x)) == [
        (11, *near(0, 50)),
        (NUMBER, *near(90, 150)),
        (0, *near(150, 200)),
        (11, *near(200, 250)),
    ]


def test_long_speech_under_one_licence_is_one_mark():
    x = loudmark.add(voice(700), loudmark.SR, NUMBER)
    x[200 * loudmark.SR : 230 * loudmark.SR] = voice(30, seed=3)  # nothing to hear it by for a while
    assert find(x) == [(NUMBER, 0, pytest.approx(700, abs=8))]


def test_reading_stops_at_once_when_asked():
    ticks = []

    def tick(stage, done):
        ticks.append((stage, done))
        if len(ticks) == 5:
            raise InterruptedError

    with pytest.raises(InterruptedError):
        find(voice(200), tick)
    assert len(ticks) == 5


def test_a_mark_too_weak_for_a_minute_is_heard_over_ten():
    x = voice(600)
    weak = x + 0.22 * (loudmark.add(x, loudmark.SR, NUMBER) - x)
    assert not loudmark.read(weak[: 60 * loudmark.SR]).sure()
    assert [m.number for m in find(weak)] == [NUMBER]


def test_other_speeds_are_tried_only_after_all_of_the_sound(monkeypatch):
    monkeypatch.setattr(loudmark, "_TEMPOS", [1.03, 0.96])
    ticks = []
    assert find(voice(130), lambda *at: ticks.append(at)) == []
    stages = [stage for stage, _ in ticks]
    assert stages == sorted(stages) and stages.count("search") == 3 * 4
    assert all(0 <= done <= 1 for _, done in ticks)


def test_a_cut_and_joined_sentences_are_read(marked):
    number = loudmark.read(marked[12345:])[0]
    parts = [loudmark.add(voice(7, seed=i), loudmark.SR, NUMBER) for i in range(1, 7)]
    assert number == loudmark.read(np.concatenate(parts))[0] == NUMBER


@pytest.mark.parametrize("pitched", [False, True])
def test_another_speed_is_read(marked, pitched, monkeypatch):
    monkeypatch.setattr(loudmark, "_TEMPOS", [1.03, 0.96])
    if pitched:
        faster = resample_poly(marked, 25, 24).astype(np.float32)
    else:
        frames = np.lib.stride_tricks.sliding_window_view(np.pad(marked, 512), 1024)[:: 256 * 96 // 100]
        faster = np.zeros(len(frames) * 256 + 1024, np.float32)
        for i, frame in enumerate(frames):
            faster[i * 256 : i * 256 + 1024] += frame * np.hanning(1024) / 2
    assert find(faster) == [(NUMBER, 0, pytest.approx(len(faster) / loudmark.SR, abs=8))]


@pytest.mark.parametrize(("rate", "channels"), [(24000, 1), (44100, 2), (48000, 2)])
def test_length_shape_and_silence_stay(rate, channels):
    x = voice(8, rate)
    x[rate : 2 * rate] = 0
    x = x if channels == 1 else np.stack([x, x * 0.5], 1)
    out = loudmark.add(x, rate, NUMBER)
    assert out.shape == x.shape
    assert out.dtype == x.dtype
    assert np.abs(out[rate + 1000 : 2 * rate - 1000]).max() < 1e-4
    assert 0 < np.abs(out - x).max() < 0.1


def test_the_pattern_never_changes():
    """Another pattern would make every recording marked so far unreadable."""
    bits, signs = loudmark._pattern()
    found = hashlib.sha256(bits.astype("<i4").tobytes() + signs.astype("<f4").tobytes()).hexdigest()
    assert found[:16] == "c3c54971ddb42b92"
    assert hashlib.sha256(loudmark._bands().astype("<i4").tobytes()).hexdigest()[:16] == "5d8e386dd891b174"


@pytest.mark.parametrize("bad", [np.arange(48000), np.full(48000, np.nan, np.float32), np.full(48000, np.inf)])
def test_samples_that_cannot_carry_a_mark_are_refused(bad):
    with pytest.raises(ValueError, match="finite floating point"):
        loudmark.add(bad, loudmark.SR, NUMBER)


def test_a_stereo_pair_that_cancels_in_the_mix_is_still_marked():
    x = voice(40)
    out = loudmark.add(np.stack([x, -0.99 * x], 1), loudmark.SR, NUMBER)
    assert loudmark.read(out[:, 0]).number == NUMBER
