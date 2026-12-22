"""A TCP proxy between a host and a receiver that makes the network bad on purpose, driven from stdin.

    python tools/receivers/proxy.py --listen 7900 --to 192.168.0.159:7862 --delay-ms 150

Lines on stdin: `delay <ms>` one way, `rate <KB/s>` (0 for no limit), `freeze` (nothing passes and nothing is closed, as with
a pulled cable), `thaw`, `cut` (every connection is closed). A new connection while frozen is accepted and stays silent.
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import sys
import threading

CHUNK = 16 * 1024


class Proxy:
    def __init__(self, target: tuple[str, int], delay_ms: float, rate_kb: float) -> None:
        self.target = target
        self.delay = delay_ms / 1000
        self.rate = rate_kb * 1024
        self.open = asyncio.Event()
        self.open.set()
        self.tasks: set[asyncio.Task[None]] = set()
        self.passed = [0, 0]

    async def serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        task = asyncio.current_task()
        assert task
        self.tasks.add(task)
        out: asyncio.StreamWriter | None = None
        try:
            await self.open.wait()
            back, out = await asyncio.open_connection(*self.target)
            async with asyncio.TaskGroup() as both:
                both.create_task(self.pipe(reader, out, 0))
                both.create_task(self.pipe(back, writer, 1))
        except* (OSError, asyncio.CancelledError):
            pass
        finally:
            self.tasks.discard(task)
            for end in (writer, out):
                if end is not None:
                    end.transport.abort() if not end.is_closing() else None

    async def pipe(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, way: int) -> None:
        loop = asyncio.get_running_loop()
        waiting: asyncio.Queue[tuple[float, bytes]] = asyncio.Queue(256)

        async def deliver() -> None:
            while True:
                due, data = await waiting.get()
                await asyncio.sleep(max(0.0, due - loop.time()))
                await self.open.wait()
                if not data:
                    with contextlib.suppress(OSError):
                        writer.write_eof()
                    return
                if self.rate:
                    await asyncio.sleep(len(data) / self.rate)
                writer.write(data)
                await writer.drain()
                self.passed[way] += len(data)

        async with asyncio.TaskGroup() as both:
            both.create_task(deliver())
            data = b"-"
            while data:
                data = await reader.read(CHUNK)
                await waiting.put((loop.time() + self.delay, data))

    def command(self, line: str) -> None:
        match line.split():
            case ["delay", ms]:
                self.delay = float(ms) / 1000
            case ["rate", kb]:
                self.rate = float(kb) * 1024
            case ["freeze"]:
                self.open.clear()
            case ["thaw"]:
                self.open.set()
            case ["cut"]:
                for task in list(self.tasks):
                    task.cancel()
            case ["passed"]:
                pass
            case _:
                print(f"unknown: {line.strip()}", flush=True)
                return
        print(f"ok {line.strip()} {self.passed[0]} {self.passed[1]}", flush=True)


async def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--listen", type=int, required=True)
    parser.add_argument("--to", required=True)
    parser.add_argument("--delay-ms", type=float, default=0)
    parser.add_argument("--rate-kb", type=float, default=0)
    args = parser.parse_args()
    host, _, port = args.to.rpartition(":")
    proxy = Proxy((host, int(port)), args.delay_ms, args.rate_kb)
    server = await asyncio.start_server(proxy.serve, "127.0.0.1", args.listen)
    loop = asyncio.get_running_loop()
    done = asyncio.Event()

    def read() -> None:
        for line in sys.stdin:
            loop.call_soon_threadsafe(proxy.command, line)
        loop.call_soon_threadsafe(done.set)

    threading.Thread(target=read, daemon=True).start()
    print("ready", flush=True)
    await done.wait()
    server.close()


if __name__ == "__main__":
    asyncio.run(main())
