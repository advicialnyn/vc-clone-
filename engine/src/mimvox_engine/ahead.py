from __future__ import annotations

import asyncio
import itertools
from collections import deque
from collections.abc import AsyncIterator, Callable, Coroutine
from types import TracebackType
from typing import Any, Self

from .lanes import LANES

MADE_AHEAD = 20  # made blocks that may wait beside those at a receiver: a pause drops them
BEHIND = 3  # made blocks waiting in a row: the converter does not keep up


class Ahead[T]:
    """Blocks of speech made up to ``width()`` at once and used in the order they were asked for. One task asks inside
    ``async with``, another iterates; the first block that fails ends both, and leaving stops the blocks still made."""

    def __init__(
        self,
        width: Callable[[], int],
        converts: Callable[[T], bool] | None = None,
        deeper: Callable[[], int] = lambda: 0,
    ) -> None:
        self._width = width
        self._deeper = deeper  # blocks more that lie ready at a receiver
        self._converts = converts  # whether this computer still has to convert a made block when it is used
        self._blocks: deque[asyncio.Task[T]] = deque()  # asked for and not used yet
        self._all_asked = False
        self._changed = asyncio.Event()

    async def ask(self, block: Coroutine[Any, Any, T]) -> None:
        """Returns once there is room for the next one."""
        task = asyncio.ensure_future(block)
        task.add_done_callback(lambda _: self._changed.set())
        self._blocks.append(task)
        await self._until(self._room)

    def _room(self) -> bool:
        width, deeper = self._width(), self._deeper()
        most = 3 * width + deeper + min(deeper, MADE_AHEAD)
        return sum(not b.done() for b in self._blocks) < width + deeper and len(self._blocks) < most

    def _behind(self) -> bool:
        assert self._converts is not None
        first = list(itertools.islice(self._blocks, BEHIND))
        made = [b for b in first if b.done() and not b.cancelled() and b.exception() is None]
        return len(made) == BEHIND and all(self._converts(b.result()) for b in made)

    async def _until(self, met: Callable[[], bool]) -> None:
        while True:
            for b in self._blocks:
                if b.done():
                    b.result()
            if met():
                return
            self._changed.clear()
            await self._changed.wait()

    async def __aiter__(self) -> AsyncIterator[T]:
        while True:
            await self._until(lambda: self._blocks[0].done() if self._blocks else self._all_asked)
            if not self._blocks:
                return
            block = self._blocks.popleft()
            self._changed.set()
            yield block.result()

    async def __aenter__(self) -> Self:
        LANES.listeners.add(self._changed.set)
        if self._converts is not None:
            LANES.behind.add(self._behind)
        return self

    async def __aexit__(self, kind: type[BaseException] | None, _exc: object, _tb: TracebackType | None) -> None:
        try:
            if kind is None:
                self._all_asked = True
                self._changed.set()
                await self._until(lambda: all(b.done() for b in self._blocks))
        finally:
            LANES.listeners.discard(self._changed.set)
            LANES.behind.discard(self._behind)
            for b in self._blocks:
                b.cancel()
            await asyncio.gather(*self._blocks, return_exceptions=True)
            LANES.work_over()
