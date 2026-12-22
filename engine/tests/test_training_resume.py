import asyncio
import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
from mimvox_engine import config, pathcheck
from mimvox_engine.training import handlers, resume

NOT_FOUND_CP866 = "Информация: задачи, отвечающие заданным критериям, отсутствуют.\r\n".encode("cp866")


@pytest.mark.parametrize(
    ("stdout", "applio"),
    [
        (NOT_FOUND_CP866, False),
        (None, False),
        (b'"python.exe","4242","Console","1","2,048,000 K"\r\n', True),
    ],
)
def test_a_localized_tasklist_answer_is_read_as_bytes(monkeypatch, stdout, applio):
    monkeypatch.setattr(resume, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setattr(subprocess, "CREATE_NO_WINDOW", 0, raising=False)
    seen = {}

    def run(args, **kwargs):
        seen.update(kwargs)
        return subprocess.CompletedProcess(args, 0, stdout=stdout)

    monkeypatch.setattr(resume.subprocess, "run", run)
    assert resume._pid_is_applio(4242) is applio
    assert "text" not in seen and "encoding" not in seen


def test_saved_features_are_found_after_the_data_folder_moved(tmp_path):
    logdir = tmp_path / "new" / "runtime" / "applio" / "logs" / "mimvox_v"
    logdir.mkdir(parents=True)
    old = tmp_path / "old" / "runtime" / "applio" / "logs"
    rows = [
        f"{old}/mimvox_v/sliced_audios/0_0.wav|{old}/mimvox_v/extracted/0_0.npy|0",
        f"{old}/mute/sliced_audios/mute40000.wav|{old}/mute/extracted/mute.npy|0",
    ]
    (logdir / "filelist.txt").write_text("\n".join(rows) + "\n", encoding="utf-8")
    resume.relocate(logdir)
    logs = logdir.parent
    assert (logdir / "filelist.txt").read_text(encoding="utf-8").splitlines() == [
        f"{logs / 'mimvox_v' / 'sliced_audios' / '0_0.wav'}|{logs / 'mimvox_v' / 'extracted' / '0_0.npy'}|0",
        f"{logs / 'mute' / 'sliced_audios' / 'mute40000.wav'}|{logs / 'mute' / 'extracted' / 'mute.npy'}|0",
    ]


VENDORED = Path(__file__).parents[1] / "vendor" / "applio"
# Leaves a checkpoint and fails when FAKE_APPLIO_FAILS is set.
APPLIO = """import os, pathlib, sys, zipfile
args = sys.argv[1:]
logs = pathlib.Path(os.environ["APPLIO_LOGS_DIR"]) / args[args.index("--model-name") + 1]
logs.mkdir(parents=True, exist_ok=True)
with open(pathlib.Path(__file__).with_name("seen.txt"), "a") as seen:
    print(args[0], logs, file=seen)
if args[0] == "train":
    if os.environ.get("FAKE_APPLIO_FAILS"):
        for kind in "GD":
            with zipfile.ZipFile(logs / f"{kind}_10.pth", "w") as out:
                out.writestr("weights", bytes(2000))
        print(f"{logs.name} | epoch=5 | step=10 | time=00:00:01")
        sys.exit(1)
    (logs / f"{logs.name}_7e_9s.pth").write_bytes(b"x")
if args[0] == "index":
    (logs / f"{logs.name}.index").write_bytes(b"x")
"""


@pytest.fixture
def training(tmp_path, monkeypatch):
    """Trains a voice on an Applio that only writes files; the steps it ran and the folder each was given."""
    applio, data = tmp_path / "runtime" / "applio", config.DataDir(tmp_path / "data")
    applio.mkdir(parents=True)
    (applio / "core.py").write_text(APPLIO, encoding="utf-8")
    data.ensure()
    voice = data.voice("my-voice")
    (voice / "dataset").mkdir(parents=True)
    (voice / "voice.json").write_text(json.dumps({"id": "my-voice", "name": "My voice"}), encoding="utf-8")
    runtime = {"paths": {"applio": str(applio)}, "python": {"rvc": sys.executable}, "device": {"backend": "cpu"}}
    ctx = SimpleNamespace(data_dir=data.root, runtime=runtime, emit=lambda *a, **k: None, cancelled=lambda job: False)
    monkeypatch.delenv(resume.TRAIN_DIR, raising=False)

    def train():
        asyncio.run(handlers._train(ctx, "job-1", handlers._Run(), "my-voice", voice, 7, 90.0, 0.0, None))

    def seen():
        return [line.split(" ", 1) for line in (applio / "seen.txt").read_text(encoding="utf-8").splitlines()]

    return SimpleNamespace(applio=applio, ctx=ctx, voice=voice, train=train, seen=seen)


@pytest.mark.parametrize("variable", [None, "", "own"])
def test_every_step_of_a_training_works_where_the_variable_says(training, tmp_path, monkeypatch, variable):
    folder = training.applio / "logs"
    if variable is not None:
        monkeypatch.setenv(resume.TRAIN_DIR, variable and str(tmp_path / variable))
    if variable:
        folder = tmp_path / variable
    training.train()
    work = folder / "mimvox_my_voice"
    assert resume.logdir_for(training.ctx.runtime, "my-voice") == work
    assert training.seen() == [[step, str(work)] for step in ("preprocess", "extract", "train", "index")]
    assert (training.voice / "rvc" / "model.pth").is_file()
    assert folder.is_dir() and not work.exists()
    assert (training.applio / "logs").exists() is not bool(variable)


def test_what_a_failed_training_keeps_is_where_the_variable_says_and_is_discarded_there(
    training, tmp_path, monkeypatch
):
    monkeypatch.setenv(resume.TRAIN_DIR, str(tmp_path / "own"))
    monkeypatch.setenv("FAKE_APPLIO_FAILS", "1")
    monkeypatch.setattr(handlers._Watch, "feed", lambda self: setattr(self, "spe", 2))
    with pytest.raises(handlers._StepFailed):
        training.train()
    work = tmp_path / "own" / "mimvox_my_voice"
    assert sorted(p.name for p in work.iterdir()) == ["D_10.pth", "G_10.pth"]
    assert handlers._paused_info(training.ctx, "my-voice")["epoch"] == 5
    assert not (training.applio / "logs").exists()
    handlers._discard_paused(training.ctx, "my-voice")
    assert not work.exists()


def test_a_resume_with_the_variable_leaves_the_silence_beside_applio(tmp_path, monkeypatch):
    monkeypatch.setenv(resume.TRAIN_DIR, str(tmp_path / "logs" / "new"))
    logdir = resume.train_dir("applio") / "mimvox_v"
    logdir.mkdir(parents=True)
    old, silence = tmp_path / "old", tmp_path / "applio" / "logs" / "mute" / "mute40000.wav"
    (logdir / "filelist.txt").write_text(f"{old / 'mimvox_v' / 'f0' / '0.npy'}|{silence}|0\n", encoding="utf-8")
    resume.relocate(logdir)
    assert (logdir / "filelist.txt").read_text(encoding="utf-8") == f"{logdir / 'f0' / '0.npy'}|{silence}|0\n"


def test_applio_finds_its_validation_set_when_the_logs_folder_is_another_one(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location("user_config", VENDORED / "rvc" / "lib" / "user_config.py")
    user_config = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(user_config)
    monkeypatch.setenv("APPLIO_LOGS_DIR", str(tmp_path))
    assert Path(user_config.get_reference_dir()) == VENDORED.resolve() / "logs" / "reference"
    assert (Path(user_config.get_reference_dir()) / "contentvec" / "feats.npy").is_file()
    (tmp_path / "reference").mkdir()
    assert Path(user_config.get_reference_dir()) == tmp_path.resolve() / "reference"


def test_applios_training_takes_its_validation_set_from_there():
    train = (VENDORED / "rvc" / "train" / "train.py").read_text(encoding="utf-8")
    for name in ('embedder_name, "feats.npy"', '"pitch_coarse.npy"', '"pitch_fine.npy"'):
        folders = re.findall(rf"os\.path\.join\(\s*([^,]+), {re.escape(name)}", train)
        assert folders and set(folders) == {"get_reference_dir()"}, name


def test_a_work_folder_the_system_refuses_is_named_before_a_training(tmp_path, monkeypatch):
    (tmp_path / "file").touch()
    monkeypatch.setenv(resume.TRAIN_DIR, str(tmp_path / "file" / "train"))
    with pytest.raises(pathcheck.Refused):
        resume.train_dir(tmp_path)
