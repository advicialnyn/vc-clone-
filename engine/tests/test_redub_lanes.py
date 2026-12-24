import asyncio
import random

import numpy as np
import pytest
from mimvox_engine import aio, media, watermark
from mimvox_engine.backends import TtsBackend
from mimvox_engine.redub import render
from mimvox_engine.registry import EngineError

SR = 1000


class Backend(TtsBackend):
    marks = frozenset({"whisper", "slow", "fast"})

    async def synthesize(self, *args):
        raise AssertionError("a line went past the lanes")


class Lanes:
    """``ticks(line)``: turns of the event loop a block takes."""

    def __init__(self, width, seconds, ticks=lambda line: 3):
        self.free = asyncio.Semaphore(width)
        self.n, self.seconds, self.ticks = width, seconds, ticks
        self.calls, self.finished, self.running, self.most = [], [], 0, 0
        self.behind = set()

    def width(self, backend, lang):
        return self.n

    def deeper(self, backend):
        return 0

    async def synthesize(self, backend, text, lang, ref, params, turn=None, urgent=False):
        i = int(params.out_path.name[1:].split("_")[0])
        async with self.free:
            self.calls.append((i, text, params))
            self.running += 1
            self.most = max(self.most, self.running)
            try:
                for _ in range(self.ticks(i)):
                    await asyncio.sleep(0)
                self.finished.append(i)
                return self.seconds(i, text) * params.duration_factor
            finally:
                self.running -= 1


@pytest.fixture
def dub(monkeypatch, tmp_path):
    async def run_io(fn, *args, **kwargs):
        return fn(*args, **kwargs)

    async def mark_clip(y, sr):
        return y

    monkeypatch.setattr(render, "SR", SR)
    monkeypatch.setattr(aio, "run_io", run_io)
    monkeypatch.setattr(watermark, "mark_clip", mark_clip)
    monkeypatch.setattr(media, "time_stretch", lambda y, sr, rate: (y[: round(len(y) / rate)], "fake"))
    monkeypatch.setattr(render, "_load_trimmed", lambda s: (np.full(round(s * SR), 0.1, np.float32), SR))

    def start(segs, lanes, timing="keep", done=None):
        monkeypatch.setattr(render, "LANES", lanes)
        progress = (lambda *a, segment, **k: done.append(segment)) if done is not None else lambda *a, **k: None
        args = ("ref.wav", 0.8, "best", None, "", "", 0.0, tmp_path, progress)
        return render.respeak(segs, segs[-1]["end"] + 1, *args, timing=timing, backend=Backend())

    return start


def film(n, seed, chars_per_s=15.0):
    """Lines as in a talk: 0.6-10 s, about half with no pause after them, translations of uneven length."""
    r = random.Random(seed)
    t, out = 1.0, []
    for _ in range(n):
        d = min(max(r.lognormvariate(1.0, 0.55), 0.6), 10.0)
        text = "x" * max(4, round(d * chars_per_s * r.lognormvariate(0.1, 0.2)))
        out.append({"start": round(t, 2), "end": round(t + d, 2), "text": text})
        t += d + (0.05 if r.random() < 0.5 else 0.2 + r.expovariate(1.1))
    return out


def voice(seed, per_char):
    return lambda i, text: (0.15 + per_char * len(text)) * random.Random(f"{seed} {i}").lognormvariate(0, 0.09)


# recorded with the code before receivers
FACTORS = [1.0, 0.85, 0.8596, 1.0, 1.142, 0.85, 1.0, 0.85, 1.0, 1.1618, 1.0, 1.0]
PLACED = [
    (1.0, 2.708),
    (2.84, 5.09),
    (5.21, 12.48),
    (12.6, 17.903),
    (18.32, 20.136),
    (20.26, 22.42),
    (22.54, 25.748),
    (27.62, 31.597),
    (31.647, 36.798),
    (41.36, 43.64),
    (44.07, 47.855),
    (50.9, 53.347),
]


def test_one_lane_dubs_as_before_receivers(dub):
    lanes = Lanes(1, voice(3, 0.066))
    _, stats = asyncio.run(dub(film(12, 3), lanes))
    assert lanes.most == 1
    assert [i for i, _, _ in lanes.calls] == list(range(12))
    assert [round(p.duration_factor, 4) for _, _, p in lanes.calls] == FACTORS
    assert [(round(a, 3), round(b, 3)) for a, b, _ in stats["lines"]] == PLACED


def test_lines_are_used_in_the_order_of_the_film(dub):
    segs, done = film(12, 5), []
    lanes = Lanes(3, voice(5, 0.066), ticks=lambda i: 40 if i % 3 == 0 else 2)
    track, stats = asyncio.run(dub(segs, lanes, done=done))
    assert lanes.most == 3
    assert lanes.finished != sorted(lanes.finished)
    assert done == list(range(12))
    assert [t for _, _, t in stats["lines"]] == [s["text"] for s in segs]
    ends = [0.0, *(b for _, b, _ in stats["lines"])]
    assert all(a >= end for (a, _, _), end in zip(stats["lines"], ends, strict=False))
    assert np.abs(track).max() <= 0.1001


@pytest.mark.parametrize("width", [2, 3, 5])
@pytest.mark.parametrize(("chars_per_s", "per_char"), [(13, 0.066), (17, 0.066), (5, 0.19)])
def test_more_lanes_fit_the_film_as_well_as_one(dub, width, chars_per_s, per_char):
    for seed in range(4):
        segs = film(220, seed, chars_per_s)
        _, one = asyncio.run(dub(segs, Lanes(1, voice(seed, per_char))))
        lanes = Lanes(width, voice(seed, per_char), ticks=lambda i: random.Random(i).randint(2, 30))
        _, more = asyncio.run(dub(segs, lanes))
        later = [b[0] - a[0] for a, b in zip(one["lines"], more["lines"], strict=True)]
        assert max(later) < 0.6
        assert sum(x > 0.3 for x in later) <= 3
        assert more["stretched"] <= one["stretched"] + 5
        assert more["drift_s"] <= one["drift_s"] + 0.3
        assert len(lanes.calls) <= 220 * 1.06


def test_natural_timing_is_the_same_with_any_number_of_lanes(dub):
    segs = film(220, 1)
    _, one = asyncio.run(dub(segs, Lanes(1, voice(1, 0.066)), "natural"))
    _, more = asyncio.run(dub(segs, Lanes(4, voice(1, 0.066), lambda i: 1 + i % 7), "natural"))
    assert one == more


def test_a_line_that_lost_its_room_is_made_again(dub):
    segs = [
        {"start": 0.0, "end": 2.0, "text": "a" * 30},
        {"start": 2.2, "end": 5.0, "text": "b" * 40},
        {"start": 5.2, "end": 9.0, "text": "c" * 40},
    ]
    lanes = Lanes(2, lambda i, text: (4.0, 2.8, 2.8)[i])
    _, stats = asyncio.run(dub(segs, lanes))
    second = [p.duration_factor for i, _, p in lanes.calls if i == 1]
    assert len(second) == 2
    assert second[1] < second[0]
    assert [i for i, _, _ in lanes.calls].count(2) == 1
    assert len(stats["lines"]) == 3


def test_the_parts_of_a_line_keep_their_order_and_marks(dub):
    segs = [
        {"start": 0.0, "end": 6.0, "text": "First words here. [whisper] Then a secret. [slow] And the end."},
        {"start": 6.0, "end": 7.0, "text": "   "},
        {"start": 7.0, "end": 9.0, "text": "The next line."},
    ]
    one, two = Lanes(1, voice(0, 0.066)), Lanes(3, voice(0, 0.066), lambda i: 9 - 4 * i)
    _, a = asyncio.run(dub(segs, one))
    _, b = asyncio.run(dub(segs, two))
    assert [x[2] for x in a["lines"]] == [x[2] for x in b["lines"]] == [segs[0]["text"], segs[2]["text"]]
    said = [(text, p.style, p.out_path) for i, text, p in one.calls if i == 0]
    assert len(said) > 1
    assert len({path for _, _, path in said}) == len(said)
    assert [(text, p.style, p.out_path) for i, text, p in two.calls if i == 0] == said


def test_cancel_stops_every_lane(dub):
    async def run():
        lanes = Lanes(3, voice(0, 0.066), lambda i: 2 if i < 4 else 10**9)
        job = asyncio.create_task(dub(film(12, 0), lanes))
        while lanes.running < 3 or len(lanes.finished) < 4:
            await asyncio.sleep(0)
        job.cancel()
        with pytest.raises(asyncio.CancelledError):
            await job
        assert lanes.running == 0
        assert asyncio.all_tasks() == {asyncio.current_task()}

    asyncio.run(run())


def test_a_line_no_lane_can_make_ends_the_job(dub):
    def seconds(i, text):
        if i == 4:
            raise EngineError("bad_request", "no")
        return 2.0

    async def run():
        lanes = Lanes(3, seconds, lambda i: 3 if i < 5 else 10**9)
        with pytest.raises(EngineError, match="no"):
            await dub(film(12, 0), lanes)
        assert lanes.running == 0
        assert asyncio.all_tasks() == {asyncio.current_task()}

    asyncio.run(run())
