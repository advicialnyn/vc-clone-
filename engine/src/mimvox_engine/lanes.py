"""Where a block of speech is made: on this computer's models or on a receiver's (docs/protocol/11-receivers.md)."""

from __future__ import annotations

import asyncio
import contextlib
import contextvars
import dataclasses
import itertools
import logging
import math
from collections import deque
from collections.abc import Callable
from pathlib import Path

from . import aio, backends, reflang, rvc, zsvc
from .backends import SynthParams, TtsBackend
from .backends.omnivoice import OMNIVOICE, reference_for
from .registry import EngineError

log = logging.getLogger("mimvox.lanes")

REST_S, LONGEST_REST_S = 30.0, 600.0
SETTLE_S = 0.1  # a caller asks for its next block within this time of getting one
DUE = 1.1  # times the expected work: from then on a lane with nothing else to do makes the block too
LATE = 1.5  # ... and from then on it goes before the blocks not begun yet
SHORTEST_WORK_S = 0.5
TICK_S = 0.001  # a timer may fire a rounding error early
FIXED_CHARS = 60  # the part of the work that does not grow with the text, in characters
CHARS_A_SECOND = 15.0  # of speech
CPU_TIMES = 10.0  # how much slower than a card a processor is taken to be until it is measured
FORGET_S = 600.0
MEASURES = 3  # one block may have been held up by other work
TRIAL_PAUSE = 10.0  # times the length of a trial that did not help
AHEAD_S = 120.0  # of work handed over ahead
FAR = 0.05  # the part of a block's time that goes to the way there and back, from which work is handed over ahead
USUAL_SIZE = 200 + FIXED_CHARS

Kind = tuple[str, str, bool]  # what a speed is measured of: OmniVoice makes the first block in fewer steps


class Refused(Exception):
    """The lane cannot make this block and is well otherwise."""


class Busy(Exception):
    """The receiver works for somebody else now."""


class Block:
    def __init__(
        self,
        seq: int,
        backend: TtsBackend,
        text: str,
        lang: str,
        reference: str,
        params: SynthParams,
        turn: asyncio.Lock | None,
        conversion: rvc.Conversion | None = None,
    ) -> None:
        self.seq, self.backend, self.text, self.lang = seq, backend, text, lang
        self.reference, self.params, self.turn, self.conversion = reference, params, turn, conversion
        self.kind: Kind = (backend.name, params.quality, params.first)
        self.size = len(text) + FIXED_CHARS
        self.done: asyncio.Future[Path] = asyncio.get_running_loop().create_future()
        self.context = contextvars.copy_context()  # the client's language, for the sentences of errors
        self.alone = False  # asked for while no other was there
        self.attempts: list[Attempt] = []
        self.queued: Attempt | None = None  # handed over ahead to a lane that is still busy with another block
        self.tried = itertools.count(1)
        self.refused: set[Lane] = set()
        self.lost_by: set[Lane] = set()
        self.error: Exception | None = None

    def clip(self) -> Path:
        """The clip that speaks: the choice every backend makes for itself."""
        if self.backend.name == "holos":
            return reference_for(self.reference, "uk")
        return Path(self.reference) if self.params.reference_text else reference_for(self.reference, self.lang)


class Attempt:
    def __init__(self, block: Block, lane: Lane, expected: float, trial: bool = False) -> None:
        self.block, self.lane = block, lane
        self.trial = trial  # only to measure the lane: the block still waits for another one
        self.race = False  # a trial that is finished even after the work, as the next one would lose just the same
        self.expected = max(expected, SHORTEST_WORK_S)
        self.measured = lane.measured(block.kind)
        self.unknown = lane.speed(block.kind) is None
        self.cold = False  # something is prepared first: its time says nothing about the lane's speed
        self.lost = False
        self.queued = False
        self.converted = False  # it has the sound of the trained voice already
        self.task: asyncio.Task[Path] | None = None
        out = Path(block.params.out_path)
        self.out = out.with_name(f"{out.stem}.{block.seq}-{next(block.tried)}{out.suffix}")
        self.began = _now()

    def ran(self) -> float:
        return _now() - self.began

    def past(self, times: float) -> bool:
        return self.ran() + TICK_S >= times * self.expected

    def late(self) -> bool:
        return self.past(LATE)

    def left(self) -> float:
        """Seconds until it should be done; a lane not measured yet is not waited for."""
        return self.due() if self.measured and not self.trial else math.inf

    def due(self) -> float:
        """As ``left``, by what is assumed of a lane not measured yet. A late one is taken to need as long again as it
        has run."""
        if self.cold and not self.measured:
            return math.inf
        return self.ran() if self.late() else max(self.expected - self.ran(), 0.1 * self.expected)

    def helped_by(self, seconds: float) -> bool:
        """A free lane that needs ``seconds`` would be done sooner."""
        return self.past(DUE) or seconds <= self.left()

    def next_look(self) -> float:
        if self.late():
            return self.began + LATE * self.ran()
        return self.began + (LATE if self.past(DUE) else DUE) * self.expected


class Lane:
    """Makes one block at a time."""

    label = "?"

    def __init__(self) -> None:
        self.attempt: Attempt | None = None
        self.queue: deque[Attempt] = deque()  # handed over ahead, in the order they are made
        self.takes = 0  # how many it can be handed over ahead
        self._ways: tuple[tuple[float, ...], float] = ((), 0.0)
        self.idle_since = 0.0
        self.made_at = 0.0
        self.rests_until = 0.0
        self._rest = REST_S
        self._losses = 0  # broken connections since it last finished a block
        self._speeds: dict[Kind, tuple[tuple[float, ...], float, bool]] = {}
        self.trial_at: dict[Kind, float] = {}
        self.race_at: dict[Kind, float] = {}
        self._raced: dict[Kind, float] = {}  # when the measure was made that the latest race began with

    def usable(self, backend: TtsBackend) -> bool:
        raise NotImplementedError

    def on_card(self, backend: TtsBackend) -> bool:
        raise NotImplementedError

    async def make(self, attempt: Attempt) -> Path:
        """Raises :class:`Refused`, :class:`Busy`, or anything else for a failure of the lane."""
        raise NotImplementedError

    def drop(self, attempt: Attempt) -> None:
        """Another lane was first. The block is finished all the same where that loads the model or tells the speed."""
        attempt.lost = True
        if attempt.cold or attempt.unknown or attempt.trial:
            return
        assert attempt.task is not None
        attempt.task.cancel()

    def way(self, ran: float, worked: float) -> None:
        """What part of a block's time the lane did not work."""
        before = self._ways[0] if _now() - self._ways[1] < FORGET_S else ()
        self._ways = ((*before, 1 - worked / ran)[-MEASURES:] if ran > 0 else before, _now())

    def far(self) -> bool:
        ways, at = self._ways
        return len(ways) == MEASURES and _now() - at < FORGET_S and sorted(ways)[(len(ways) - 1) // 2] > FAR

    def freed(self) -> None:
        """Its block ended, one way or another."""

    def work_over(self) -> None:
        """No block is asked for any more."""

    def resting(self) -> bool:
        return _now() < self.rests_until

    def failed(self, longer: bool = True) -> None:
        self.rests_until = _now() + self._rest
        if longer:
            self._rest = min(2 * self._rest, LONGEST_REST_S)

    def lost(self) -> None:
        """One break is short as a rule, and until it is over the lane is not usable anyway."""
        self._losses += 1
        if self._losses > 1:
            self.failed()

    def worked(self) -> None:
        self._losses = 0
        self.made_at, self.rests_until, self._rest = _now(), 0.0, REST_S

    def speed(self, kind: Kind) -> float | None:
        """Seconds of work for a character, or the least it can be while no block was finished; None when unknown."""
        found = self._speeds.get(kind)
        if not found or _now() - found[1] >= FORGET_S:
            return None
        return sorted(found[0])[(len(found[0]) - 1) // 2]

    def measured(self, kind: Kind) -> bool:
        return self.speed(kind) is not None and self._speeds[kind][2]

    def pace(self, backend: TtsBackend) -> float | None:
        """The speed at the kind of block of ``backend`` measured last."""
        kinds = [k for k in self._speeds if k[0] == backend.name and self.measured(k)]
        return self.speed(max(kinds, key=lambda k: self._speeds[k][1])) if kinds else None

    def learn(self, block: Block, seconds: float) -> None:
        before = self._speeds[block.kind][0] if self.measured(block.kind) else ()
        self._speeds[block.kind] = ((*before, seconds / block.size)[-MEASURES:], _now(), True)

    def at_least(self, block: Block, seconds: float) -> None:
        known = self.speed(block.kind) or 0.0
        if seconds / block.size > known:
            self._speeds[block.kind] = ((seconds / block.size,), _now(), self.measured(block.kind))

    def unsure(self, kind: Kind) -> bool:
        """Its first blocks after a load are slow, and so are those beside other work."""
        if not self.measured(kind) or self._raced.get(kind) == self._speeds[kind][1]:
            return False
        measures = self._speeds[kind][0]
        return len(measures) < MEASURES or measures[-1] < 0.9 * sorted(measures)[MEASURES // 2]

    def raced(self, kind: Kind, pause: float) -> None:
        self.race_at[kind] = _now() + pause
        if self.measured(kind):
            self._raced[kind] = self._speeds[kind][1]

    def tried(self, kind: Kind, seconds: float) -> None:
        """A trial ended; the next one is at once only while there are few measures."""
        if not self.measured(kind) or len(self._speeds[kind][0]) == MEASURES:
            self.trial_at[kind] = _now() + TRIAL_PAUSE * seconds


class Host(Lane):
    label = "this computer"

    def __init__(self) -> None:
        super().__init__()
        self.loading: asyncio.Task[None] | None = None
        self._model: TtsBackend | None = None  # the one that is loading

    def usable(self, backend: TtsBackend) -> bool:
        return True

    def on_card(self, backend: TtsBackend) -> bool:
        return not backend.on_cpu()

    def drop(self, attempt: Attempt) -> None:
        attempt.lost = True
        if attempt.race and not attempt.cold and attempt.block.turn is None:
            return
        assert attempt.task is not None
        attempt.task.cancel()

    def stop_measuring(self) -> asyncio.Task[Path] | None:
        """Ends a block that nobody waits for."""
        task = self.attempt.task if self.attempt is not None and self.attempt.lost else None
        if task is not None:
            task.cancel()
        return task

    async def make(self, attempt: Attempt) -> Path:
        block = attempt.block
        attempt.cold = True
        if not block.backend.loaded():
            loading = self._begin_loading(block)
            try:
                await asyncio.wait({loading})
            except asyncio.CancelledError:
                if not attempt.lost:  # else the next block wants the model
                    loading.cancel()
                raise
            loading.result()
        async with zsvc.gpu_turn(block.turn):
            attempt.cold, attempt.began = False, _now()
            params = dataclasses.replace(block.params, out_path=attempt.out)
            made = await block.backend.synthesize(block.text, block.lang, block.reference, params)
        self.learn(block, attempt.ran())
        return Path(made)

    def _begin_loading(self, block: Block) -> asyncio.Task[None]:
        if self.loading is not None and self._model is block.backend:
            return self.loading
        if self.loading is not None:
            self.loading.cancel()  # the user went on to another model
        self.loading, self._model = aio.spawn(self._load(block), name="lane-load"), block.backend
        self.loading.add_done_callback(self._loaded)
        return self.loading

    def _loaded(self, task: asyncio.Task[None]) -> None:
        if self.loading is task:
            self.loading = None

    async def stop_loading(self) -> None:
        """A model whose block was made elsewhere may still be loading, or at that block, after the work."""
        if (measuring := self.stop_measuring()) is not None:
            await asyncio.wait({measuring})
        if (loading := self.loading) is not None:
            loading.cancel()
            await asyncio.wait({loading})
            self._loaded(loading)

    @staticmethod
    async def _load(block: Block) -> None:
        async with zsvc.gpu_turn(block.turn):
            await block.backend.prepare()


class Lanes:
    """Everything runs on the engine's loop, so the state needs no locks."""

    def __init__(self) -> None:
        self.host = Host()
        self.receivers: list[Lane] = []  # those turned on, connected or not
        self.listeners: set[Callable[[], None]] = set()  # called on the loop when a width may have changed
        self.behind: set[Callable[[], bool]] = set()  # each says whether made blocks wait for this computer's converter
        self._open: list[Block] = []  # in the order they were asked for
        self._seq = itertools.count()
        self._asked = 0.0  # when the latest block was
        self._timer: asyncio.TimerHandle | None = None
        self._transcripts: dict[Path, asyncio.Task[None]] = {}
        self._untold: dict[tuple | None, float] = {}  # clips nothing could be written down of, and when that was

    def width(self, backend: TtsBackend, lang: str) -> int:
        """How many blocks to ask for at once: one more than the lanes, so that none stands idle while the last block
        asked for waits for the fastest. 1 without a usable receiver."""
        there = self._there(backend)
        if not there:
            return 1
        return len(there) + (self._host_helps(backend, there) and not self.host.resting()) + 1

    def deeper(self, backend: TtsBackend) -> int:
        """How many blocks more to ask for, to be handed over ahead."""
        return sum(self._ahead(lane, backend) for lane in self._there(backend))

    def _ahead(self, lane: Lane, backend: TtsBackend) -> int:
        """A lane that is far away would stand idle between two blocks. Where the converter falls behind, it is this
        computer that would keep the lane waiting."""
        pace = lane.pace(backend) if lane.takes else None
        if pace is None or not (lane.far() or any(behind() for behind in self.behind)):
            return 0
        sizes = [b.size for b in self._open] or [USUAL_SIZE]
        return max(1, min(lane.takes, int(AHEAD_S * len(sizes) / (pace * sum(sizes)))))

    async def synthesize(
        self,
        backend: TtsBackend,
        text: str,
        lang: str,
        reference: str,
        params: SynthParams,
        turn: asyncio.Lock | None = None,
        urgent: bool = False,
        conversion: rvc.Conversion | None = None,
    ) -> str:
        """As ``TtsBackend.synthesize``. ``turn``: the converter's lock, taken around a block on this computer's own
        models. ``urgent``: the work waits for this block, so it goes before those handed over. ``conversion``: what the
        block still needs; a receiver may do it too and it is then ``done``. Cancelling the caller's task cancels the
        block on every lane."""
        if not self.receivers:
            async with zsvc.gpu_turn(turn):
                loaded, began = backend.loaded(), _now()
                made = await backend.synthesize(text, lang, reference, params)
            if loaded:  # known already when a receiver joins
                self.host.learn(Block(-1, backend, text, lang, reference, params, None), _now() - began)
            return made
        await backend.look_at_card()
        block = Block(next(self._seq), backend, text, (lang or "").lower(), reference, params, turn, conversion)
        block.alone = not self._open
        if urgent:
            self._open.insert(0, block)
            for lane in self.receivers:
                self.take_back(lane)
        else:
            self._open.append(block)
        self._asked = _now()
        self._schedule()
        try:
            made = await block.done
            await aio.run_io(made.replace, params.out_path)
            return str(params.out_path)
        except asyncio.CancelledError:
            here = {a.task for a in block.attempts if a.task is not None and a.lane is self.host}
            for a in block.attempts:
                if a.task is not None:
                    a.task.cancel()
            if here:
                await asyncio.wait(here)
            raise
        finally:
            self._open.remove(block)
            if block.queued is not None:
                self._withdraw(block.queued)
            if not self._open:
                self._stop_measuring()
                self.work_over()
            self._schedule()

    def work_over(self) -> None:
        """Made blocks that wait for the converter are work too, although none is asked for meanwhile."""
        if not self._open and not self.behind:
            for lane in self.receivers:
                lane.work_over()

    def _stop_measuring(self) -> None:
        """The work is over, so no lane goes on only to be measured."""
        for lane in self.receivers:
            a = lane.attempt
            if a is not None and a.lost and not a.cold and not a.race and a.task is not None:
                a.task.cancel()

    async def stop_loading(self) -> None:
        await self.host.stop_loading()

    def changed(self) -> None:
        """A receiver came, went or changed its state."""
        for listener in list(self.listeners):
            listener()
        self._schedule()

    def _there(self, backend: TtsBackend) -> list[Lane]:
        return [lane for lane in self.receivers if lane.usable(backend) and not lane.resting()]

    def _host_helps(self, backend: TtsBackend, there: list[Lane]) -> bool:
        """Not while blocks wait for its converter, which its own speech would only hold up. Nor where it would load a
        model onto the processor that a receiver runs on a card, unless it is known to be as quick there."""
        if there and any(behind() for behind in self.behind):
            return False
        cards = [lane for lane in there if lane.on_card(backend)]
        if self.host.on_card(backend) or not cards:
            return True
        here, theirs = self.host.pace(backend), [lane.pace(backend) for lane in cards]
        return here is not None and any(pace is None or here <= pace for pace in theirs)

    def _candidates(self, block: Block) -> list[Lane]:
        there = [lane for lane in self._there(block.backend) if lane not in block.refused]
        if self.host in block.refused:
            return there
        helps = self._host_helps(block.backend, there) and not self.host.resting()
        return [self.host, *there] if helps or not there else there

    def _cost(self, lane: Lane, block: Block) -> float:
        """Seconds ``lane`` should need. One not measured yet is taken to be as fast as the best of its sort: were it
        slow, the block is made on a faster lane too once it is late."""
        known = lane.speed(block.kind)
        if not lane.measured(block.kind):
            card = lane.on_card(block.backend)
            alike = [o for o in (self.host, *self.receivers) if o.on_card(block.backend) == card]
            measured = [o.speed(block.kind) or 0.0 for o in alike if o.measured(block.kind)]
            usual = 1.0 / (CHARS_A_SECOND * (backends.speed(block.backend) or 1.0))
            known = max(known or 0.0, min(measured) if measured else usual if card else usual * CPU_TIMES)
        return known * block.size

    def _schedule(self) -> None:
        if self._timer is not None:
            self._timer.cancel()
            self._timer = None
        self._overtake()
        waiting: list[Block] = []
        free_in = {o: o.attempt.due() if o.attempt is not None else 0.0 for o in (self.host, *self.receivers)}
        for block in self._open:
            relied_on = [a for a in block.attempts if not a.trial]
            if block.done.done() or not all(a.late() for a in relied_on):
                continue
            at_it = [a.lane for a in block.attempts]
            able = self._candidates(block)
            if block.queued is not None and block.queued.lane not in able:
                able.append(block.queued.lane)  # its connection broke; it goes on with what it has
            ends = {o: free_in[o] + self._cost(o, block) for o in able if o not in at_it}
            if not ends:
                if not at_it:
                    block.done.set_exception(block.error or EngineError("internal", "no lane can make this block"))
                continue
            best = min(ends, key=lambda o: (ends[o], not o.measured(block.kind)))
            if relied_on and ends[best] >= min(a.left() for a in relied_on):
                continue
            if best.attempt is None:
                if block.queued is not None:
                    self._withdraw(block.queued)
                self._start(best, block)
            elif not relied_on:
                waiting.append(block)
                room = block.queued is None and len(best.queue) < self._ahead(best, block.backend)
                if room and best.measured(block.kind):
                    self._hand_over(best, block)
            else:
                continue
            free_in[best] = ends[best]
        if waiting:
            self.host.stop_measuring()
            self._try_out(waiting)
        else:
            self._help()
            self._race()
        if self._open:
            self._look_again()

    def _overtake(self) -> None:
        """The earliest block is the one that is waited for: where a lane of unknown speed is busy with it, a lane
        that has made another one meanwhile makes it too, before any new one. So nothing is later than without lanes."""
        block = next((b for b in self._open if not b.done.done()), None)
        if block is None or not block.attempts or not all(a.unknown or a.trial for a in block.attempts):
            return
        began = max(a.began for a in block.attempts)
        at_it = [a.lane for a in block.attempts]
        on_card = any(lane.on_card(block.backend) for lane in at_it)
        for lane in self._candidates(block):
            if lane.attempt is not None or lane in at_it:
                continue
            if lane.made_at <= began and (on_card or not lane.on_card(block.backend)):
                continue
            if (len(at_it) == 1 or lane is self.host) and (lane.on_card(block.backend) or not on_card):
                self._start(lane, block)
                return

    def _try_out(self, waiting: list[Block]) -> None:
        """A free lane thought to be too slow gets the block needed last, to be measured. The block goes on waiting for
        the lane it would have had, so nothing is later for it."""
        block = next((b for b in reversed(waiting) if not b.attempts), None)
        if block is None:
            return
        for lane in self._candidates(block):
            if lane.attempt is None and _now() >= lane.trial_at.get(block.kind, 0.0):
                self._start(lane, block, trial=True)
                return

    def _help(self) -> None:
        """With nothing left to begin, a free lane makes what a slower one is still busy with."""
        for lane in (self.host, *self.receivers):
            if lane.attempt is not None or _now() < max(lane.idle_since, self._asked) + SETTLE_S:
                continue
            for block in self._open:
                at_it = [a.lane for a in block.attempts]
                if block.done.done() or not at_it or lane in at_it or (len(at_it) > 1 and lane is not self.host):
                    continue
                cost = self._cost(lane, block)
                if all(a.helped_by(cost) for a in block.attempts) and lane in self._candidates(block):
                    self._start(lane, block)
                    break

    def _race(self) -> None:
        """Of short texts, one block each, none ever waits. Now and then a free lane makes one too, to be measured; the
        first to finish is used, so nobody waits for that."""
        block = self._open[0] if len(self._open) == 1 else None
        if block is None or not block.alone or block.done.done() or len(block.attempts) != 1:
            return
        if block.attempts[0].trial or _now() < self._asked + SETTLE_S:
            return
        for lane in self._candidates(block):
            if lane.attempt is not None:
                continue
            if _now() < lane.race_at.get(block.kind, 0.0) and not lane.unsure(block.kind):
                continue
            if lane is self.host and self.host.loading is not None:
                continue
            lane.raced(block.kind, (1 + TRIAL_PAUSE) * self._cost(lane, block))
            self._start(lane, block, trial=True)
            block.attempts[-1].race = True
            return

    def _look_again(self) -> None:
        now = _now()
        moments = [
            self._asked + SETTLE_S,
            *(lane.rests_until for lane in self.receivers),
            *(at for lane in (self.host, *self.receivers) for at in lane.trial_at.values()),
            *(
                lane.attempt.next_look() if lane.attempt is not None else lane.idle_since + SETTLE_S
                for lane in (self.host, *self.receivers)
            ),
        ]
        ahead = [m for m in moments if m > now]
        if ahead:
            self._timer = asyncio.get_running_loop().call_at(max(min(ahead), now + TICK_S), self.changed)

    def _start(self, lane: Lane, block: Block, trial: bool = False) -> None:
        attempt = Attempt(block, lane, self._cost(lane, block), trial)
        lane.attempt = attempt
        block.attempts.append(attempt)
        self._run(attempt)

    def _hand_over(self, lane: Lane, block: Block) -> None:
        attempt = block.queued = Attempt(block, lane, self._cost(lane, block))
        attempt.queued = True
        lane.queue.append(attempt)
        self._run(attempt)

    def _withdraw(self, attempt: Attempt) -> None:
        attempt.lane.queue.remove(attempt)
        attempt.block.queued = None
        attempt.lost = True
        assert attempt.task is not None
        attempt.task.cancel()

    def take_back(self, lane: Lane) -> None:
        """What was handed over and has not begun is planned anew."""
        for attempt in list(lane.queue):
            self._withdraw(attempt)

    def _next(self, lane: Lane) -> None:
        """The lane has begun the next of the blocks that were handed over to it."""
        if lane.attempt is not None or not lane.queue:
            return
        attempt = lane.attempt = lane.queue.popleft()
        attempt.block.queued, attempt.queued, attempt.began = None, False, _now()
        attempt.block.attempts.append(attempt)

    def _run(self, attempt: Attempt) -> None:
        lane, block = attempt.lane, attempt.block
        attempt.task = asyncio.get_running_loop().create_task(lane.make(attempt), name="lane", context=block.context)
        attempt.task.add_done_callback(lambda task: self._ended(attempt, task))

    def _ended(self, attempt: Attempt, task: asyncio.Task[Path]) -> None:
        block, lane = attempt.block, attempt.lane
        if not attempt.queued:
            lane.attempt, lane.idle_since = None, _now()
            block.attempts.remove(attempt)
        elif attempt.lost:
            aio.spawn(aio.run_io(_remove, attempt.out), name="lane-tidy")
            return
        else:
            lane.queue.remove(attempt)
            block.queued = None
        if attempt.trial:
            lane.tried(block.kind, attempt.ran())
        lane.freed()
        rested = lane.rests_until
        if task.cancelled():
            self._next(lane)
        elif (exc := task.exception()) is not None:
            self._failed(attempt, exc)
            if lane is not self.host and not isinstance(exc, Refused):
                self.take_back(lane)
            self._next(lane)
        else:
            self._next(lane)
            lane.worked()
            if not block.done.done():
                if block.conversion is not None:
                    block.conversion.done = attempt.converted
                block.done.set_result(task.result())
                log.info(
                    "block %s %s %d chars on %s in %.2fs%s",
                    Path(block.params.out_path).stem,
                    block.backend.name,
                    len(block.text),
                    lane.label,
                    attempt.ran(),
                    f" tries {tries}" if (tries := next(block.tried) - 1) > 1 else "",
                )
                for other in block.attempts:
                    if not other.cold:
                        other.lane.at_least(block, other.ran())
                    other.lane.drop(other)
                if block.queued is not None:
                    self._withdraw(block.queued)
                if self.host.loading is not None and not self._host_helps(block.backend, self._there(block.backend)):
                    self.host.loading.cancel()
                self._schedule()
                return
        aio.spawn(aio.run_io(_remove, attempt.out), name="lane-tidy")
        if lane.rests_until != rested:
            self.changed()
        else:
            self._schedule()

    def _failed(self, attempt: Attempt, exc: BaseException) -> None:
        block, lane = attempt.block, attempt.lane
        lost = getattr(exc, "code", None) == "lost"
        if lost and lane not in block.lost_by:
            block.lost_by.add(lane)
        else:
            block.refused.add(lane)
        if attempt.lost and not isinstance(exc, Busy) and not lost:
            return  # nobody waits for it, and its folder may be gone with the job
        if lane is not self.host:
            log.warning("a block failed on %s: %s", lane.label, exc)
            if lost:
                lane.lost()
            elif not isinstance(exc, Refused):
                lane.failed(longer=not isinstance(exc, Busy))
        elif not block.done.done():
            assert isinstance(exc, Exception)
            block.error = exc
            if isinstance(exc, EngineError) and exc.code in ("bad_request", "cancelled"):
                block.done.set_exception(exc)
                for other in block.attempts:
                    other.lane.drop(other)
            else:
                lane.failed()

    async def transcript(self, block: Block, clip: Path) -> None:
        """A receiver has no Whisper: what the clip says is written down here, once, before the clip goes there."""
        if block.params.reference_text or not block.backend.transcript:
            return
        if await aio.run_io(reflang.read_sidecar, clip) is None:
            sig = await aio.run_io(zsvc.ref_sig, clip)
            if _now() - self._untold.get(sig, -FORGET_S) < FORGET_S:
                raise Refused("the voice's clip has no transcript")
            task = self._transcripts.get(clip)
            if task is None:
                task = self._transcripts[clip] = aio.spawn(self._transcribe(block, clip), name="lane-transcript")
                task.add_done_callback(lambda _task: self._transcripts.pop(clip, None))
            await asyncio.wait({task})
            if await aio.run_io(reflang.read_sidecar, clip) is None:
                self._untold[sig] = _now()
                raise Refused("the voice's clip has no transcript")

    @staticmethod
    async def _transcribe(block: Block, clip: Path) -> None:
        async with zsvc.gpu_turn(block.turn):
            await OMNIVOICE.inspect(str(clip), detect=False)


def _now() -> float:
    return asyncio.get_running_loop().time()


def _remove(path: Path) -> None:
    with contextlib.suppress(OSError):
        path.unlink(missing_ok=True)


LANES = Lanes()
