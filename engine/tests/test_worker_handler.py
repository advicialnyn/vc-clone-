"""docker/worker/handler.py, with RunPod's package and the worker replaced."""

import os
import runpy
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

HANDLER = Path(__file__).parents[2] / "docker" / "worker" / "handler.py"


@pytest.mark.skipif(sys.platform == "win32", reason="the worker's stand-in is a shell script")
@pytest.mark.parametrize(
    ("ends", "code", "fresh"),
    [
        ("exit 0", 0, False),
        ("exit 1", 1, False),
        ("exit 3", 3, True),
        ("exit 4", 4, True),
        ("exit 101", 101, True),
        ("kill -9 $$", -9, True),
    ],
)
def test_a_worker_that_left_something_or_has_no_card_asks_for_a_new_container(tmp_path, monkeypatch, ends, code, fresh):
    worker = tmp_path / "mimvox-worker"
    worker.write_text(f'#!/bin/sh\necho "$1" > "{tmp_path}/link"\n{ends}\n', encoding="utf-8")
    worker.chmod(0o755)
    monkeypatch.setenv("PATH", str(tmp_path), prepend=os.pathsep)
    started = {}
    monkeypatch.setitem(sys.modules, "runpod", SimpleNamespace(serverless=SimpleNamespace(start=started.update)))
    runpy.run_path(str(HANDLER))
    assert started["handler"]({"input": {"work": "the link"}}) == {"exit": code, "refresh_worker": fresh}
    assert (tmp_path / "link").read_text(encoding="utf-8") == "the link\n"
