import asyncio
import collections
import contextlib
import json
import sys
import textwrap

import pytest
from mimvox_engine import backends, config, lanes, tts, workerproc, zsvc
from mimvox_engine.backends import SynthParams, clone
from mimvox_engine.workerproc import WorkerClient

WORKER = textwrap.dedent("""
    import json, sys, time
    from pathlib import Path
    root, device = Path(sys.argv[1]), sys.argv[2]
    say = lambda **m: print(json.dumps(m), flush=True)
    say(event="ready")
    for line in iter(sys.stdin.readline, ""):
        req = json.loads(line)
        if req["op"] == "quit":
            break
        if req["op"] == "cancel":
            continue
        with (root / "asked").open("a") as f:
            f.write(json.dumps([device, req["op"], req.get("text")]) + "\\n")
        if device == "cuda" and (root / "full").exists():
            say(id=req["id"], ok=False, code="no_vram", error="full")
            continue
        time.sleep(0.05)
        if req.get("out"):
            Path(req["out"]).write_text(device)
        say(id=req["id"], ok=True, result={"device": device, "out": req.get("out"), "duration_s": 1.0})
""")


class Model(clone.WorkerBackend):
    def __init__(self, root):
        super().__init__("zonos", "Model", frozenset({"en"}), (), transcript=False)
        self.root, self._status = root, "idle"

    def _ensure_client(self):
        if self._client is None:
            self._client_device = self._device()
            argv = [sys.executable, "-I", self.root / "worker.py", self.root, self._client_device]
            self._client = WorkerClient(self.name, argv, {})
            self._client.on_release.append(self._unloaded)
        return self._client

    def asked(self, op):
        lines = (self.root / "asked").read_text().splitlines()
        return [(device, text) for device, what, text in map(json.loads, lines) if what == op]


class Computer:
    def __init__(self, root):
        self.root, self.model, self.free = root, Model(root), 1.0
        self.full = root / "full"
        self.full.touch()

    async def say(self, text, where=None):
        out = self.root / f"{text}.wav"
        made = (where or self.model).synthesize
        ask = (self.model, text) if where else (text,)
        await made(*ask, "en", str(self.root / "ref.wav"), SynthParams(out_path=out))
        return out.read_text()

    async def job(self, *texts, holder="design"):
        with tts.holding(holder):
            return [await self.say(text) for text in texts]

    def emptied(self):
        self.full.unlink()
        self.free = 9.0


@pytest.fixture
def run(tmp_path, monkeypatch):
    (tmp_path / "worker.py").write_text(WORKER)
    monkeypatch.setattr(config, "torch_device", lambda runtime: "cuda")
    monkeypatch.setattr(workerproc, "_CLIENTS", [])
    monkeypatch.setattr(workerproc, "GPU_FIGURES", True)
    monkeypatch.setattr(tts, "_ACTIVE", [None])
    monkeypatch.setattr(tts, "_HOLDER", [None])

    def go(body):
        async def main():
            computer = Computer(tmp_path)
            monkeypatch.setattr(workerproc, "gpu_memory", lambda: (computer.free, 12.0))
            monkeypatch.setattr(backends, "_BACKENDS", [computer.model])
            try:
                return await asyncio.wait_for(body(computer), 60)
            finally:
                for client in workerproc._CLIENTS:
                    await client.close()

        return asyncio.run(main())

    return go


def test_the_next_job_goes_back_to_the_card(run):
    async def body(computer):
        first = await computer.job("one", "two")
        computer.emptied()
        return first, await computer.job("three", "four"), computer.model.on_cpu()

    assert run(body) == (["cpu", "cpu"], ["cuda", "cuda"], False)


def test_a_long_job_goes_back_to_the_card_without_losing_or_doubling_a_piece(run):
    async def body(computer):
        with tts.holding("design"):
            await computer.say("0")
            computer.emptied()
            pieces = [asyncio.ensure_future(computer.say(str(i))) for i in range(1, 9)]
            await asyncio.wait({pieces[1]})
            computer.model._fell_at -= 300.0
            pieces += [asyncio.ensure_future(computer.say(str(i))) for i in range(9, 13)]
            where = await asyncio.gather(*pieces)
        texts = [text for _, text in computer.model.asked("synth")]
        alive = [client for client in workerproc._CLIENTS if client.alive()]
        return where, collections.Counter(texts), len(alive)

    where, texts, alive = run(body)
    assert where == ["cpu"] * 8 + ["cuda"] * 4
    assert texts == {str(i): 1 for i in range(13)}
    assert alive == 1


def test_a_block_for_another_computer_goes_back_to_the_card_after_a_while(run):
    async def body(computer):
        await computer.job("one", holder="receiver")
        computer.emptied()
        soon = await computer.job("two", holder="receiver")
        computer.model._fell_at -= 300.0
        return soon, await computer.job("three", holder="receiver")

    assert run(body) == (["cpu"], ["cuda"])


def test_after_a_training_the_next_job_goes_to_the_card(run):
    async def body(computer):
        model = computer.model
        await computer.job("one")
        await model.release()
        model.new_job()
        model._fell_at -= 300.0
        computer.emptied()
        assert not model._due()  # the training has the card
        model._fell_at += 300.0
        computer.free = 1.0
        model._status = "idle"
        model.card_given_back()
        return await computer.job("two")

    assert run(body) == ["cuda"]


def test_a_card_that_is_still_full_is_not_tried_for_every_job(run):
    async def body(computer):
        for i in range(5):
            assert await computer.job(str(i)) == ["cpu"]
        return computer.model.asked("load")

    assert run(body) == [("cuda", None), ("cpu", None)]


@pytest.mark.parametrize(("seconds", "back"), [(30.0, "cpu"), (90.0, "cuda")])
def test_without_figures_of_the_card_a_new_job_tries_it_after_a_while(run, monkeypatch, seconds, back):
    monkeypatch.setattr(workerproc, "GPU_FIGURES", False)

    async def body(computer):
        await computer.job("one")
        computer.emptied()
        computer.model._fell_at -= seconds
        return await computer.job("two")

    assert run(body) == [back]


def test_two_pieces_without_room_share_one_worker_on_the_processor(run):
    async def body(computer):
        computer.full.unlink()
        await computer.say("0")
        computer.full.touch()
        where = await asyncio.gather(computer.say("1"), computer.say("2"))
        return where, [client for client in workerproc._CLIENTS if client.alive()] == [computer.model._client]

    assert run(body) == (["cpu", "cpu"], True)


def test_this_computer_helps_again_beside_a_receiver_once_its_card_has_room(run):
    class Away(lanes.Lane):
        def usable(self, backend):
            return True

        def on_card(self, backend):
            return True

        async def make(self, attempt):
            await asyncio.Event().wait()

    async def body(computer):
        await computer.job("one")
        computer.emptied()
        where = lanes.Lanes()
        where.receivers = [Away()]
        assert not where._host_helps(computer.model, where.receivers)
        with tts.holding("design"):
            pieces = [asyncio.ensure_future(computer.say(text, where)) for text in ("two", "three")]
            done, waiting = await asyncio.wait(pieces, return_when=asyncio.FIRST_COMPLETED)
            for piece in waiting:
                piece.cancel()
            await asyncio.wait(pieces)
        return {piece.result() for piece in done}

    assert run(body) == {"cuda"}


def test_the_converter_follows_omnivoice_between_the_card_and_the_processor():
    class Client:
        def __init__(self):
            self.asked, self.on_release = [], []

        async def call(self, op, params, **limits):
            self.asked.append(op)
            return {}

    async def body():
        host = [Client()]
        worker = zsvc.ZsvcWorker("model", lambda: host[0], contextlib.nullcontext)
        await worker.warm(__file__)
        first, host[0] = host[0], Client()
        await worker.warm(__file__)
        return first.asked, host[0].asked

    assert asyncio.run(body()) == (["zs_warm"], ["zs_warm"])
