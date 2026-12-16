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


@pytest.fixture(scope="module")
def marked():
    return loudmark.add(voice(40), loudmark.SR, NUMBER)


def test_the_number_is_read_back(marked):
    number, lead = loudmark.find(marked)
    assert number == NUMBER
    assert lead > 2 * loudmark.LEAD_MIN


def test_sound_without_a_mark_has_no_number():
    assert loudmark.read(voice(40))[1] < loudmark.LEAD_MIN
    assert loudmark.read(np.zeros(loudmark.SR))[1] < loudmark.LEAD_MIN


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
    assert loudmark.find(faster)[0] == NUMBER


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
    assert loudmark.find(out[:, 0])[0] == NUMBER
