#!/usr/bin/env python3
"""Replace muffled or noisy recordings in engine/src/mimvox_engine/assets/native/fleurs/ with better ones from FLEURS.

dots.tts copies the recording sound of the clip it reads from, so a dull clip makes a dull Design voice. A clip is
replaced only when it is dull or noisy and FLEURS has one of the same gender with the full band, little noise, a
fitting pitch and words Whisper hears as written.

    uv run --no-project --python 3.14 --with numpy,scipy,soundfile,librosa,openai-whisper \
        python tools/release/make_native_clips.py [--whisper turbo] [lang ...]
"""

from __future__ import annotations

import argparse
import csv
import difflib
import heapq
import io
import json
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import librosa
import numpy as np
import soundfile as sf
from scipy.signal import stft

REPO = Path(__file__).absolute().parents[2]
sys.path.insert(0, str(REPO / "engine" / "src"))
from mimvox_engine import accent, dubmix  # noqa: E402

FOLDER = REPO / "engine" / "src" / "mimvox_engine" / "assets" / "native" / "fleurs"
BASE = "https://huggingface.co/datasets/google/fleurs/resolve/main/data"
SPLITS = {"train": "train", "dev": "validation", "test": "test"}
SR = 16000
SECONDS = (7.5, 11.0)
SPOKEN_S = 6.5
# CMU ARCTIC studio speech has 15-18 dB less energy in 4-8 kHz than in all of 0.1-8 kHz; the clip heard "like in a
# pipe" had 33 dB less, and FLEURS clips with under 10 dB less are mostly hiss.
DULL_DB, CLEAR_DB = -26.0, (-22.0, -12.0)
NOISY_DB, QUIET_DB = 20.0, 30.0
F0 = {"man": (75.0, 155.0), "woman": (170.0, 300.0)}
HEARD = 0.85
KEEP = 12
LOUDNESS, PEAK_DBFS = -23.0, -1.0


def quality(y: np.ndarray, sr: int) -> tuple[float, float]:
    """(dB of 4-8 kHz against 0.1-8 kHz while speaking, dB between loud and quiet frames)."""
    y = librosa.resample(y, orig_sr=sr, target_sr=SR) if sr != SR else y
    f, _, z = stft(y, SR, nperseg=512, noverlap=384)
    p = np.abs(z) ** 2
    e = 10 * np.log10(p.sum(0) + 1e-20)
    speaking = p[:, e > np.percentile(e, 90) - 25]
    band = lambda lo, hi: speaking[(f >= lo) & (f < hi)].sum()  # noqa: E731
    e = e[e > -100]  # digital silence is no measure of the noise
    return float(10 * np.log10(band(4000, 8000) / band(100, 8000))), float(np.percentile(e, 95) - np.percentile(e, 10))


def heard_ratio(text: str, heard: str) -> float:
    norm = lambda s: "".join(ch for ch in s.casefold() if ch.isalnum())  # noqa: E731
    return difflib.SequenceMatcher(None, norm(text), norm(heard), autojunk=False).ratio()


def candidates(config: str, genders: set[str]) -> dict[str, list[tuple[float, float, str, str, np.ndarray]]]:
    """The KEEP least noisy clips with the full band of each gender in all three splits, without saving the corpus."""
    best: dict[str, list] = {g: [] for g in genders}
    for split, name in SPLITS.items():
        with urllib.request.urlopen(f"{BASE}/{config}/{split}.tsv", timeout=120) as r:
            rows = {row[1]: row for row in csv.reader(io.TextIOWrapper(r, "utf-8"), delimiter="\t", quoting=3)}
        with (
            urllib.request.urlopen(f"{BASE}/{config}/audio/{split}.tar.gz", timeout=120) as r,
            tarfile.open(fileobj=r, mode="r|gz") as tar,
        ):
            for member in tar:
                row = rows.get(Path(member.name).name)
                gender = {"MALE": "man", "FEMALE": "woman"}.get(row[6] if row else "")
                if gender not in genders or not SECONDS[0] * SR <= int(row[5]) <= SECONDS[1] * SR:
                    continue
                y, sr = sf.read(io.BytesIO(tar.extractfile(member).read()), dtype="float32")
                if np.mean(np.abs(y) > 0.99) > 1e-4:
                    continue
                hf, snr = quality(y, sr)
                _, (start, end) = librosa.effects.trim(y, top_db=35)
                if CLEAR_DB[0] <= hf <= CLEAR_DB[1] and snr >= QUIET_DB and end - start >= SPOKEN_S * sr:
                    item = (snr, hf, f"{config}/{name}/{row[1]}", row[2], librosa.resample(y, orig_sr=sr, target_sr=SR))
                    (heapq.heappush if len(best[gender]) < KEEP else heapq.heappushpop)(best[gender], item)
    return {g: sorted(of, key=lambda c: -c[0]) for g, of in best.items()}


def write_clip(y: np.ndarray, out: Path) -> None:
    gain = min(LOUDNESS - dubmix.lufs(y, SR), PEAK_DBFS - 20 * np.log10(np.max(np.abs(y))))
    with tempfile.TemporaryDirectory() as tmp:
        wav = Path(tmp) / "clip.wav"
        sf.write(wav, y * np.float32(10 ** (gain / 20)), SR, subtype="FLOAT")
        cmd = ["ffmpeg", "-v", "error", "-y", "-i", str(wav), "-c:a", "libopus", "-b:a", "48k", "-map_metadata", "-1"]
        subprocess.run([*cmd, str(out)], check=True)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--whisper", default="turbo", help="Whisper model name or .pt file")
    ap.add_argument("langs", nargs="*")
    args = ap.parse_args()
    manifest_path = FOLDER / "clips.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    langs = args.langs or list(manifest["clips"])

    todo: dict[str, set[str]] = {}
    for lang in langs:
        for clip in manifest["clips"][lang]:
            gender = Path(clip["file"]).stem.split("-")[-1]
            hf, snr = quality(*sf.read(FOLDER / clip["file"], dtype="float32"))
            bad = hf < DULL_DB or snr < NOISY_DB
            print(f"{clip['file']}: {hf:.1f} dB above 4 kHz, {snr:.1f} dB over the noise{', poor' if bad else ''}")
            if bad:
                todo.setdefault(lang, set()).add(gender)
    configs = {lang: manifest["clips"][lang][0]["source"].split("/")[0] for lang in todo}
    with ThreadPoolExecutor(4) as pool:
        found = dict(zip(todo, pool.map(lambda lang: candidates(configs[lang], todo[lang]), todo), strict=True))

    import whisper
    from whisper.tokenizer import LANGUAGES

    model = whisper.load_model(args.whisper)
    hear = lambda y, lang: model.transcribe(y, language=lang if lang in LANGUAGES else None)["text"]  # noqa: E731
    for lang, genders in todo.items():
        for gender in sorted(genders):
            clip = next(c for c in manifest["clips"][lang] if c["file"] == f"{lang}-{gender}.ogg")
            old, sr = sf.read(FOLDER / clip["file"], dtype="float32")
            floor = min(HEARD, heard_ratio(clip["text"], hear(librosa.resample(old, orig_sr=sr, target_sr=SR), lang)))
            pick = None
            for snr, hf, source, text, y in found[lang][gender]:
                f0 = accent.median_f0(y, SR)
                if f0 and F0[gender][0] <= f0 <= F0[gender][1] and heard_ratio(text, hear(y, lang)) >= floor:
                    pick = (snr, hf, source, text, y, f0)
                    break
            if pick is None:
                print(f"{lang}-{gender}: FLEURS has no clearer clip, kept")
                continue
            snr, hf, source, text, y, f0 = pick
            write_clip(y, FOLDER / clip["file"])
            clip.update(text=text, f0=round(f0, 1), source=source)
            print(f"{lang}-{gender}: {source}, {hf:.1f} dB above 4 kHz, {snr:.1f} dB over the noise, {f0:.0f} Hz")
    with manifest_path.open("w", encoding="utf-8", newline="\n") as fh:
        json.dump(manifest, fh, ensure_ascii=False, indent=1)
        fh.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
