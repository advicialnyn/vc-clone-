"""Checks of a staged dist/mas-runtime (scripts/build/stage_runtime.py), skipped where none was staged.

Run: uv run --group test pytest scripts/build/test_stage_runtime.py
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from collections.abc import Iterator
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
TREE = Path(os.environ.get("MAS_RUNTIME", ROOT / "dist" / "mas-runtime"))
pytestmark = pytest.mark.skipif(not (TREE / "engine").is_dir(), reason="no staged runtime in dist/mas-runtime")

# Packages without a licence in their metadata: where their licence is written.
LICENCE_KNOWN = {
    "ipa-uk": "MIT, https://github.com/patriotyk/ipa-uk/blob/3faf05ec50fd4880965b6c76f8e479a4f82117f5/LICENSE",
}
GPL = re.compile(r"\b(?<!L)GPL|GNU General Public License|General Public License v[23]|GNU GPL", re.IGNORECASE)
LGPL = re.compile(r"LGPL|Lesser General Public|Library General Public", re.IGNORECASE)
# What each worker imports, as the engine's workers start them.
IMPORTS = {
    "engine": "import torch, torchaudio, omnivoice, whisper, transformers, g2p_en, librosa, pypdf, onnxruntime",
    "holos": "import holos.models, stanza, ukrainian_word_stress",
    "chatterbox": "import chatterbox.mtl_tts, unicodedata as u; "
    "from chatterbox.models.tokenizers.tokenizer import hiragana_normalize as h; "
    "r = h('今日は東京へ行きます。'); assert r == u.normalize('NFKD', 'きょうはとうきょうへいきます。'), r",
    "voxcpm": "import voxcpm",
    "zonos": "import transformers",
    "dots": "import dots_tts.models.dots_tts",
    "qwen": "import transformers, librosa, accelerate",
    "applio": "import torch, faiss, sklearn, librosa",
}


def dist_infos() -> Iterator[Path]:
    yield from TREE.glob("*/lib/python3.*/site-packages/*.dist-info")


def licence_of(info: Path) -> str:
    meta = (info / "METADATA").read_text(encoding="utf-8", errors="replace")
    head = meta.split("\n\n", 1)[0]
    found = re.findall(r"^(?:License(?:-Expression)?: .*|Classifier: License :: .*)$", head, re.MULTILINE)
    if found:
        return "\n".join(found)
    # Only without a licence in the metadata: the files, where the LGPL's own text names the GPL.
    files = [p for p in info.rglob("*") if p.is_file() and re.match(r"(LICEN[CS]E|COPYING)", p.name, re.IGNORECASE)]
    texts = [f.read_text(encoding="utf-8", errors="replace") for f in files]
    return "\n".join("LGPL" if re.search("LESSER GENERAL PUBLIC", x, re.IGNORECASE) else x[:600] for x in texts)


def name_of(info: Path) -> str:
    meta = (info / "METADATA").read_text(encoding="utf-8", errors="replace")
    return re.sub(r"[-_.]+", "-", re.search(r"^Name: (.+)$", meta, re.MULTILINE).group(1).strip()).lower()


def test_no_gpl_is_inside() -> None:
    gpl, unknown = [], []
    for info in dist_infos():
        text, name = licence_of(info), name_of(info)
        if not text.strip():
            if name not in LICENCE_KNOWN:
                unknown.append(name)
        elif GPL.search(LGPL.sub("", text)):
            gpl.append(f"{info.parent.parents[2].name}/{name}")
    assert not gpl, f"GPL packages: {sorted(set(gpl))}"
    assert not unknown, f"no licence known: {sorted(set(unknown))}"


def test_nothing_installs_packages() -> None:
    found = [p for p in TREE.rglob("*") if p.name in ("pip", "ensurepip", "gradio", "gpu_checker.py")]
    applio = TREE / "applio-src"
    found += [applio / n for n in ("tabs", "realtime") if (applio / n).exists()]
    assert not found, found


def test_apple_s_scan_finds_nothing() -> None:
    hits = subprocess.run(
        ["grep", "-rlI", "itms-services", TREE], capture_output=True, text=True, check=False
    ).stdout.split()
    hits += subprocess.run(
        ["grep", "-rla", "itms-services", TREE], capture_output=True, text=True, check=False
    ).stdout.split()
    assert not hits, sorted(set(hits))


# What App Review's scan refused in 0.13.2: Tk, pyarrow's S3 part and scipy built on Accelerate's old BLAS names.
REFUSED = re.compile(
    r"^_(CCCryptorGCM\w+|NSWindowDidOrderOnScreenNotification|[sdcz](axpy|copy|gemm|gemv|swap|trsm|trsv)"
    r"|[sd](asum|nrm2)|dcabs1_|dzasum|dznrm2|scasum|scnrm2|i[sdcz]amax|lsame_|xerbla_array__)$"
)


def test_no_name_that_app_review_refuses() -> None:
    files = [p for p in TREE.rglob("*") if p.suffix in (".so", ".dylib") and not p.is_symlink()]
    hits = []
    for at in range(0, len(files), 200):
        out = subprocess.run(["nm", "-u", "-A", *files[at : at + 200]], capture_output=True, text=True, check=False)
        hits += [line for line in out.stdout.splitlines() if REFUSED.match(line.rsplit(" ", 1)[-1])]
    assert not hits, hits[:5]


def test_everyone_may_read_every_file() -> None:
    # The App Store installs as root; Apple refuses a package with a file only its owner reads (error 90255).
    closed = [str(p.relative_to(TREE)) for p in TREE.rglob("*") if not p.is_symlink() and not p.stat().st_mode & 0o004]
    assert not closed, closed[:5]


def test_no_absolute_paths() -> None:
    marks = [str(ROOT), str(Path.home())]
    found = []
    for mark in marks:
        out = subprocess.run(["grep", "-rlaF", mark, TREE], capture_output=True, text=True, check=False).stdout.split(
            "\n"
        )
        found += [line for line in out if line]
    assert not found, sorted(set(found))[:40]


def test_every_environment_imports(tmp_path: Path) -> None:
    moved = tmp_path / "Mimvox.app" / "runtime"
    shutil.copytree(TREE, moved, symlinks=True)
    failed = {}
    for env, code in IMPORTS.items():
        py = next(p for p in (moved / env / "bin").glob("python3.*") if re.fullmatch(r"python3\.\d+", p.name))
        res = subprocess.run([py, "-I", "-c", code], capture_output=True, text=True, check=False, timeout=600)
        if res.returncode:
            failed[env] = res.stderr.strip().splitlines()[-1:]
    assert not failed, failed
