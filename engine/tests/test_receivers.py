import asyncio
import json
import stat
import subprocess
import sys

import pytest
from mimvox_engine import aio, lanes, licence, receivers, workerproc
from mimvox_engine.backends import SynthParams
from mimvox_engine.registry import EngineError
from test_lanes import Voice

CODE = "0123456789ABCDEFGHJKMNPQRS"
LINE = f"mimvox://192.168.0.7:7862/{CODE}"
PLACE = "mimvox://192.168.0.7:7862"

LINK = r"""
import json, struct, sys, wave
from pathlib import Path

data = Path(sys.argv[sys.argv.index("--data-dir") + 1])


def say(**msg):
    print(json.dumps(msg), flush=True)


def speech(path, text, seconds=2.0, rate=24000, channels=1):
    with wave.open(path, "wb") as out:
        out.setparams((channels, 2, rate, 0, "NONE", ""))
        out.writeframes(struct.pack("<h", 99) * int(seconds * rate) * channels)
    with open(path, "ab") as fh:
        fh.write(("far:" + text).encode())


def note(msg):
    with (data / "link.log").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(msg) + "\n")


state = {"event": "state", "connected": True, "name": "studio", "app": "1", "system": "Linux", "device": "RTX",
         "models": [{"id": "chatterbox", "status": "ready"}], "busy": False}
first = json.loads(sys.stdin.readline())
note({**first, "argv": sys.argv[1:]})
say(event="ready")
if "0000" in first["address"]:
    say(event="state", connected=False, reason="busy", by="anna")
else:
    say(**state)
hung = None
for line in sys.stdin:
    msg = json.loads(line)
    note(msg)
    if msg["op"] == "quit":
        break
    if msg["op"] == "cancel":
        if hung == msg["id"]:
            say(id=hung, ok=False, code="cancelled", error="cancelled")
        continue
    text = msg["text"]
    if text == "die":
        sys.exit(1)
    if text == "hang":
        hung = msg["id"]
        continue
    if text in ("lost", "busy", "bad_request", "no_memory"):
        say(id=msg["id"], ok=False, code=text, error=text)
        continue
    if text == "leave":
        say(**{**state, "device": "", "models": []})
        say(event="state", connected=False, reason="lost")
        say(id=msg["id"], ok=False, code="lost", error="lost")
        continue
    if text == "back":
        gone = {"event": "state", "connected": False, "reason": "lost"}
        failed = {"id": msg["id"], "ok": False, "code": "lost", "error": "lost"}
        print("".join(json.dumps(m) + "\n" for m in (gone, failed, state)), end="", flush=True)
        continue
    speech(msg["out"], text, **{"empty": {"seconds": 0}, "endless": {"seconds": 300}, "rate": {"rate": 100},
                                "channels": {"channels": 9}, "a long sentence " * 20: {"seconds": 0.1}}.get(text, {}))
    if text == "no sound":
        Path(msg["out"]).write_bytes(b"RIFF, or so it says")
    if text == "no file":
        Path(msg["out"]).unlink()
    say(id=msg["id"], ok=True, result={"path": msg["out"], "duration_s": 2.0, "elapsed_s": 0.1,
                                          "device": "cpu" if text == "no room" else "RTX"})
"""


class Ctx:
    def __init__(self, root):
        self.data_dir = str(root)
        self.runtime = {"device": {"backend": "cpu"}}
        self.told = []
        self.news = asyncio.Event()

    def emit(self, event, data, job=None):
        assert (event, job) == ("receivers", None)
        self.told.append(json.loads(json.dumps(data)))
        self.news.set()

    async def until(self, wanted):
        """The first receiver once it is as ``wanted``."""
        async with asyncio.timeout(30):
            while not (self.told and self.told[-1]["receivers"] and wanted(self.told[-1]["receivers"][0])):
                self.news.clear()
                await self.news.wait()
        return self.told[-1]["receivers"][0]


@pytest.fixture
def run(tmp_path, monkeypatch):
    program = tmp_path / "link.py"
    program.write_text(LINK, encoding="utf-8")
    monkeypatch.setenv("MIMVOX_LINK", str(program))
    monkeypatch.setattr(aio, "_loop", None)
    monkeypatch.setattr(aio, "_loop_thread", None)
    monkeypatch.setattr(receivers, "_argv", lambda p, d: [sys.executable, p, "--data-dir", str(d), "link"])

    def go(body):
        async def main():
            aio.bind_loop(asyncio.get_running_loop())
            ours = receivers.Receivers()
            where = lanes.Lanes()
            monkeypatch.setattr(receivers, "RECEIVERS", ours)
            monkeypatch.setattr(receivers, "LANES", where)
            ctx = Ctx(tmp_path)
            try:
                await ours.start(ctx)
                return await body(ctx, where)
            finally:
                await ours.close()

        return asyncio.run(asyncio.wait_for(main(), 60))

    return go


def log(tmp_path):
    return [json.loads(line) for line in (tmp_path / "link.log").read_text(encoding="utf-8").splitlines()]


def connected(r):
    return r["connected"]


async def make(where, tmp_path, text, voice=None):
    out = tmp_path / "out.wav"
    await where.synthesize(voice or Voice(work=0.0), text, "en", str(tmp_path / "reference.wav"), SynthParams(out))
    made = out.read_bytes()
    return made[made.rfind(b"far:") :].decode() if made.startswith(b"RIFF") else made.decode()


@pytest.mark.parametrize(
    ("line", "place"),
    [
        (LINE, PLACE),
        (f"  MIMVOX://192.168.0.7/{CODE.lower()}\n", PLACE),
        (f"mimvox://Studio.local:9000/{CODE[:5]}-{CODE[5:12]} {CODE[12:]}", "mimvox://studio.local:9000"),
        (f"mimvox://[fe80::1]:7862/{CODE}", "mimvox://[fe80::1]:7862"),
        (f"mimvox://pc/{'o1234 56789 abcde fghjk mnpqrs'}", "mimvox://pc:7862"),
        ("mimvox-card://1", "mimvox-card://1"),
    ],
)
def test_the_line_of_a_receiver(line, place):
    assert receivers.parse(line)[1] == place


@pytest.mark.parametrize(
    "line",
    [
        None,
        "",
        "192.168.0.7",
        PLACE,
        f"{PLACE}/",
        f"{PLACE}/{CODE}0",
        f"mimvox://:7862/{CODE}",
        f"http://a/{CODE}",
        f"mimvox://a:0/{CODE}",
        f"mimvox://a:70000/{CODE}",
        f"{PLACE}/U{CODE[1:]}",
        "mimvox-card://x",
    ],
)
def test_a_line_that_is_none(line):
    with pytest.raises(EngineError) as refused:
        receivers.parse(line)
    assert (refused.value.code, refused.value.reason) == ("bad_request", "address")


def test_added_changed_kept_and_removed(run, tmp_path):
    async def body(ctx, where):
        first = await receivers.receivers_add(ctx, {"address": LINE})
        assert first["cards"] == []
        assert [(r["address"], r["on"]) for r in first["receivers"]] == [(PLACE, True)]
        rid = first["receivers"][0]["id"]
        there = await ctx.until(connected)
        assert there == {
            "id": rid,
            "address": PLACE,
            "name": "studio",
            "on": True,
            "connected": True,
            "reason": None,
            "by": None,
            "system": "Linux",
            "device": "RTX",
            "models": [{"id": "chatterbox", "status": "ready"}],
            "busy": False,
            "blocks": 0,
            "speech_s": 0.0,
        }
        assert where.width(Voice(), "en") == 3

        kept = tmp_path / "receivers.json"
        assert CODE in kept.read_text(encoding="utf-8")

        off = await receivers.receivers_set(ctx, {"id": rid, "on": False, "name": " Attic "})
        assert [(r["name"], r["on"], r["connected"], r["reason"]) for r in off["receivers"]] == [
            ("Attic", False, False, None)
        ]
        assert where.width(Voice(), "en") == 1
        assert where.receivers == []

        again = await receivers.receivers_add(ctx, {"address": LINE[:-1] + "T"})
        assert [(r["id"], r["name"], r["on"]) for r in again["receivers"]] == [(rid, "Attic", True)]
        await ctx.until(connected)
        assert log(tmp_path)[-1]["address"].endswith("T")

        with pytest.raises(EngineError) as unknown:
            await receivers.receivers_remove(ctx, {"id": "nobody"})
        assert unknown.value.code == "not_found"
        assert (await receivers.receivers_remove(ctx, {"id": rid}))["receivers"] == []
        assert json.loads(kept.read_text(encoding="utf-8")) == {"receivers": []}
        assert CODE not in json.dumps(ctx.told)

    run(body)


def test_those_kept_connect_at_the_start(run, tmp_path):
    kept = [{"id": "a1", "address": LINE, "name": "", "on": True}, {"id": "b2", "address": "nonsense", "on": True}]
    (tmp_path / "receivers.json").write_text(json.dumps({"receivers": kept}), encoding="utf-8")

    async def body(ctx, where):
        assert (await ctx.until(connected))["id"] == "a1"
        assert len(receivers.RECEIVERS.found) == 1

    run(body)
    first = log(tmp_path)[0]
    assert first["address"] == LINE
    assert not any(CODE in arg for arg in first["argv"])


@pytest.mark.parametrize("content", ["", "[]", "{", '{"receivers": 3}', '{"receivers": [{}]}'])
def test_a_spoilt_file_is_an_empty_list(run, tmp_path, content):
    (tmp_path / "receivers.json").write_text(content, encoding="utf-8")

    async def body(ctx, where):
        assert (await receivers.receivers_list(ctx, {}))["receivers"] == []

    run(body)


def test_what_cannot_be_kept_is_not_begun(run, monkeypatch):
    def full(path, wanted):
        raise OSError(28, "No space left on device")

    async def body(ctx, where):
        monkeypatch.setattr(receivers, "_write", full)
        with pytest.raises(OSError, match="No space"):
            await receivers.receivers_add(ctx, {"address": LINE})
        assert (await receivers.receivers_list(ctx, {}))["receivers"] == []

    run(body)


def test_one_added_while_the_list_is_read_does_not_double(run, tmp_path):
    kept = {"receivers": [{"id": "a1", "address": LINE, "name": "", "on": True}]}
    (tmp_path / "receivers.json").write_text(json.dumps(kept), encoding="utf-8")

    async def body(ctx, where):
        ours = receivers.Receivers()
        reading = asyncio.ensure_future(ours.start(ctx))
        await asyncio.sleep(0)
        await ours.add(ctx, LINE.replace("0.7", "0.8"))
        await reading
        assert [r.place for r in ours.found] == [PLACE, PLACE.replace("0.7", "0.8")]
        await ours.close()

    run(body)
    assert len(json.loads((tmp_path / "receivers.json").read_text(encoding="utf-8"))["receivers"]) == 2


def test_a_receiver_in_use_tells_by_whom(run):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": f"{PLACE}/0000{CODE[4:]}"})
        said = await ctx.until(lambda r: r["reason"] == "busy")
        assert (said["connected"], said["by"]) == (False, "anna")
        assert where.width(Voice(), "en") == 1

    run(body)


def test_one_that_left_keeps_the_name_of_its_card(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        await make(where, tmp_path, "leave", Voice(work=0.0, cpu=True))
        gone = await ctx.until(lambda r: r["reason"] == "lost")
        assert (gone["connected"], gone["device"]) == (False, "RTX")

    run(body)


def test_a_block_goes_there_and_back(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        voice = Voice(cpu=True)
        params = SynthParams(tmp_path / "s.wav", 0.6, "fast", 1.25, reference_text="hi", style="sad", timbre="t.wav")
        await where.synthesize(voice, "Hello.", "EN", str(tmp_path / "reference.wav"), params)
        assert voice.calls == []
        assert (tmp_path / "s.wav").read_bytes().endswith(b"far:Hello.")
        said = await ctx.until(lambda r: r["blocks"] == 1 and not r["busy"])
        assert said["speech_s"] == 2.0
        assert any(told["receivers"] and told["receivers"][0]["busy"] for told in ctx.told)

    run(body)
    sent = log(tmp_path)[1]
    out = sent.pop("out")
    assert out != str(tmp_path / "s.wav")
    assert sent == {
        "id": sent["id"],
        "op": "synth",
        "backend": "chatterbox",
        "text": "Hello.",
        "lang": "en",
        "reference": str(tmp_path / "reference.wav"),
        "params": {
            "temperature": 0.6,
            "quality": "fast",
            "duration_factor": 1.25,
            "first": False,
            "reference_text": "hi",
            "style": "sad",
        },
        "timbre": "t.wav",
    }


def test_only_this_user_can_read_the_codes(tmp_path):
    kept = tmp_path / "receivers.json"
    for name in ("one", "two"):
        receivers._write(kept, [receivers.Saved("1", LINE, name)])
        assert [s.name for s in receivers._read(kept)] == [name]
        if sys.platform == "win32":
            listed = subprocess.run(["icacls", str(kept)], capture_output=True, text=True, check=True).stdout
            assert listed.count(":(") == 1
            assert ":(F)" in listed
        else:
            assert stat.S_IMODE(kept.stat().st_mode) == 0o600


@pytest.mark.parametrize("how", ["lost", "busy", "bad_request", "no_memory", "die", "leave"])
def test_what_fails_there_is_made_here(run, tmp_path, how):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, how, Voice(work=0.0, cpu=True)) == f"host:{how}"
        lane = where.receivers[0]
        assert lane.resting() == (how not in ("bad_request", "lost", "leave"))
        assert lane.connected == (how not in ("lost", "leave", "die"))
        if how == "die":
            assert (await ctx.until(connected))["blocks"] == 0
            assert sum("address" in msg for msg in log(tmp_path)) == 2

    run(body)


def test_a_receiver_without_room_on_its_card_counts_as_one_without_a_card(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        voice, lane, seen = Voice(work=9.0, cpu=True), where.receivers[0], []
        for text in ("fine", "no room", "fine"):
            assert await make(where, tmp_path, text, voice) == f"far:{text}"
            seen.append((lane.on_card(voice), where.width(voice, "en")))
        return seen

    assert run(body) == [(True, 2), (False, 3), (True, 2)]


def test_a_receiver_that_is_back_at_once_is_not_taken_for_lost(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, "back", Voice(work=0.0, cpu=True)) == "host:back"
        assert where.receivers[0].connected

    run(body)


@pytest.mark.parametrize("text", ["no sound", "no file", "empty", "rate", "channels"])
def test_sound_that_is_broken_is_made_here(run, tmp_path, text):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, text, Voice(work=0.0, cpu=True)) == f"host:{text}"
        assert where.receivers[0].resting()
        assert ctx.told[-1]["receivers"][0]["blocks"] == 0

    run(body)


@pytest.mark.parametrize("text", ["endless", "a long sentence " * 20])
def test_a_bad_take_of_the_model_is_used_as_one_of_the_host(run, tmp_path, text):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, text, Voice(work=0.0, cpu=True)) == f"far:{text}"
        assert not where.receivers[0].resting()

    run(body)


def test_cancelling_reaches_the_link_and_frees_the_lane(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        job = asyncio.ensure_future(make(where, tmp_path, "hang", Voice(cpu=True)))
        await ctx.until(lambda r: r["busy"])
        job.cancel()
        await asyncio.wait([job])
        assert job.cancelled()
        lane = where.receivers[0]
        await asyncio.wait({lane.attempt.task} if lane.attempt else {job})
        assert not lane.resting()
        assert await make(where, tmp_path, "Next.", Voice(cpu=True)) == "far:Next."

    run(body)
    assert [m["op"] for m in log(tmp_path)[1:4]] == ["synth", "cancel", "synth"]


def test_a_link_is_not_stopped_to_make_room_for_a_model(run):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert where.receivers[0]._client not in workerproc._CLIENTS
        assert "link" not in await workerproc.stop_idle(None)

    run(body)


def test_commercial_mode_and_a_build_without_the_link_have_none(run, tmp_path, monkeypatch):
    (tmp_path / "receivers.json").write_text(
        json.dumps({"receivers": [{"id": "a", "address": LINE, "on": True}]}), encoding="utf-8"
    )

    async def body(ctx, where):
        assert await receivers.receivers_list(ctx, {}) == {"receivers": [], "cards": []}
        with pytest.raises(EngineError) as refused:
            await receivers.receivers_add(ctx, {"address": LINE})
        assert where.receivers == []
        return refused.value

    licence.load(7)
    assert run(body).reason == "commercial"
    licence.load(None)
    monkeypatch.delenv("MIMVOX_LINK")
    assert run(body).code == "not_ready"
    assert not (tmp_path / "link.log").exists()
