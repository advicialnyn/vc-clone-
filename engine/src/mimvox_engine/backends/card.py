"""A voice model whose worker moves to the processor when the graphics card has no room, and back once it has."""

from __future__ import annotations

import asyncio
import contextlib
import functools
import logging
import math
import time
from collections.abc import AsyncIterator, Awaitable, Callable
from typing import Any, Concatenate

from .. import aio, gpu_fallback, workerproc
from ..workerproc import WorkerClient
from . import TtsBackend

log = logging.getLogger("mimvox.card")

AGAIN_S = 300.0
SOON_S = 60.0  # for a new job where the system does not tell how much of the card is free
GROWN = 0.05  # of the card: less than that comes and goes with the desktop


def works[**P, R](use: Callable[Concatenate[Any, P], Awaitable[R]]) -> Callable[Concatenate[Any, P], Awaitable[R]]:
    """Every use of the worker is one of these: the worker changes its device only while none is under way, so one must
    not call another of the same model."""

    @functools.wraps(use)
    async def run(self: CardBackend, *args: P.args, **kwargs: P.kwargs) -> R:
        async with self.at_work():
            return await use(self, *args, **kwargs)

    return run


class CardBackend(TtsBackend):
    _status: str

    def __init__(self) -> None:
        self._client: WorkerClient | None = None
        self._cpu = False
        self._fell_at = 0.0
        self._free: float | None = None  # GB of the card, when the model had no room
        self._new_job = False
        self._at_work = 0
        self._entry = asyncio.Lock()
        self._quiet = asyncio.Event()
        self._quiet.set()

    def new_job(self) -> None:
        self._new_job = self._cpu

    def card_given_back(self) -> None:
        self._fell_at = -math.inf

    async def try_card_again(self) -> None:
        if self._cpu and self._client is not None:
            await self._client.stop()
            self._client, self._cpu = None, False
            self._moved()

    def _moved(self) -> None:
        """The worker is gone, and the next one runs on the other device."""

    async def _to_processor(self, client: WorkerClient) -> None:
        """Two requests at once may both find no room; the second one joins the first on the processor."""
        await client.stop()
        free, _ = await aio.run_io(_card_memory)
        if self._client is client:
            self._client, self._cpu = None, True
            self._fell_at, self._free = time.monotonic(), free
            self._moved()

    @contextlib.asynccontextmanager
    async def at_work(self) -> AsyncIterator[None]:
        async with self._entry:
            if self._due():
                await self._quiet.wait()
                if self._due():  # a training may have begun meanwhile
                    await self._go_back()
            self._at_work += 1
            self._quiet.clear()
        try:
            yield
        finally:
            self._at_work -= 1
            if not self._at_work:
                self._quiet.set()

    async def look_at_card(self) -> None:
        if self._due() and not self._at_work and not self._entry.locked():
            async with self._entry:
                await self._go_back()

    def _due(self) -> bool:
        if not self._cpu or self._status == "paused" or gpu_fallback.on_cpu(gpu_fallback.SPEECH):
            return False
        return self._new_job or time.monotonic() - self._fell_at >= AGAIN_S

    async def _go_back(self) -> None:
        self._new_job = False
        if await self._may_have_room():
            log.info("%s: trying the graphics card again", self.label)
            await self.try_card_again()

    async def _may_have_room(self) -> bool:
        since = time.monotonic() - self._fell_at
        if since >= AGAIN_S:
            return True
        free, total = await aio.run_io(_card_memory)
        if free is None or total is None or self._free is None:
            return since >= SOON_S
        return free - self._free >= GROWN * total


def _card_memory() -> tuple[float | None, float | None]:
    return workerproc.gpu_memory() if workerproc.GPU_FIGURES else (None, None)
