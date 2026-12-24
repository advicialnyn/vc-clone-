"""Books, dubs and Speak with several blocks of speech made at once."""

import asyncio
import dataclasses
import itertools
import json
import random
import re
import selectors
import time
import types
import zlib
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import accent, ahead, aio, book, config, lanes, normox, tts, watermark, zsvc
from mimvox_engine.redub import render
from mimvox_engine.registry import EngineError
from test_book import Backend, Ctx, make, pause, picks_of, run, spoken_numbers, voice


@pytest.fixture(autouse=True)
def no_quality_checks(monkeypatch):
    monkeypatch.setattr(book, "QUALITY_CHECKS", False)


@pytest.fixture
def data(tmp_path):
    (tmp_path / "tmp").mkdir()
    return config.DataDir(tmp_path)


def block_of(path):
    """``c0_s1`` of ``c0_s1_tts.wav``."""
    return Path(path).name.rpartition("_")[0]


class Traced(Backend):
    def __init__(self, trace):
        self.trace = trace

    async def synthesize(self, seg, lang, ref, p):
        self.trace.append(f"make {block_of(p.out_path)}")
        out = await super().synthesize(seg, lang, ref, p)
        self.trace.append(f"made {block_of(p.out_path)}")
        return out


def speak(data, backend, texts, on_start=None, zs=None):
    segs = [tts.Segment(text, 100) for text in texts]
    ctx = Ctx()

    async def main():
        args = (ctx, "job", data, backend, "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav")
        task = asyncio.ensure_future(tts._generate(*args, accent.Choice("own"), zs=zs))
        if on_start:
            on_start(asyncio.get_running_loop(), task)
        await task

    asyncio.run(main())
    return ctx


def slow_use(monkeypatch, trace, blocks, ahead):
    """Every block is used only when as many are made as may wait, and a moment for one too many."""

    async def mark(path):
        used = sum(line.startswith("use") for line in trace)
        async with asyncio.timeout(10):
            while sum(line.startswith("made") for line in trace) < min(blocks, used + 1 + ahead):
                await asyncio.sleep(0)
        for _ in range(20):
            await asyncio.sleep(0)
        trace.append(f"use {block_of(path)}")

    monkeypatch.setattr("mimvox_engine.watermark.mark", mark)


def one_lane(names, ahead=3):
    """One block at a time, ``ahead`` of them waiting while one is used."""
    out = []
    for i, name in enumerate(names):
        out += [f"use {names[i - ahead - 1]}"] * (i > ahead) + [f"make {name}", f"made {name}"]
    return out + [f"use {name}" for name in names[-ahead - 1 :]]


def test_one_lane_speaks_as_before(data, monkeypatch):
    trace = []
    slow_use(monkeypatch, trace, 6, ahead=3)
    ctx = speak(data, Traced(trace), ["One.", "Two.", "Three.", "Four.", "Five.", "Six."])
    assert trace == one_lane([f"s{i}" for i in range(6)])
    assert [d["index"] for e, d in ctx.events if e == "tts.chunk"] == list(range(6))


def test_one_lane_reads_a_book_as_before(data, monkeypatch):
    trace = []
    slow_use(monkeypatch, trace, 6, ahead=3)
    ctx = run(data, make(data), backend=Traced(trace))
    assert trace == one_lane([f"c{k}_s{i}" for k in range(2) for i in range(3)])
    starts = [(d["chapter"], d["segment"]) for e, d in ctx.events if e == "book.progress"]
    assert starts == [(0, 0), (1, 0), (0, 1), (0, 2), (0, 3), (1, 1), (1, 2), (1, 3)]


class Clock:
    now = 0.0


class Timers(selectors.DefaultSelector):
    """The time of a loop that has nothing to do goes straight to its next timer."""

    def __init__(self, clock):
        super().__init__()
        self.clock = clock

    def select(self, timeout=None):
        assert timeout is not None, "every task waits and nothing will wake one"
        self.clock.now += max(timeout, 0)
        return super().select(0)


class Say(Backend):
    """Each text sounds its own way; with ``odd``, the first take of one block in ten is far too long or empty."""

    def __init__(self, odd=False, chars_a_second=400):
        self.odd = odd
        self.chars_a_second = chars_a_second

    async def synthesize(self, seg, lang, ref, p):
        key = zlib.crc32(f"{block_of(p.out_path)} {seg}".encode())
        first = Path(p.out_path).stem.endswith("_tts")
        seconds = max(0.2, len(seg) / self.chars_a_second)
        if self.odd and first and key % 10 == 0:
            seconds = 0.0 if key % 20 else seconds * 4
        t = np.arange(int(seconds * 24000)) / 24000
        x = 0.3 * np.sin(2 * np.pi * (170 + key % 20) * t) * (1 + 0.3 * np.sin(2 * np.pi * 3 * t))
        sf.write(p.out_path, x.astype(np.float32), 24000)
        return p.out_path


class FakeLanes:
    """``n`` lanes, first come first served; a block takes ``seconds()``."""

    def __init__(self, monkeypatch, n=1, seconds=lambda: 1.0):
        self.seconds = seconds
        self.free = list(range(n))
        self.n = n
        self.gone = set()
        self.waiting = []
        self.running = {}
        self.asked, self.most, self.turns = [], 0, []
        self.fail = lambda name: None
        monkeypatch.setattr(lanes.LANES, "width", lambda _backend, _lang: self.n + (self.n > 1))
        monkeypatch.setattr(lanes.LANES, "synthesize", self.synthesize)

    def _next(self):
        self.waiting = [w for w in self.waiting if not w.done()]
        while self.free and self.waiting:
            self.waiting.pop(0).set_result(self.free.pop(0))

    async def _lane(self, front=False):
        turn = asyncio.get_running_loop().create_future()
        self.waiting.insert(0 if front else len(self.waiting), turn)
        self._next()
        try:
            return await turn
        except asyncio.CancelledError:
            if turn in self.waiting:
                self.waiting.remove(turn)
            elif not turn.cancelled():
                self.give_back(turn.result())
            raise

    def give_back(self, lane):
        if lane not in self.gone:
            self.free.append(lane)
            self._next()

    def connect(self, lane):
        self.n += 1
        self.give_back(lane)
        for tell in list(lanes.LANES.listeners):
            tell()

    def disconnect(self, lane):
        self.gone.add(lane)
        self.n -= 1
        if lane in self.free:
            self.free.remove(lane)
        if lane in self.running:
            self.running[lane].set()
        for tell in list(lanes.LANES.listeners):
            tell()

    async def synthesize(self, backend, text, lang, reference, params, turn=None, urgent=False, conversion=None):
        name = block_of(params.out_path)
        self.asked.append(name)
        self.turns.append((turn, turn is not None and turn.locked()))
        front = False
        while True:
            lane = await self._lane(front)
            lost = self.running[lane] = asyncio.Event()
            self.most = max(self.most, len(self.running))
            try:
                async with asyncio.timeout(self.seconds()):
                    await lost.wait()
                front = True
            except TimeoutError:
                if (error := self.fail(name)) is not None:
                    raise error from None
                return await backend.synthesize(text, lang, reference, params)
            finally:
                del self.running[lane]
                self.give_back(lane)


@pytest.fixture
def clock(monkeypatch):
    """Books and Speak run on a clock of their own, with every step of a file done at once."""

    async def at_once(fn, *args, **kwargs):
        return fn(*args, **kwargs)

    async def mark(_path):
        await asyncio.sleep(0.01)

    clock = Clock()
    monkeypatch.setattr(aio, "run_io", at_once)
    monkeypatch.setattr("mimvox_engine.watermark.mark", mark)
    for module in (book, tts):
        now = types.SimpleNamespace(**{**vars(time), "time": lambda: 1e9 + clock.now})
        monkeypatch.setattr(module, "time", now)
    return clock


def play(clock, body):
    """``body`` on ``clock``; the seconds it took. Nothing it started is left running."""
    begun = clock.now

    async def main():
        await body()
        assert asyncio.all_tasks() == {asyncio.current_task()}
        assert not lanes.LANES.listeners

    def loop():
        out = asyncio.SelectorEventLoop(Timers(clock))
        out.time = lambda: clock.now
        return out

    asyncio.run(main(), loop_factory=loop)
    return clock.now - begun


def read(data, bid, clock, backend, at=(), **how):
    """One session of the book, with ``at``: (seconds, what to do then); its events and its length."""
    ctx = Ctx()
    narrator = dataclasses.replace(voice(backend), **how)

    async def body():
        book._RUNNING[bid] = "job"
        task = asyncio.ensure_future(book._run(ctx, "job", data, bid, {"narrator": narrator}))
        timers = [asyncio.get_running_loop().call_later(s, do, task) for s, do in at]
        await task
        for timer in timers:
            timer.cancel()

    return ctx, play(clock, body)


def long_book(data, chapters=4, paragraphs=5):
    settings = {"voice_id": "v", "language": "en", "read_titles": True, "output_format": "wav", "m4b": False}
    words = "The quick brown fox jumps over the lazy dog and runs away from it. "
    parts = [
        {
            "title": f"Part {k + 1}",
            "text": "\n\n".join(f"{k} {i}. {words * (1 + (k + i) % 4)}" for i in range(paragraphs)),
            "words": 30,
        }
        for k in range(chapters)
    ]
    return book._create(data, "Long", None, None, parts, settings)["id"]


def sound(data, bid):
    _, state = book._load(data, bid)
    assert state["status"] == "done"
    return [sf.read(cs["path"], dtype="int16")[0].tobytes() for cs in state["chapters"]]


def one_lane_sound(monkeypatch, data, clock, backend, **size):
    FakeLanes(monkeypatch, 1)
    bid = long_book(data, **size)
    _, seconds = read(data, bid, clock, backend)
    return sound(data, bid), seconds


@pytest.mark.parametrize("n", [2, 3, 5])
def test_a_book_on_several_lanes_is_the_same_book_sooner(data, monkeypatch, clock, n):
    monkeypatch.setattr(book, "QUALITY_CHECKS", True)
    rng = random.Random(n)
    delays = [rng.uniform(5, 15) for _ in range(500)]
    spent = iter(delays)
    FakeLanes(monkeypatch, 1, lambda: next(spent))
    alone = long_book(data, chapters=8, paragraphs=12)
    _, single = read(data, alone, clock, Say(True, 40))

    spent = iter(delays)
    several = FakeLanes(monkeypatch, n, lambda: next(spent))
    shared = long_book(data, chapters=8, paragraphs=12)
    ctx, seconds = read(data, shared, clock, Say(True, 40))
    assert sound(data, shared) == sound(data, alone)
    assert several.most == n
    assert len(several.asked) > len(set(several.asked)), "no block was made again"
    assert single / seconds > 0.9 * n
    assert ctx.chapters() == list(range(8))


def test_a_book_on_several_lanes_with_real_threads_and_time(data, monkeypatch):
    rng = random.Random(8)
    sounds = []
    for n in (1, 3):
        fake = FakeLanes(monkeypatch, n, lambda: rng.uniform(0, 0.03))
        bid = long_book(data)
        assert run(data, bid, backend=Say()).chapters() == [0, 1, 2, 3]
        sounds.append(sound(data, bid))
        assert fake.most == n
    assert sounds[0] == sounds[1]


def test_progress_stays_with_the_chapter_that_is_read(data, monkeypatch, clock):
    FakeLanes(monkeypatch, 5)
    ctx, _ = read(data, long_book(data, chapters=6, paragraphs=2), clock, Say())
    seen = [(d["chapter"], d["segment"]) for e, d in ctx.events if e == "book.progress"]
    assert seen == sorted(seen) and [k for k, i in seen if i == 0] == list(range(6))


def test_a_pause_anywhere_keeps_a_whole_beginning_and_resumes_after_it(data, monkeypatch, clock):
    expected, _ = one_lane_sound(monkeypatch, data, clock, Say(), chapters=3, paragraphs=4)
    rng = random.Random(1)
    committed = set()
    for step in itertools.count(1):
        FakeLanes(monkeypatch, 3, lambda: rng.uniform(1, 3))
        bid = long_book(data, chapters=3, paragraphs=4)
        ctx, seconds = read(data, bid, clock, Say(), [(step * 0.37, lambda task, bid=bid: pause(task, bid))])
        if ctx.names("book.done"):
            break
        assert seconds < step * 0.37 + 0.1
        assert ctx.names("book.paused", "book.error") == ["book.paused"]
        assert not (data.tmp / "job").exists()
        _, state = book._load(data, bid)
        read_so_far = [(cs["status"], cs["segment"], cs["segments"]) for cs in state["chapters"]]
        committed.add(sum(i for _, i, _ in read_so_far))
        begun = [k for k, (_, i, _) in enumerate(read_so_far) if i]
        assert all(status == "done" for status, _, _ in read_so_far[: max(0, len(begun) - 1)])
        for k, cs in enumerate(state["chapters"]):
            if cs["status"] == "partial" and cs["segment"]:
                assert [m["i"] for m in cs["stats"]] == list(range(cs["segment"]))
                assert book._pcm_path(data, bid, k).stat().st_size == cs["bytes"]
        FakeLanes(monkeypatch, 1 + step % 3, lambda: rng.uniform(1, 3))
        read(data, bid, clock, Say())
        assert sound(data, bid) == expected
    assert len(committed) > 10


def test_receivers_come_and_go_while_a_book_is_read(data, monkeypatch, clock):
    expected, single = one_lane_sound(monkeypatch, data, clock, Say(), chapters=6)
    rng = random.Random(3)
    fake = FakeLanes(monkeypatch, 1, lambda: rng.uniform(0.5, 1.5))
    bid = long_book(data, chapters=6)
    at = [(2.2, lambda _: fake.connect(1)), (4.4, lambda _: fake.connect(2)), (8.1, lambda _: fake.disconnect(1))]
    at += [(9.3, lambda _: fake.disconnect(2)), (12.0, lambda _: fake.connect(3))]
    _, seconds = read(data, bid, clock, Say(), at)
    assert sound(data, bid) == expected
    assert fake.most == 3 and seconds < single * 0.8


def test_a_receiver_that_connects_during_a_long_block_starts_at_once(data, monkeypatch, clock):
    fake = FakeLanes(monkeypatch, 1, lambda: 300.0)
    bid = long_book(data)
    asked = []

    def look(task):
        asked.append(list(fake.asked))
        if len(asked) == 2:
            pause(task, bid)

    read(data, bid, clock, Say(), [(9.0, look), (10.0, lambda _: fake.connect(1)), (10.1, look)])
    assert asked == [["c0_s0"], ["c0_s0", "c0_s1", "c0_s2"]]


@pytest.mark.parametrize("n", [1, 3])
def test_a_book_waits_for_memory_and_goes_on_from_the_last_segment(data, monkeypatch, clock, n):
    expected, _ = one_lane_sound(monkeypatch, data, clock, Say())
    rng = random.Random(4)
    fake = FakeLanes(monkeypatch, n, lambda: rng.uniform(1, 3))
    short = ["c0_s4", "c1_s1", "c2_s5"]

    def fail(name):
        if name in short:
            short.remove(name)
            return EngineError("no_vram", "the card is full")
        return None

    fake.fail = fail
    bid = long_book(data)
    ctx, _ = read(data, bid, clock, Say())
    assert sound(data, bid) == expected
    assert sum(d.get("stage") == "memory" for e, d in ctx.events if e == "book.progress") == 3


def test_waiting_blocks_are_bounded_while_the_first_one_is_slow(data, monkeypatch, clock):
    first = [500.0]
    fake = FakeLanes(monkeypatch, 5, lambda: first.pop() if first else 1.0)
    bid = long_book(data)
    waiting = []

    def look(task):
        waiting.append(len(list((data.tmp / "job").glob("*.wav"))))
        pause(task, bid)

    read(data, bid, clock, Say(), [(400.0, look)])
    assert waiting == [17] and len(fake.asked) == 18


def test_the_time_left_follows_the_receivers(data, monkeypatch, clock):
    fake = FakeLanes(monkeypatch, 4, lambda: 10.0)
    bid = long_book(data, chapters=20, paragraphs=20)
    shown = []

    def leave(_task):
        for lane in (1, 2, 3):
            fake.disconnect(lane)

    def emit(_self, event, d, job=None):
        if event == "book.progress" and "segment_rtf" in d:
            shown.append((clock.now - begun, d["eta_s"]))

    monkeypatch.setattr(Ctx, "emit", emit)
    begun = clock.now
    _, seconds = read(data, bid, clock, Say(), [(500.0, leave)])
    together = [(left, len(fake.asked) * 2.5 - at) for at, left in shown if 100 < at < 500]
    alone = [(left, seconds - at) for at, left in shown if 800 < at < seconds - 100]
    assert len(together) > 50 and len(alone) > 50
    assert all(0.8 < left / really < 1.25 for left, really in together + alone)


def test_the_time_left_counts_the_words_that_are_spoken():
    book_ = {"chapters": [{"chars": 100}, {"chars": 100}]}
    half = {"status": "partial", "chars_done": 150, "chars_spoken": 300}
    state = {"chapters": [half, {}], "elapsed_s": 30.0}
    assert book._totals(book_, state)["eta_s"] == 90.0
    assert book._totals(book_, {**state, "pace": {"chars": 150, "s": 30.0}})["eta_s"] == 90.0


def test_speak_plays_in_order_and_starts_no_later(data, monkeypatch, clock):
    texts = [f"Sentence number {i} is read aloud." for i in range(12)]
    starts, results = [], []
    for n in (1, 4):
        rng = random.Random(7)
        delays = [2.0] + [rng.uniform(2, 4) for _ in texts]
        FakeLanes(monkeypatch, n, lambda delays=delays: delays.pop(0))
        ctx = Ctx()
        choice = accent.Choice("own")
        segs = [tts.Segment(text, 100) for text in texts]
        args = (ctx, "job", data, Say(), "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav", choice)
        play(clock, lambda args=args: tts._generate(*args))
        chunks = [d for e, d in ctx.events if e == "tts.chunk"]
        assert [d["index"] for d in chunks] == list(range(12))
        assert all(0.5 < d["rtf"] * 0.2 / (3 / n) < 2 for d in chunks[n:])
        starts.append(chunks[0]["ready_s"])
        results.append(sf.read(next(d for e, d in ctx.events if e == "tts.done")["path"])[0].tobytes())
    assert starts[0] == starts[1] and results[0] == results[1]


def test_a_cancelled_speak_stops_every_lane(data, monkeypatch, clock):
    fake = FakeLanes(monkeypatch, 3)
    ctx = Ctx()
    segs = [tts.Segment(f"Sentence {i}.", 100) for i in range(12)]
    args = (ctx, "job", data, Say(), "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav")

    async def body():
        task = asyncio.ensure_future(tts._generate(*args))
        asyncio.get_running_loop().call_later(2.5, task.cancel)
        await task

    assert play(clock, body) == pytest.approx(2.5)
    assert ctx.names("tts.done", "tts.error") == ["tts.error"]
    assert not fake.running and not fake.waiting and sorted(fake.free) == [0, 1, 2]


def test_the_converters_turn_is_left_to_the_lanes(data, monkeypatch, clock):
    fake = FakeLanes(monkeypatch, 2)

    class Converter:
        turn = asyncio.Lock()

        async def convert(self, src, dst):
            async with zsvc.gpu_turn(self.turn):
                sf.write(dst, *sf.read(src))

    choice = accent.Choice("own")
    segs = [tts.Segment(f"Sentence {i}.", 100) for i in range(4)]
    args = (Ctx(), "job", data, Say(), "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav", choice)
    play(clock, lambda: tts._generate(*args, zs=Converter()))
    bid = make(data)

    async def body():
        book._RUNNING[bid] = "job"
        read_by = voice(Say())
        read_by.zs = Converter()
        await book._run(Ctx(), "job", data, bid, {"narrator": read_by})

    play(clock, body)
    assert len(fake.turns) == 10 and all(turn is Converter.turn for turn, _ in fake.turns)


def test_the_speed_of_chunks_that_are_ready_together(data):
    second = tts.au.OUT_SR
    ready = [10.0, 10.1, 10.2, 20.0, 20.1, 20.2]
    shown = [tts._rtf(ready[: i + 1], [5 * second] * (i + 1), 3) for i in range(6)]
    assert shown == pytest.approx([2.0, 1.01, 0.68, 0.667, 0.667, 0.667], abs=0.01)
    alone = [tts._rtf(ready[: i + 1], [5 * second] * (i + 1), 1) for i in range(4)]
    assert alone == pytest.approx([2.0, 0.02, 0.02, 1.96])


class Receiver(lanes.Lane):
    """A receiver of the real ``Lanes``; its connection breaks at the seconds in ``dies``."""

    label = "receiver"

    def __init__(self, work, dies=(), card=True):
        super().__init__()
        self.work, self.card = work, card
        self.dies = list(dies)
        self.connected = True

    def usable(self, _backend):
        return self.connected

    def on_card(self, _backend):
        return self.card

    async def make(self, attempt):
        block = attempt.block
        await asyncio.sleep(block.size * self.work)
        if self.dies and asyncio.get_running_loop().time() > self.dies[0]:
            self.dies.pop(0)
            raise EngineError("lost", "the connection broke")
        self.learn(block, attempt.ran())
        return await Say().synthesize(
            block.text, block.lang, "", dataclasses.replace(block.params, out_path=attempt.out)
        )


class Host(Say):
    async def synthesize(self, seg, lang, ref, p):
        await asyncio.sleep((len(seg) + lanes.FIXED_CHARS) * 0.05)
        return await super().synthesize(seg, lang, ref, p)


@pytest.fixture
def real_lanes(monkeypatch):
    def team(*receivers):
        where = lanes.Lanes()
        where.receivers += receivers
        for module in (ahead, book, render, tts):
            monkeypatch.setattr(module, "LANES", where)
        return where

    return team


def test_a_book_through_the_real_lanes(data, clock, real_lanes):
    size = {"chapters": 8, "paragraphs": 12}
    real_lanes()
    alone = long_book(data, **size)
    _, single = read(data, alone, clock, Host())
    expected = sound(data, alone)

    for receivers, faster in (
        ([Receiver(0.05)], 1.9),
        ([Receiver(0.05), Receiver(0.025)], 3.6),
        ([Receiver(0.5)], 1.0),
        ([Receiver(0.05, dies=[60, 200, 210]), Receiver(0.05, dies=[100])], 2.0),
    ):
        for receiver in receivers:
            receiver.dies = [clock.now + s for s in receiver.dies]
        real_lanes(*receivers)
        bid = long_book(data, **size)
        ctx, seconds = read(data, bid, clock, Host())
        assert ctx.names("book.done", "book.paused", "book.error") == ["book.done"]
        assert sound(data, bid) == expected
        assert single / seconds > faster * 0.97, receivers


def test_a_pause_with_the_real_lanes_and_one_receiver_less_after_it(data, clock, real_lanes):
    real_lanes()
    alone = long_book(data)
    _, single = read(data, alone, clock, Host())
    for part in range(1, 8):
        real_lanes(Receiver(0.04), Receiver(0.06))
        bid = long_book(data)
        ctx, _ = read(data, bid, clock, Host(), [(single * part / 24, lambda task, bid=bid: pause(task, bid))])
        assert ctx.names("book.done", "book.paused", "book.error") == ["book.paused"]
        assert not (data.tmp / "job").exists()
        real_lanes(Receiver(0.04))
        read(data, bid, clock, Host())
        assert sound(data, bid) == sound(data, alone)


@pytest.mark.parametrize(("work", "card"), [(0.5, False), (0.1, True), (0.05, True), (0.01, True)])
def test_speak_with_a_receiver_starts_no_later_than_alone(data, clock, real_lanes, work, card):
    texts = [f"Sentence number {i} is read aloud, and a few more words." for i in range(12)]
    segs = [tts.Segment(text, 100) for text in texts]
    ready = []
    for receivers in ([], [Receiver(work, card=card)]):
        real_lanes(*receivers)
        ctx = Ctx()
        args = (ctx, "job", data, Host(), "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav")
        play(clock, lambda args=args: tts._generate(*args))
        ready.append([d["ready_s"] for e, d in ctx.events if e == "tts.chunk"])
    alone, helped = ready
    assert all(b <= a + 0.05 for a, b in zip(alone, helped, strict=True))


class HostHeard(Host):
    def __init__(self):
        super().__init__()
        self.heard = {}

    async def synthesize(self, seg, lang, ref, p):
        self.heard[block_of(p.out_path)] = seg
        assert normox._jobs[0] == 1, "its models may change under the job"
        return await super().synthesize(seg, lang, ref, p)


class Helper(Receiver):
    """After ``blocks`` it is gone in the middle of the next one."""

    def __init__(self, work, blocks=10**9):
        super().__init__(work)
        self.heard, self.blocks = {}, blocks

    async def make(self, attempt):
        name = block_of(attempt.block.params.out_path)
        self.heard[name] = attempt.block.text
        if len(self.heard) <= self.blocks:
            return await super().make(attempt)
        await asyncio.sleep(1)
        self.connected = False
        self.last = name
        raise EngineError("lost", "the connection broke")


@pytest.fixture
def no_normox_models(monkeypatch):
    """Indonesian needs none."""
    monkeypatch.setattr(normox, "_models", [None])
    monkeypatch.setattr(normox, "_readers", {})


NUMBERS = "Ia berlari {} km pada 60 km/jam dan membayar Rp 1.500 pada 17 Agustus 1945."


def check_heard(host, helper, alone, stays):
    heard = host.heard | helper.heard
    assert heard == alone
    assert not any(c.isdigit() for text in heard.values() for c in text)
    assert all(alone[name] == text for name, text in [*host.heard.items(), *helper.heard.items()])
    assert len(helper.heard) > 2
    assert helper.connected == stays
    if not stays:
        assert host.heard[helper.last] == helper.heard[helper.last]
    assert normox._jobs[0] == 0


@pytest.mark.parametrize("blocks", [10**9, 3])
def test_a_helper_reads_the_numbers_of_a_book_as_words(data, clock, real_lanes, no_normox_models, blocks):
    settings = {"voice_id": "v", "language": "id", "read_titles": True, "output_format": "wav", "m4b": False}
    parts = [
        {"title": f"Bab {k}", "text": "\n\n".join(NUMBERS.format(10 * k + i) for i in range(5)), "words": 60}
        for k in range(1, 4)
    ]

    def one(backend):
        bid = book._create(data, "Angka", None, None, [dict(p) for p in parts], settings)["id"]
        read(data, bid, clock, backend, lang="id", normox=True)
        assert [c["text"] for c in book._load(data, bid)[0]["chapters"]] == [p["text"] for p in parts]
        return sound(data, bid)

    real_lanes()
    alone = HostHeard()
    expected = one(alone)
    host, helper = HostHeard(), Helper(0.05, blocks)
    real_lanes(helper)
    assert one(host) == expected
    assert "Bab dua." in alone.heard.values()
    check_heard(host, helper, alone.heard, stays=blocks > 3)


def test_a_reading_picked_in_a_pause_goes_to_the_helper_too(data, monkeypatch, clock, real_lanes):
    spoken_numbers(monkeypatch)
    chapters = ["\n\n".join(f"Тут {10 * k + i} слів і ще трохи тексту." for i in range(6)) for k in range(1, 4)]
    plain = [[f"Тут <{10 * k + i}> слів і ще трохи тексту." for i in range(6)] for k in range(1, 4)]
    picked = [[text.replace("<", "обране ").replace(">", "") for text in texts] for texts in plain]
    picks = [p for text in chapters for p in picks_of(text, *(f"обране {n}" for n in re.findall(r"\d+", text)))]
    settings = {"voice_id": "v", "language": "uk", "read_titles": False, "output_format": "wav", "m4b": False}
    monkeypatch.setattr(normox, "MODELS", {})
    how = {"lang": "uk", "normox": True}
    paused_in = set()
    for step in itertools.count(1):
        parts = [{"title": f"Розділ {k}", "text": text, "words": 40} for k, text in enumerate(chapters)]
        bid = book._create(data, "Числа", None, None, parts, settings)["id"]
        host, helper = HostHeard(), Helper(0.05)
        real_lanes(helper)
        ctx, _ = read(data, bid, clock, host, [(2.1 * step, lambda task, bid=bid: pause(task, bid))], **how)
        if ctx.names("book.done"):
            break
        assert ctx.names("book.paused", "book.error") == ["book.paused"]
        assert helper.heard
        spoken = [int(cs.get("segment") or 0) for cs in book._load(data, bid)[1]["chapters"]]
        paused_in |= {(k, 0 < n < 6) for k, n in enumerate(spoken) if n}

        asyncio.run(book.book_settings(Ctx(data.root), {"id": bid, "readings": picks}))
        host, helper = HostHeard(), Helper(0.05)
        real_lanes(helper)
        ctx, _ = read(data, bid, clock, host, **how)
        assert ctx.names("book.done", "book.paused", "book.error") == ["book.done"]
        left = {f"c{k}_s{i}": picked[k][i] for k, n in enumerate(spoken) for i in range(n, 6)}
        assert host.heard | helper.heard == left
        assert all(left[name] == text for name, text in [*host.heard.items(), *helper.heard.items()])
        assert helper.heard or len(left) < 3
        for k, cs in enumerate(book._load(data, bid)[1]["chapters"]):
            timed = json.loads(Path(cs["segments_path"]).read_text(encoding="utf-8"))["segments"]
            words = plain[k][: spoken[k]] + picked[k][spoken[k] :]
            assert [t["text"] for t in timed] == words
            stats = json.loads((book.book_dir(data, bid) / "stats" / f"{k + 1:03d}.json").read_text(encoding="utf-8"))
            assert [(m["i"], m["chars"]) for m in stats["segments"]] == [(i, len(text)) for i, text in enumerate(words)]
    assert {(0, True), (1, True), (2, True)} <= paused_in


@pytest.mark.parametrize("blocks", [10**9, 3])
def test_a_helper_reads_the_numbers_of_a_dub_as_words(
    tmp_path, monkeypatch, clock, real_lanes, no_normox_models, blocks
):
    async def mark_clip(y, _sr):
        return y

    monkeypatch.setattr(watermark, "mark_clip", mark_clip)
    monkeypatch.setattr(render, "_trim_clip", lambda y, _sr: y)
    segs = [{"start": 7.0 * i, "end": 7.0 * i + 6, "text": NUMBERS.format(i + 2)} for i in range(12)]

    def one(backend):
        out = []

        async def body():
            args = ("ref.wav", 0.8, "best", None, "", "", 0.0, tmp_path, lambda *_, **__: None, 1.0)
            out.append(await render.respeak(segs, 90.0, *args, "id", backend=backend, with_normox=True))

        play(clock, body)
        assert [text for _, _, text in out[0][1]["lines"]] == [s["text"] for s in segs]

    real_lanes()
    alone = HostHeard()
    one(alone)
    host, helper = HostHeard(), Helper(0.05, blocks)
    real_lanes(helper)
    one(host)
    check_heard(host, helper, alone.heard, stays=blocks > 3)


class SharedCard(Host):
    """The voice model of a host, with a converter that is half as fast beside it. ``made``: its own speech, in s."""

    def __init__(self, work, convert):
        super().__init__()
        self.work, self.pace = work, convert
        self.busy, self.made, self.converted = False, 0.0, 0.0
        self.turn = None

    async def synthesize(self, seg, lang, ref, p):
        begun, self.busy = asyncio.get_running_loop().time(), True
        try:
            await asyncio.sleep((len(seg) + lanes.FIXED_CHARS) * self.work)
            return await Say.synthesize(self, seg, lang, ref, p)
        finally:
            self.busy = False
            self.made += asyncio.get_running_loop().time() - begun

    async def convert(self, src, dst, *_args, **_kwargs):
        left = self.pace * sf.info(src).duration
        self.converted += left
        while left > 0:
            await asyncio.sleep(0.1)
            left -= 0.05 if self.busy else 0.1
        sf.write(dst, *sf.read(src))


def speak_with(data, clock, host, texts):
    ctx, choice = Ctx(), accent.Choice("own")
    segs = [tts.Segment(text, 100) for text in texts]
    args = (ctx, "job", data, host, "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, host, 1.0, "wav", choice)
    took = play(clock, lambda: tts._generate(*args))
    return sf.read(next(d for e, d in ctx.events if e == "tts.done")["path"])[0].tobytes(), took


def dub_with(tmp_path, clock, host, texts):
    segs = [{"start": 0.5 * i, "end": 0.5 * i + 0.4, "text": text} for i, text in enumerate(texts)]
    out = []

    async def body():
        args = ("ref.wav", 0.8, "best", host, "", "", 0.0, tmp_path, lambda *_, **__: None, 1.0)
        out.append(await render.respeak(segs, 60.0, *args, "en", timing="natural", backend=host))

    took = play(clock, body)
    return out[0][0].tobytes(), took


@pytest.mark.parametrize("what", ["book", "speak", "dub"])
def test_a_host_that_cannot_keep_up_with_converting_leaves_the_speech_to_the_receiver(
    data, monkeypatch, clock, real_lanes, what
):
    monkeypatch.setattr(render, "_trim_clip", lambda y, _sr: y)
    texts = [f"Sentence number {i} is read aloud. " * (2 + i % 5) for i in range(40)]

    def one(host):
        if what == "speak":
            return speak_with(data, clock, host, texts)
        if what == "dub":
            return dub_with(data.tmp, clock, host, texts)
        bid = long_book(data, chapters=6, paragraphs=10)
        _, took = read(data, bid, clock, host, worker=host)
        return sound(data, bid), took

    real_lanes()
    expected, _ = one(SharedCard(0.02, 20))
    host = SharedCard(0.06, 20)
    real_lanes(Receiver(0.01))
    got, took = one(host)
    assert got == expected
    assert host.made < 0.05 * took
    assert took < 1.08 * host.converted


@pytest.mark.parametrize("convert", [0.5, 2.0])
def test_a_host_that_keeps_up_with_converting_goes_on_speaking(data, clock, real_lanes, convert):
    host = SharedCard(0.05, convert)
    real_lanes(Receiver(0.05))
    bid = long_book(data, chapters=8, paragraphs=12)
    _, took = read(data, bid, clock, host, worker=host)
    assert host.made > 0.8 * took


def test_a_host_speaks_again_once_the_receiver_is_gone(data, clock, real_lanes):
    real_lanes()
    alone = SharedCard(0.02, 20)
    bid = long_book(data)
    read(data, bid, clock, alone, worker=alone)
    host = SharedCard(0.02, 20)
    real_lanes(Helper(0.01, blocks=10))
    helped = long_book(data)
    read(data, helped, clock, host, worker=host)
    assert sound(data, helped) == sound(data, bid)
    assert host.made > 0
