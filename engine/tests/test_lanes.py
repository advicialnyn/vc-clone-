import asyncio
import heapq
import itertools
import json
import random
from pathlib import Path

import pytest
from mimvox_engine import aio, lanes, zsvc
from mimvox_engine.backends import SynthParams, TtsBackend
from mimvox_engine.backends.omnivoice import OMNIVOICE
from mimvox_engine.registry import EngineError

HOST_S = 0.05  # seconds of work for a character on the host


class Clock(asyncio.SelectorEventLoop):
    """Its time jumps to the next timer when there is nothing to do."""

    now = 1000.0

    def time(self):
        return self.now

    def _run_once(self):
        while self._scheduled and self._scheduled[0]._cancelled:
            self._timer_cancelled_count -= 1
            heapq.heappop(self._scheduled)._scheduled = False
        if not self._ready and self._scheduled:
            self.now = max(self.now, self._scheduled[0]._when)
        super()._run_once()


def run(coro):
    with asyncio.Runner(loop_factory=Clock) as runner:
        return runner.run(asyncio.wait_for(coro, 100_000))


@pytest.fixture(autouse=True)
def at_once(monkeypatch):
    async def run_io(fn, *args, **kwargs):
        return fn(*args, **kwargs)

    monkeypatch.setattr(aio, "run_io", run_io)


class Voice(TtsBackend):
    name = "chatterbox"
    label = "Chatterbox"
    languages = frozenset({"en"})

    def __init__(self, work=HOST_S, cpu=False, load_s=None, warm_s=0.0):
        self.warm_s = warm_s  # more for a block until the first one is finished
        self.work, self.cpu, self.load_s = work, cpu, load_s
        self.calls, self.loads, self.cancelled = [], 0, 0
        self.loading = None
        self.held_up = {}  # number of the call: seconds that other work on the card adds
        self.fail = {}
        self.at_work = self.most_at_work = 0

    def on_cpu(self):
        return self.cpu

    def loaded(self):
        return self.load_s is None

    async def prepare(self):
        if self.loading is None:
            self.loads += 1
            self.loading = asyncio.ensure_future(asyncio.sleep(self.load_s))
        await asyncio.shield(self.loading)
        self.load_s = None

    async def synthesize(self, text, lang, reference, params):
        self.calls.append((text, lang, reference, params))
        self.at_work += 1
        self.most_at_work = max(self.most_at_work, self.at_work)
        try:
            await asyncio.sleep(size(text) * self.work + self.warm_s + self.held_up.pop(len(self.calls), 0.0))
            self.warm_s = 0.0
        except asyncio.CancelledError:
            self.cancelled += 1
            raise
        finally:
            self.at_work -= 1
        if text in self.fail:
            raise self.fail[text]
        write(params.out_path, f"host:{text}")
        return str(params.out_path)


class Lost(Exception):
    code = "lost"


class Helper(lanes.Lane):
    def __init__(self, name, work, card=True, warm_s=0.0):
        super().__init__()
        self.warm_s = warm_s
        self.label, self.work, self.card = name, work, card
        self.connected = True
        self.calls, self.cancelled = [], []
        self.dies = lambda text: None  # seconds into the block, and with what
        self.cold = False

    def usable(self, backend):
        return self.connected

    def on_card(self, backend):
        return self.card

    async def make(self, attempt):
        text = attempt.block.text
        self.calls.append(text)
        attempt.cold = self.cold
        try:
            if (end := self.dies(text)) is not None:
                await asyncio.sleep(end[0])
                raise end[1]
            await asyncio.sleep(size(text) * self.work + self.warm_s)
            self.warm_s = 0.0
        except asyncio.CancelledError:
            self.cancelled.append(text)
            raise
        write(attempt.out, f"{self.label}:{text}")
        self.learn(attempt.block, attempt.ran())
        return attempt.out


def write(path, text):
    Path(path).write_text(text, encoding="utf-8")


def size(text):
    return len(text) + lanes.FIXED_CHARS


def texts(n):
    return [f"Sentence number {i} of the book. " + "word " * (i % 7) for i in range(n)]


def alone(said, work=HOST_S):
    return sum(size(s) * work for s in said)


def now():
    return asyncio.get_running_loop().time()


async def read(where, voice, said, tmp_path, turn=None):
    """As a book reads: up to ``width`` blocks at once, in the order of the text. What each block came out as, when
    each was there, and the whole time."""
    began, ready, running = now(), {}, {}

    async def one(i):
        path = await where.synthesize(
            voice, said[i], "en", str(tmp_path / "reference.wav"), SynthParams(tmp_path / f"s{i}.wav"), turn
        )
        assert path == str(tmp_path / f"s{i}.wav")
        ready[i] = now() - began

    left = iter(range(len(said)))
    todo = next(left, None)
    while todo is not None or running:
        while todo is not None and len(running) < where.width(voice, "en"):
            running[asyncio.ensure_future(one(todo))] = todo
            todo = next(left, None)
        done, _ = await asyncio.wait(running, return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            del running[task]
            task.result()
    made = [(tmp_path / f"s{i}.wav").read_text(encoding="utf-8").partition(":") for i in range(len(said))]
    assert [text for _, _, text in made] == said
    return [who for who, _, _ in made], [ready[i] for i in range(len(said))], now() - began


def team(*helpers):
    where = lanes.Lanes()
    where.receivers += helpers
    return where


def leftovers(tmp_path):
    return sorted(p.name for p in tmp_path.iterdir() if p.name.count(".") > 1)


def test_without_a_receiver_the_backend_gets_the_very_same_call(tmp_path):
    voice, params = Voice(load_s=5.0), SynthParams(tmp_path / "a.wav", temperature=0.5, first=True, style="sad")
    lock = asyncio.Lock()
    held = []
    voice.synthesize = lambda *args: (held.append(lock.locked()), Voice.synthesize(voice, *args))[1]

    async def go():
        where = lanes.Lanes()
        assert where.width(voice, "en") == 1
        return await where.synthesize(voice, "Hello.", "EN", "ref.wav", params, lock)

    assert run(go()) == str(tmp_path / "a.wav")
    assert len(voice.calls) == 1
    text, lang, reference, given = voice.calls[0]
    assert (text, lang, reference) == ("Hello.", "EN", "ref.wav")
    assert given is params
    assert held == [True]
    assert not lock.locked()
    assert voice.loads == 0


@pytest.mark.parametrize("times", [0.1, 0.3, 0.5, 0.9, 1.0, 1.1, 2.0, 5.0, 10.0])
@pytest.mark.parametrize("n", [1, 2, 3, 8, 40])
def test_never_slower_than_alone(tmp_path, times, n):
    voice, helper, said = Voice(), Helper("far", HOST_S / times), texts(n)
    _, _, took = run(read(team(helper), voice, said, tmp_path))
    assert took <= alone(said) + 2 * lanes.SETTLE_S
    if n == 40:
        ideal = alone(said) / (1 + times)
        assert took <= max(1.2 * ideal, ideal + 5)
    assert voice.most_at_work == 1
    assert leftovers(tmp_path) == []


@pytest.mark.parametrize("known", [False, True])
def test_a_lane_that_is_known_to_be_slow_does_not_hold_up_the_first_block(tmp_path, known):
    voice, helper, said = Voice(), Helper("far", HOST_S * 10), texts(6)
    where = team(helper)

    async def go():
        if known:
            await read(where, voice, texts(12), tmp_path)
        return await read(where, voice, said, tmp_path)

    who, ready, _ = run(go())
    assert who[0] == "host"
    assert ready[0] == pytest.approx(size(said[0]) * HOST_S)


def test_a_slow_lane_is_not_given_what_the_host_does_sooner(tmp_path):
    voice, helper = Voice(), Helper("far", HOST_S * 10)
    where = team(helper)

    async def go():
        await read(where, voice, texts(30), tmp_path)
        before = len(helper.calls)
        await read(where, voice, texts(30), tmp_path)
        return len(helper.calls) - before

    assert run(go()) == 0


def test_two_equal_lanes_make_nothing_twice(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S), texts(40)
    who, _, _ = run(read(team(helper), voice, said, tmp_path))
    assert len(voice.calls) + len(helper.calls) <= len(said) + 1
    assert who.count("far") >= 18


def test_three_lanes(tmp_path):
    voice, said = Voice(), texts(60)
    a, b = Helper("a", HOST_S / 4), Helper("b", HOST_S * 2)
    who, _, took = run(read(team(a, b), voice, said, tmp_path))
    assert took < alone(said) / 4
    assert {"host", "a"} <= set(who)


@pytest.mark.parametrize("at", [0.0, 0.01, 0.5, 1.4])
@pytest.mark.parametrize("which", [0, 1, 2, 7, 11])
@pytest.mark.parametrize("cpu", [False, True])
def test_a_receiver_that_dies_loses_nothing(tmp_path, at, which, cpu):
    voice, helper, said = Voice(cpu=cpu), Helper("far", HOST_S), texts(12)
    seen = []

    def dies(text):
        seen.append(text)
        return (at, ConnectionError("lost")) if len(seen) > which else None

    helper.dies = dies
    who, _, took = run(read(team(helper), voice, said, tmp_path))
    assert who.count("host") + who.count("far") == 12
    assert took <= alone(said) + 0.01 + (3 if cpu else 0)
    assert leftovers(tmp_path) == []


def test_a_receiver_that_failed_rests_longer_each_time(tmp_path):
    voice, helper = Voice(), Helper("far", HOST_S)
    where = team(helper)
    begun = []
    helper.dies = lambda text: (begun.append(now()), (0.0, ConnectionError("lost")))[1]
    run(read(where, voice, texts(900), tmp_path))
    pauses = [round(b - a) for a, b in itertools.pairwise(begun)]
    assert pauses[:5] == pytest.approx([30, 60, 120, 240, 480], abs=4)
    assert all(p <= 607 for p in pauses)


def test_a_receiver_in_use_by_somebody_else_does_not_rest_longer(tmp_path):
    helper = Helper("far", HOST_S)
    begun = []
    helper.dies = lambda text: (begun.append(now()), (0.0, lanes.Busy()))[1]
    run(read(team(helper), Voice(), texts(100), tmp_path))
    assert [round(b - a) for a, b in itertools.pairwise(begun)] == pytest.approx([30] * (len(begun) - 1), abs=6.5)


def test_a_block_a_receiver_refuses_is_made_here_and_the_receiver_goes_on(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S / 4), texts(10)
    helper.dies = lambda text: (0.0, lanes.Refused("no")) if text == said[3] else None
    who, _, _ = run(read(team(helper), voice, said, tmp_path))
    assert who[3] == "host"
    assert not helper.rests_until
    assert "far" in who[4:]


@pytest.mark.parametrize(("error", "times"), [(OSError("its engine ended"), 1), (Lost(), 2)])
def test_a_block_that_ends_a_receiver_every_time_is_made_elsewhere(tmp_path, error, times):
    voice, helper, said = Voice(work=HOST_S * 40, cpu=True), Helper("far", HOST_S), texts(40)
    helper.dies = lambda text: (0.5, error) if text == said[2] else None
    who, _, _ = run(read(team(helper), voice, said, tmp_path))
    assert helper.calls.count(said[2]) == times
    assert who[2] == "host"
    assert who[20:] == ["far"] * 20


def test_a_hung_receiver_is_not_waited_for(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S), texts(10)
    helper.dies = lambda text: (10_000.0, ConnectionError("lost"))
    who, _, took = run(read(team(helper), voice, said, tmp_path))
    assert set(who) == {"host"}
    assert took <= alone(said) + 0.01


def test_a_host_on_the_processor_leaves_the_work_to_a_card(tmp_path):
    voice, helper = Voice(work=2.0, cpu=True, load_s=60.0), Helper("far", HOST_S)
    where = team(helper)

    async def go():
        assert where.width(voice, "en") == 2
        return await read(where, voice, texts(10), tmp_path)

    who, _, _ = run(go())
    assert set(who) == {"far"}
    assert voice.calls == []
    assert voice.loads == 0


@pytest.mark.parametrize("card", [HOST_S * 3, HOST_S])
def test_a_host_known_to_be_quick_on_its_processor_goes_on_beside_a_card(tmp_path, card):
    voice, where, said = Voice(cpu=True), lanes.Lanes(), texts(30)

    async def go():
        await read(where, voice, texts(3), tmp_path)
        where.receivers.append(Helper("far", card))
        return await read(where, voice, said, tmp_path)

    who, _, took = run(go())
    assert {"host", "far"} == set(who)
    assert took <= alone(said) * 0.95


def test_a_host_known_to_be_slow_on_its_processor_leaves_the_work_to_a_card(tmp_path):
    voice, where = Voice(work=HOST_S * 10, cpu=True), lanes.Lanes()

    async def go():
        await read(where, voice, texts(3), tmp_path)
        where.receivers.append(Helper("far", HOST_S))
        await read(where, voice, texts(20), tmp_path)
        before = len(voice.calls)
        await read(where, voice, texts(30), tmp_path)
        return len(voice.calls) - before

    assert run(go()) == 0


def test_the_loading_of_a_model_can_be_stopped(tmp_path):
    voice, helper = Voice(load_s=500.0), Helper("far", HOST_S)
    where = team(helper)

    async def go():
        await read(where, voice, texts(3), tmp_path)
        assert where.host.loading is not None
        await where.stop_loading()
        assert where.host.loading is None
        await asyncio.sleep(600)
        return voice.loaded()

    assert run(go()) is False


def test_a_late_block_of_a_finished_job_is_no_fault_of_the_receiver(tmp_path):
    voice, helper = Voice(), Helper("far", HOST_S)
    helper.cold = True
    helper.dies = lambda text: (30.0, OSError("the folder is gone"))
    where = team(helper)

    async def go():
        await read(where, voice, texts(3), tmp_path)
        await asyncio.sleep(60)
        return helper.resting(), helper.rests_until

    assert run(go()) == (False, 0.0)


def test_a_receiver_busy_with_somebody_else_at_a_late_block_rests(tmp_path):
    helper = Helper("far", HOST_S)
    helper.cold = True
    helper.dies = lambda text: (30.0, lanes.Busy())

    async def go():
        await read(team(helper), Voice(), texts(3), tmp_path)
        await asyncio.sleep(31)
        return helper.rests_until

    assert run(go()) > 0


async def one_by_one(where, voice, said, tmp_path):
    """A queue of texts of one block each."""
    began, by = now(), []
    for text in said:
        by += (await read(where, voice, [text], tmp_path))[0]
    return by, now() - began


@pytest.mark.parametrize("load_s", [None, 30.0])
@pytest.mark.parametrize("times", [0.1, 0.33, 1.0, 3.0, 10.0])
def test_short_texts_one_after_another(tmp_path, times, load_s):
    voice, helper, said = Voice(load_s=load_s), Helper("far", HOST_S / times), texts(40)
    by, took = run(one_by_one(team(helper), voice, said, tmp_path))
    assert took <= alone(said) + (load_s or 0) + 4
    assert took <= alone(said) / max(times, 1) * 1.1 + 4 + (load_s or 0) * (times < 1)
    if times != 1:
        assert by.count("far" if times > 1 else "host") >= 25
    assert len(voice.calls) + len(helper.calls) <= 40 * 1.3
    assert leftovers(tmp_path) == []


@pytest.mark.parametrize("times", [0.33, 3.0])
def test_short_texts_once_one_lane_is_measured_and_another_joins(tmp_path, times):
    voice, helper, said = Voice(), Helper("far", HOST_S / times), texts(40)
    where = lanes.Lanes()

    async def go():
        await one_by_one(where, voice, said[:3], tmp_path)
        where.receivers.append(helper)
        return await one_by_one(where, voice, said, tmp_path)

    by, took = run(go())
    assert by.count("far" if times > 1 else "host") >= 35
    assert took <= alone(said) / max(times, 1) + 4


def test_short_texts_go_to_the_host_soon_although_its_first_block_is_slow(tmp_path):
    voice, helper, said = Voice(load_s=30.0, warm_s=40.0), Helper("far", HOST_S * 3), texts(40)
    by, took = run(one_by_one(team(helper), voice, said, tmp_path))
    assert by.count("host") >= 30
    assert took <= alone(said) + 30 + 40


def test_short_texts_go_to_a_receiver_soon_although_its_first_block_is_slow(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S / 3, warm_s=20.0), texts(40)
    by, took = run(one_by_one(team(helper), voice, said, tmp_path))
    assert by.count("far") >= 30
    assert took <= alone(said) / 2


def test_short_texts_find_a_host_that_was_held_up_for_a_while(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S * 3), texts(80)
    voice.held_up = dict.fromkeys(range(1, 6), 40.0)
    by, _ = run(one_by_one(team(helper), voice, said, tmp_path))
    assert by[40:].count("host") >= 35


async def measuring(where, voice, tmp_path):
    """Until the host goes on with a block only to be measured."""
    await read(where, voice, texts(1), tmp_path)
    await read(where, voice, texts(1), tmp_path)
    attempt = where.host.attempt
    assert attempt is not None
    assert attempt.lost
    return attempt


def slow_to_warm():
    """The helper is measured before the host's model is there."""
    return Voice(load_s=1.0, warm_s=500.0), Helper("far", HOST_S)


def test_nobody_waits_for_a_block_made_only_to_be_measured(tmp_path):
    voice, helper = slow_to_warm()
    where = team(helper)

    async def go():
        await measuring(where, voice, tmp_path)
        helper.connected, voice.warm_s = False, 0.0
        return await read(where, voice, texts(1), tmp_path)

    who, ready, _ = run(go())
    assert who == ["host"]
    assert ready[0] <= size(texts(1)[0]) * HOST_S + 0.01


def test_a_training_ends_a_block_made_only_to_be_measured(tmp_path):
    voice, helper = slow_to_warm()
    where = team(helper)

    async def go():
        attempt = await measuring(where, voice, tmp_path)
        await where.stop_loading()
        assert attempt.task.done()
        assert voice.at_work == 0

    run(go())


def test_the_converter_does_not_wait_for_a_block_made_only_to_be_measured(tmp_path):
    voice, helper = slow_to_warm()
    where, lock = team(helper), asyncio.Lock()

    async def go():
        for _ in range(3):
            await read(where, voice, texts(1), tmp_path, lock)
            await asyncio.sleep(0)
            await asyncio.sleep(0)
            assert not lock.locked() or where.host.loading is not None

    run(go())


def test_a_host_that_cannot_finish_its_measuring_does_not_try_at_every_text(tmp_path):
    voice, helper, where = Voice(), Helper("far", HOST_S / 3), lanes.Lanes()

    async def go():
        await read(where, voice, texts(1), tmp_path)
        where.receivers.append(helper)
        await one_by_one(where, voice, texts(2), tmp_path)
        before = len(voice.calls)
        for text in texts(40):
            await read(where, voice, [text], tmp_path, asyncio.Lock())
        return len(voice.calls) - before

    assert run(go()) <= 6


def test_short_texts_leave_a_host_on_its_processor_alone(tmp_path):
    voice, helper = Voice(work=HOST_S * 10, cpu=True, load_s=60.0), Helper("far", HOST_S)
    by, _ = run(one_by_one(team(helper), voice, texts(20), tmp_path))
    assert set(by) == {"far"}
    assert (voice.calls, voice.loads) == ([], 0)


def test_short_texts_after_a_change_of_the_model(tmp_path):
    voice, other, helper, said = Voice(load_s=30.0), Voice(load_s=30.0), Helper("far", HOST_S * 3), texts(40)
    other.name = "zonos"
    where = team(helper)

    async def go():
        await one_by_one(where, voice, said[:2], tmp_path)
        by, took = await one_by_one(where, other, said, tmp_path)
        assert where.host.loading is None
        again, _ = await one_by_one(where, voice, said, tmp_path)
        return by, took, again

    by, took, again = run(go())
    assert took <= alone(said) + 30 + 4
    assert by.count("host") >= 25
    assert again.count("host") >= 25


def test_a_model_is_loaded_once_and_not_beside_the_next_one(tmp_path):
    voice, other, helper = Voice(load_s=500.0), Voice(load_s=500.0), Helper("far", HOST_S)
    other.name = "zonos"
    where = team(helper)

    async def go():
        await one_by_one(where, voice, texts(5), tmp_path)
        first = where.host.loading
        assert first is not None
        await one_by_one(where, other, texts(5), tmp_path)
        assert first.cancelled()
        tasks = [t for t in asyncio.all_tasks() if t.get_name() == "lane-load"]
        assert tasks == [where.host.loading]
        await where.stop_loading()

    run(go())


def cut(where, helper, *at, away=1.0):
    """The connection breaks half a second into these blocks, counted from 1, and is there again after ``away``."""

    def back():
        helper.connected = True
        where.changed()

    async def make(attempt):
        if len(helper.calls) + 1 not in at:
            return await Helper.make(helper, attempt)
        helper.calls.append(attempt.block.text)
        await asyncio.sleep(0.5)
        helper.connected = False
        asyncio.get_running_loop().call_later(away, back)
        raise Lost

    helper.make = make


@pytest.mark.parametrize("load_s", [None, 35.0])
def test_a_short_break_of_the_connection_costs_a_host_without_a_card_little(tmp_path, load_s):
    voice, helper, said = Voice(work=HOST_S * 10, cpu=True, load_s=load_s), Helper("far", HOST_S), texts(20)
    where = team(helper)
    cut(where, helper, 5)

    async def go():
        out = await read(where, voice, said, tmp_path)
        await asyncio.sleep(0)
        return *out, where.host.loading

    who, _, took, loading = run(go())
    assert set(who) == {"far"}
    assert took <= alone(said) + 0.5 + 1.0 + 0.2
    assert loading is None
    assert leftovers(tmp_path) == []


def test_a_connection_that_breaks_again_and_again_is_left_alone_for_a_while(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S), texts(60)
    where = team(helper)
    cut(where, helper, *range(3, 100))
    who, _, took = run(read(where, voice, said, tmp_path))
    assert who.count("far") == 2
    assert len(helper.calls) <= 7
    assert took <= alone(said) + 2


def test_a_break_does_not_count_once_the_connection_held_again(tmp_path):
    voice, helper, said = Voice(work=HOST_S * 10, cpu=True, load_s=35.0), Helper("far", HOST_S), texts(40)
    where = team(helper)
    cut(where, helper, 5, 15, 25)
    who, _, took = run(read(where, voice, said, tmp_path))
    assert set(who) == {"far"}
    assert took <= alone(said) + 3 * 1.7


def test_two_processors_share_the_work(tmp_path):
    voice, helper = Voice(cpu=True), Helper("far", HOST_S, card=False)
    where = team(helper)

    async def go():
        assert where.width(voice, "en") == 3
        return await read(where, voice, texts(20), tmp_path)

    who, _, took = run(go())
    assert took < 0.6 * alone(texts(20))
    assert {"host", "far"} == set(who)


def test_a_slow_host_gives_its_block_to_a_receiver_that_comes_back(tmp_path):
    voice, helper = Voice(work=5.0, cpu=True), Helper("far", HOST_S)
    helper.connected = False
    where = team(helper)

    async def go():
        async def comes():
            await asyncio.sleep(20)
            helper.connected = True
            where.changed()

        back = asyncio.ensure_future(comes())
        out = await read(where, voice, texts(3), tmp_path)
        await back
        return out

    who, ready, _ = run(go())
    assert who == ["far"] * 3
    assert ready[0] < 25
    assert voice.cancelled == 1


def test_a_host_that_loads_its_model_does_not_hold_up_a_ready_receiver(tmp_path):
    voice, helper = Voice(load_s=40.0), Helper("far", HOST_S)
    _, ready, _ = run(read(team(helper), voice, texts(30), tmp_path))
    assert ready[0] < 10
    assert voice.loads >= 1
    assert voice.calls


def test_a_receiver_that_loads_its_model_is_left_to_finish(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S), texts(8)
    helper.cold = True
    helper.dies = lambda text: (30.0, lanes.Busy()) if len(helper.calls) == 1 else None
    where = team(helper)

    def drop(attempt):
        attempt.lost = True

    helper.drop = drop

    async def go():
        out = await read(where, voice, said, tmp_path)
        await asyncio.sleep(60)
        return out

    who, _, _ = run(go())
    assert set(who) == {"host"}
    assert helper.cancelled == []
    assert len(helper.calls) == 1


def test_an_error_of_the_host_is_made_good_by_a_receiver(tmp_path):
    voice, helper, said = Voice(), Helper("far", HOST_S), texts(6)
    voice.fail = {s: EngineError("no_memory", "no room") for s in said}
    who, _, _ = run(read(team(helper), voice, said, tmp_path))
    assert set(who) == {"far"}


@pytest.mark.parametrize("code", ["no_memory", "bad_request"])
def test_the_hosts_own_error_is_told_when_nobody_can_make_the_block(tmp_path, code):
    voice, helper = Voice(), Helper("far", HOST_S)
    voice.fail = {"Hello.": EngineError(code, "said by the host")}
    helper.dies = lambda text: (0.0, lanes.Refused("no"))
    with pytest.raises(EngineError, match="said by the host") as failed:
        run(team(helper).synthesize(voice, "Hello.", "en", "ref.wav", SynthParams(tmp_path / "a.wav")))
    assert failed.value.code == code


@pytest.mark.parametrize("after", [0.0, 0.5, 2.0])
def test_cancelling_stops_every_lane(tmp_path, after):
    voice, helper = Voice(), Helper("far", HOST_S)
    where = team(helper)
    lock = asyncio.Lock()

    async def go():
        job = asyncio.ensure_future(read(where, voice, texts(10), tmp_path, lock))
        await asyncio.sleep(after)
        job.cancel()
        for task in [x for x in asyncio.all_tasks() if x is not asyncio.current_task() and x is not job]:
            if "one" in repr(task.get_coro()):
                task.cancel()
        await asyncio.wait([job])
        await asyncio.sleep(1)
        assert where._open == []
        assert where.host.attempt is None
        assert helper.attempt is None
        assert where._timer is None
        assert not lock.locked()
        return len(voice.calls), len(helper.calls)

    here, there = run(go())
    assert voice.at_work == 0
    assert voice.cancelled + len(helper.cancelled) >= (1 if after else 0)
    assert here + there <= 6


def test_one_sentence_does_not_keep_every_computer_busy(tmp_path):
    voice, helpers = Voice(), [Helper(f"far{i}", HOST_S) for i in range(4)]
    where = team(*helpers)

    async def go():
        for i in range(40):
            params = SynthParams(tmp_path / f"{i}.wav", first=True)
            await where.synthesize(voice, "One sentence, not a short one.", "en", "ref.wav", params)

    run(go())
    assert len(voice.calls) + sum(len(h.calls) for h in helpers) <= 40 * 1.7


@pytest.mark.parametrize("card", [True, False])
@pytest.mark.parametrize("times", [0.1, 0.25, 0.5, 0.8, 1.0, 3.0, 10.0])
@pytest.mark.parametrize("load_s", [None, 20.0])
def test_no_block_is_there_later_than_alone_while_nothing_is_measured(tmp_path, times, card, load_s):
    voice, helper, said = Voice(load_s=load_s), Helper("far", HOST_S / times, card), texts(12)
    _, ready, _ = run(read(team(helper), voice, said, tmp_path))
    in_order = list(itertools.accumulate(ready, max))
    alone_at = itertools.accumulate((size(s) * HOST_S for s in said), initial=load_s or 0.0)
    next(alone_at)
    late = 2 * max(size(s) for s in said) * HOST_S if load_s else 0.01
    assert all(a <= b + late for a, b in zip(in_order, alone_at, strict=True))


def test_no_lane_goes_on_when_the_work_is_over(tmp_path):
    helper = Helper("far", HOST_S * 30, card=False)

    async def go():
        await read(team(helper), Voice(), texts(5), tmp_path)
        await asyncio.sleep(0)
        return helper.attempt

    assert run(go()) is None
    assert helper.cancelled


def test_a_processor_that_is_faster_than_thought_is_found_out(tmp_path):
    helper, said = Helper("far", HOST_S * 2, card=False), texts(40)
    who, _, took = run(read(team(helper), Voice(), said, tmp_path))
    assert who.count("far") >= 10
    assert took < 0.75 * alone(said)


@pytest.mark.parametrize("held_up", [{1: 30.0}, {5: 30.0}, {5: 30.0, 6: 30.0}])
def test_a_host_held_up_by_other_work_is_soon_used_again(tmp_path, held_up):
    voice, said = Voice(), ["Title", *texts(60)]
    voice.held_up = dict(held_up)
    who, _, took = run(read(team(Helper("far", HOST_S)), voice, said, tmp_path))
    assert who.count("host") >= 20
    assert took <= 0.5 * alone(said) + 25


def test_what_is_left_of_a_cancelled_block_does_not_touch_the_next_one(tmp_path):
    voice, where, params = Voice(), team(Helper("far", HOST_S)), SynthParams(tmp_path / "a.wav")

    async def go():
        first = asyncio.ensure_future(where.synthesize(voice, "One.", "en", "ref.wav", params))
        await asyncio.sleep(0.01)
        old = [a.out for a in where._open[0].attempts]
        first.cancel()
        await asyncio.wait([first])
        second = asyncio.ensure_future(where.synthesize(voice, "Two.", "en", "ref.wav", params))
        await asyncio.sleep(0.01)
        assert not {a.out for a in where._open[0].attempts} & set(old)
        await second

    run(go())
    assert (tmp_path / "a.wav").read_text(encoding="utf-8").endswith(":Two.")


def test_the_converters_turn_is_taken_for_the_host_alone(tmp_path):
    voice, helper = Voice(), Helper("far", HOST_S / 2)
    lock = asyncio.Lock()
    where = team(helper)

    async def go():
        async with zsvc.gpu_turn(lock):
            return await where.synthesize(voice, "Hello.", "en", "ref.wav", SynthParams(tmp_path / "a.wav"), lock)

    run(go())
    assert (tmp_path / "a.wav").read_text(encoding="utf-8") == "far:Hello."
    assert voice.calls == []


def test_a_waiting_job_hears_when_the_width_changes(tmp_path):
    where, heard = team(Helper("far", HOST_S)), []
    where.listeners.add(lambda: heard.append(where.width(Voice(), "en")))

    async def go():
        where.receivers[0].connected = False
        where.changed()
        where.receivers[0].connected = True
        where.changed()

    run(go())
    assert heard == [1, 3]


@pytest.mark.parametrize("written", [True, False])
def test_a_clip_goes_out_with_its_transcript_or_not_at_all(tmp_path, monkeypatch, written):
    clip = tmp_path / "reference.wav"
    clip.write_bytes(b"clip")
    asked = []

    async def inspect(ref, detect=True):
        asked.append(ref)
        await asyncio.sleep(3)
        if written:
            st = clip.stat()
            side = {"sig": [st.st_mtime_ns, st.st_size], "text": "hi"}
            (tmp_path / "reference.omnivoice.json").write_text(json.dumps(side), encoding="utf-8")

    monkeypatch.setattr(OMNIVOICE, "inspect", inspect)
    voice = Voice()
    voice.transcript = True

    async def go():
        where = lanes.Lanes()
        block = lanes.Block(0, voice, "Hello.", "en", str(clip), SynthParams(tmp_path / "a.wav"), None)
        both = await asyncio.gather(*(where.transcript(block, clip) for _ in range(2)), return_exceptions=True)
        if written:
            await where.transcript(block, clip)
        else:
            with pytest.raises(lanes.Refused):
                await where.transcript(block, clip)
        return both

    both = run(go())
    assert asked == [str(clip)]
    assert [type(x) for x in both] == ([type(None)] * 2 if written else [lanes.Refused] * 2)


@pytest.mark.parametrize("seed", [*range(150), 512, 954])
def test_whatever_happens_every_block_is_there_once_and_in_time(tmp_path, seed):
    """Lanes of any speed that change it, fail, hang, leave and come back."""
    chance = random.Random(seed)
    voice, said = Voice(cpu=chance.random() < 0.3), texts(chance.randint(1, 40))
    helpers = [
        Helper(f"far{i}", HOST_S * 10 ** chance.uniform(-1, 1), card=chance.random() < 0.7)
        for i in range(chance.randint(1, 3))
    ]
    voice.cpu = voice.cpu and not any(h.card for h in helpers)
    for h in helpers:

        def dies(text, h=h):
            if chance.random() < 0.05:
                h.work *= chance.choice([0.2, 5.0])
            roll = chance.random()
            if roll < 0.04:
                return 10_000.0, ConnectionError("hung")
            return (chance.uniform(0, 5), chance.choice([Lost(), OSError("full")])) if roll < 0.12 else None

        h.dies = dies
    where = team(*helpers)

    async def go():
        async def comes_and_goes():
            while True:
                await asyncio.sleep(chance.uniform(1, 30))
                h = chance.choice(helpers)
                h.connected = not h.connected
                where.changed()

        weather = asyncio.ensure_future(comes_and_goes())
        try:
            return await read(where, voice, said, tmp_path)
        finally:
            weather.cancel()

    who, _, took = run(go())
    assert len(who) == len(said)
    longest = max(size(s) for s in said) * HOST_S
    assert took <= alone(said) + 2 * longest
    assert voice.most_at_work == 1


class Far(Helper):
    """A computer behind a slow link that takes blocks ahead, makes them one after another and goes on with them while
    the connection is broken."""

    WAY_S = 1.5  # there, and as long back

    def __init__(self, work, takes=40):
        super().__init__("far", work)
        self.takes, self.turn, self.work_s, self.breaks = takes, asyncio.Lock(), 0.0, asyncio.Event()
        self.breaks.set()

    async def make(self, attempt):
        ahead, given = attempt.queued, now()
        try:
            await asyncio.sleep(self.WAY_S)
            async with self.turn:
                self.calls.append(attempt.block.text)
                took = size(attempt.block.text) * self.work
                await asyncio.sleep(took)
                self.work_s += took
            await asyncio.sleep(self.WAY_S)
            await self.breaks.wait()
        except asyncio.CancelledError:
            self.cancelled.append(attempt.block.text)
            raise
        write(attempt.out, f"far:{attempt.block.text}")
        if ahead:
            self.learn(attempt.block, took if attempt.queued else max(took, attempt.ran()))
        else:
            self.learn(attempt.block, attempt.ran())
            self.way(attempt.ran(), took)
        assert now() - given >= took
        return attempt.out


async def ask_all(where, voice, said, tmp_path, urgent=()):
    """As ``Ahead`` asks: ``width`` blocks and the deeper ones."""
    ready, running, began = {}, set(), now()

    async def one(i):
        params = SynthParams(tmp_path / f"s{i}.wav")
        await where.synthesize(voice, said[i], "en", "ref.wav", params, urgent=i in urgent)
        ready[i] = now() - began

    left = list(range(len(said)))
    while left or running:
        while left and len(running) < where.width(voice, "en") + where.deeper(voice):
            running.add(asyncio.ensure_future(one(left.pop(0))))
        done, running = await asyncio.wait(running, return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            task.result()
    made = [(tmp_path / f"s{i}.wav").read_text(encoding="utf-8").partition(":") for i in range(len(said))]
    assert [text for _, _, text in made] == said
    return [who for who, _, _ in made], ready, now() - began


@pytest.mark.parametrize(("takes", "least"), [(40, 0.9), (0, 0.0)])
def test_a_receiver_behind_a_slow_link_does_not_stand_idle(tmp_path, takes, least):
    async def go():
        far = Far(HOST_S / 5, takes)
        _, _, took = await ask_all(team(far), Voice(cpu=True), texts(200), tmp_path)
        assert not far.queue
        return far.work_s / took

    share = run(go())
    assert share >= least
    if not takes:
        assert share < 0.4


def test_a_near_receiver_gets_one_block_at_a_time(tmp_path):
    async def go():
        far = Far(HOST_S / 5)
        far.WAY_S = 0.005
        where = team(far)
        deepest = []
        far.freed = lambda: deepest.append(len(far.queue))
        await ask_all(where, Voice(), texts(40), tmp_path)
        assert max(deepest) == 0
        where.behind.add(lambda: True)
        await ask_all(where, Voice(), texts(40), tmp_path)
        assert max(deepest) > 5, "the host keeps it waiting"

    run(go())


def test_the_host_takes_back_what_it_would_have_sooner(tmp_path):
    async def go():
        far, voice = Far(HOST_S), Voice()
        who, _, took = await ask_all(team(far), voice, said := texts(60), tmp_path)
        assert 20 <= who.count("this computer" if "this computer" in who else "host") <= 40
        assert took < 0.65 * alone(said)
        return far

    run(go())


def test_a_block_the_work_waits_for_goes_before_those_handed_over(tmp_path):
    async def go():
        far, voice = Far(HOST_S), Voice(cpu=True)
        where = team(far)
        await ask_all(where, voice, texts(6), tmp_path)
        many = [
            asyncio.ensure_future(where.synthesize(voice, s, "en", "ref.wav", SynthParams(tmp_path / f"m{i}.wav")))
            for i, s in enumerate(texts(20))
        ]
        await asyncio.sleep(8)
        assert len(far.queue) > 10
        began = now()
        await where.synthesize(voice, "Once more.", "en", "ref.wav", SynthParams(tmp_path / "u.wav"), urgent=True)
        assert now() - began < 20
        await asyncio.gather(*many)
        assert len(set(far.calls[6:])) >= 20

    run(go())


@pytest.mark.parametrize("away", [30.0, 5000.0])
def test_a_break_does_not_take_the_blocks_handed_over(tmp_path, away):
    async def go():
        far, voice = Far(HOST_S / 5), Voice(cpu=True, work=HOST_S * 4)
        where = team(far)

        async def breaks():
            await asyncio.sleep(60)
            far.connected = False
            far.breaks.clear()
            where.changed()
            await asyncio.sleep(min(away, 120.0))
            if away > 120:
                for a in [far.attempt, *far.queue]:
                    a.task.get_loop().call_soon(a.task.cancel)
                return
            far.connected = True
            far.breaks.set()
            where.changed()

        cut_off = asyncio.ensure_future(breaks())
        who, _, _ = await ask_all(where, voice, texts(80), tmp_path)
        await cut_off
        assert len(far.calls) <= len(set(far.calls)) + 1  # one the host had begun meanwhile
        assert not far.queue
        return who.count("far")

    made = run(go())
    assert made > 70 if away < 120 else made < 70


def test_stopping_the_work_stops_what_was_handed_over(tmp_path):
    async def go():
        far, voice = Far(HOST_S), Voice(cpu=True)
        where = team(far)
        work = asyncio.ensure_future(ask_all(where, voice, texts(60), tmp_path))
        await asyncio.sleep(60)
        assert far.queue
        for task in asyncio.all_tasks() - {work, asyncio.current_task()}:
            if task.get_coro().__name__ == "one":
                task.cancel()
        work.cancel()
        await asyncio.sleep(1)
        assert not far.queue
        assert far.attempt is None

    run(go())
