"""Writes crates/desktop/appstore/weights.json: every file the App Store version downloads, at an exact commit and with
its size and SHA-256, from the same constants setup uses. Program files are never in it: the app carries its code.

Run: python3 scripts/build/weights_manifest.py    (asks Hugging Face and downloads the small files to hash them)
"""

from __future__ import annotations

import fnmatch
import hashlib
import json
import re
import urllib.request
from collections.abc import Iterator
from pathlib import Path
from types import ModuleType

from stage_runtime import load_setup

OUT = Path(__file__).resolve().parents[2] / "crates" / "desktop" / "appstore" / "weights.json"
HUB = "https://huggingface.co"
# Setup takes these from their newest commit; a published app needs one that does not change.
PINS = {
    "k2-fsa/OmniVoice": "main",
    "IAHispano/Applio": "main",
    "patriotyk/HolosTTS": "main",
    "stanfordnlp/stanza-uk": "v1.15.0",
}
CODE = (".py", ".pyc", ".so", ".dylib", ".sh", ".whl", ".zip", ".exe", ".js")
NOT_NEEDED = ("*.gitattributes", "*.gitignore", "*README.md", "assets/*", "*.png", "*.jpg", "*.gif", "*.wav", "*.mp3")
# Mimvox trains at 40 kHz, with HiFi-GAN, RMVPE and ContentVec.
APPLIO_UNUSED = ("Resources/refinegan/*", "*/f0?32k.pth", "*/f0?48k.pth", "*/fcpe.pt", "*/swift.onnx")


def ask(url: str) -> bytes:
    with urllib.request.urlopen(url, timeout=120) as response:  # noqa: S310
        return response.read()


class Repo:
    def __init__(self, name: str, revision: str) -> None:
        self.name = name
        self.commit = json.loads(ask(f"{HUB}/api/models/{name}/revision/{revision}"))["sha"]
        listed = json.loads(ask(f"{HUB}/api/models/{name}/tree/{self.commit}?recursive=true"))
        self.files = {f["path"]: f for f in listed if f["type"] == "file"}

    def entry(self, component: str, path: str, to: str) -> dict[str, object]:
        url = f"{HUB}/{self.name}/resolve/{self.commit}/{path}"
        info = self.files[path]
        sha256 = info["lfs"]["oid"] if info.get("lfs") else hashlib.sha256(ask(url)).hexdigest()
        return entry(component, url, info["size"], sha256, to)

    def wanted(self, patterns: tuple[str, ...]) -> Iterator[str]:
        for path in sorted(self.files):
            taken = not patterns or any(fnmatch.fnmatch(path, p) for p in patterns)
            if taken and not path.endswith(CODE) and not any(fnmatch.fnmatch(path, p) for p in NOT_NEEDED):
                yield path


def entry(component: str, url: str, size: int, sha256: str, to: str) -> dict[str, object]:
    return {"component": component, "url": url, "size": size, "sha256": sha256, "to": to}


def length(url: str) -> int:
    with urllib.request.urlopen(urllib.request.Request(url, method="HEAD"), timeout=60) as response:  # noqa: S310
        return int(response.headers["Content-Length"])


def files(setup: ModuleType) -> Iterator[dict[str, object]]:
    yield entry(
        "speech",
        setup.WHISPER_URL,
        length(setup.WHISPER_URL),
        setup.WHISPER_SHA256,
        f"models/whisper/{setup.WHISPER_FILE}",
    )
    yield entry(
        "speech", setup.LID_URL, length(setup.LID_URL), setup.LID_SHA256, f"models/{setup.LID_DIR}/{setup.LID_FILE}"
    )
    for component, url, folder, (name, size, sha256) in (
        ("speech", setup.DPDFNET_URL, setup.DPDFNET_DIR, setup.DPDFNET),
        ("music_removal", setup.ROFORMER_URL, setup.ROFORMER_DIR, setup.ROFORMER),
        ("better_noise_removal", setup.ISOLATOR_URL, setup.ISOLATOR_DIR, setup.ISOLATOR_GPU),
        *(("omniasr", setup.OMNIASR_URL, setup.OMNIASR_DIR, f) for f in setup.OMNIASR_FILES),
        *(("tracks", url, folder, f) for folder, url, f in setup.TRACKS_FILES),
    ):
        yield entry(component, url.format(name), size, sha256, f"models/{folder}/{name}")
    for code, size, sha256 in setup.NORMOX_MODELS:
        yield entry(
            "speech",
            setup.NORMOX_URL.format(code),
            size,
            sha256,
            f"models/{setup.NORMOX_DIR}/{setup.NORMOX_FILE.format(code)}",
        )
    for component, (repo, revision, name, size, sha256) in setup.HYMT.items():
        yield entry(
            component, f"{HUB}/{repo}/resolve/{revision}/{name}", size, sha256, f"models/{setup.HYMT_DIR}/{name}"
        )
    cast = f"{HUB}/{setup.CAST_REPO}/resolve/{setup.CAST_REVISION}/{setup.CAST_FILE}"
    yield entry("cast", cast, setup.CAST_SIZE, setup.CAST_SHA256, f"models/{setup.CAST_DIR}/{setup.CAST_FILE}")

    omnivoice = Repo(setup.OMNIVOICE_REPO, PINS[setup.OMNIVOICE_REPO])
    for path in omnivoice.wanted(()):
        yield omnivoice.entry("omnivoice", path, f"models/{setup.OMNIVOICE_DIR}/{path}")

    applio = Repo(setup.APPLIO_MODELS_REPO, PINS[setup.APPLIO_MODELS_REPO])
    for there, here, names in setup.APPLIO_MODELS:
        for name in names:
            path = f"{there}/{name}"
            if not any(fnmatch.fnmatch(path, p) for p in APPLIO_UNUSED):
                yield applio.entry("training", path, f"applio/{here}/{name}")

    for name, spec in setup.CLONE_MODELS.items():
        for part in setup.clone_downloads(spec):
            repo = Repo(part["repo"], part["revision"])
            folder = "/".join(filter(None, ("models", name, part.get("folder"))))
            for path in repo.wanted(part["files"]):
                yield repo.entry(name, path, f"{folder}/{path}")
        if name == "chatterbox":
            yield repo.entry("native_accent", setup.CONVERTER_FILE, f"models/{name}/{setup.CONVERTER_FILE}")

    holos = Repo(setup.HOLOS_REPO, PINS[setup.HOLOS_REPO])
    for path in holos.wanted((*setup.HOLOS_FILES, "LICENSE*")):
        yield holos.entry("ukrainian", path, f"models/{setup.HOLOS_DIR}/{path}")
    stanza = Repo(setup.HOLOS_STANZA_REPO, PINS[setup.HOLOS_STANZA_REPO])
    base = f"models/{setup.HOLOS_DIR}/{setup.HOLOS_STANZA}"
    for path in setup.HOLOS_STANZA_FILES:
        yield stanza.entry("ukrainian", path, f"{base}/uk/{path.removeprefix('models/')}")
    commit = json.loads(ask("https://api.github.com/repos/stanfordnlp/stanza-resources/commits/main"))["sha"]
    url = f"https://raw.githubusercontent.com/stanfordnlp/stanza-resources/{commit}/resources_1.15.0.json"
    listing = ask(url)
    yield entry("ukrainian", url, len(listing), hashlib.sha256(listing).hexdigest(), f"{base}/resources.json")


def main() -> None:
    setup = load_setup()
    listed = list(files(setup))
    stamps = {name: [f"models/{name}/{setup.CLONE_STAMP}"] for name in setup.CLONE_MODELS}
    stamps["native_accent"] = [f"models/chatterbox/{setup.CONVERTER_STAMP}"]
    stamps["ukrainian"] = [f"models/{setup.HOLOS_DIR}/{setup.HOLOS_STAMP}"]
    for f in listed:
        if not re.search(r"[0-9a-f]{40}|lid\.176\.ftz$", str(f["url"])):
            raise SystemExit(f"{f['url']} names no commit and no hash")
    OUT.write_text(json.dumps({"files": listed, "stamps": stamps}, indent=1) + "\n", encoding="utf-8")
    totals: dict[str, int] = {}
    for f in listed:
        totals[str(f["component"])] = totals.get(str(f["component"]), 0) + int(str(f["size"]))
    for name in setup.COMPONENTS:
        print(f"{name:22} {totals[name] / 1e9:6.2f} GB")


if __name__ == "__main__":
    main()
