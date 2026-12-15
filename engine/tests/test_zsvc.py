import asyncio
import importlib.util
import logging
import sys
from pathlib import Path
from unittest.mock import MagicMock

import numpy as np
from mimvox_engine import audio_util as au
from mimvox_engine import zsvc
from mimvox_engine.redub import render
from mimvox_engine.workerproc import WorkerDied, WorkerError


class FakeClient:
    def __init__(self, exc):
        self.exc = exc
        self.on_release = []

    def alive(self):
        return True

    async def call(self, *args, **kwargs):
        raise self.exc


def release(exc):
    asyncio.run(zsvc.ZsvcWorker("code", "models", FakeClient(exc)).release_gpu())


def test_a_converter_whose_process_ended_has_nothing_to_release(caplog):
    with caplog.at_level(logging.ERROR):
        release(WorkerDied("the omnivoice worker exited (code 0)"))
    assert "could not release" not in caplog.text


def test_a_failed_release_is_logged(caplog):
    with caplog.at_level(logging.ERROR):
        release(WorkerError("internal", "out of memory"))
    assert "could not release" in caplog.text


def test_converted_speech_is_no_louder_than_the_recording(monkeypatch):
    monkeypatch.setitem(sys.modules, "torch", MagicMock())
    monkeypatch.setitem(sys.modules, "torchaudio", MagicMock())
    monkeypatch.setattr(sys, "path", [*sys.path])
    path = Path(zsvc.__file__).with_name("zsvc_worker.py")
    spec = importlib.util.spec_from_file_location("mimvox_zsvc_test", path)
    worker = importlib.util.module_from_spec(spec)
    worker.__hosted__ = {"kit": None, "worker": None, "argv": ["--seed-vc", "code", "--models", "models"]}
    spec.loader.exec_module(worker)

    monkeypatch.setattr(worker, "_loudness", lambda x: 20 * np.log10(np.sqrt((x**2).mean())))
    recording = 0.2 * np.sin(np.arange(worker.SR) * 0.1)
    loudness = worker._loudness(recording)
    assert np.allclose(worker._leveled(recording * 6, loudness), recording)
    assert np.allclose(worker._leveled(recording / 2, loudness), recording / 2)
    assert np.abs(worker._leveled(recording * 6, 0)).max() <= 0.99
    assert not worker._leveled(np.zeros(worker.SR), loudness).any()


def test_a_converted_recording_keeps_its_length_and_loudness(tmp_path):
    t = np.arange(render.SR * 2) / render.SR
    quiet = (0.02 * np.sin(2 * np.pi * 220 * t)).astype(np.float32)

    class Loud:
        async def convert(self, src, dst, timeout):
            x, sr = au.read_mono(src)
            au.write_wav(dst, au.resample(x * 20, sr, 22050), 22050)

    clip = render.zero_shot_converter(Loud())
    out = asyncio.run(render.convert(quiet, tmp_path, clip, lambda *a, **k: None))
    assert len(out) == len(quiet)
    assert abs(np.sqrt(np.mean(out**2)) / np.sqrt(np.mean(quiet**2)) - 1) < 0.02
