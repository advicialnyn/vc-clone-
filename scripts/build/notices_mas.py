"""One text file with the licence of everything inside the App Store version. Writes to the path given."""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NAMES = re.compile(r"(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE|FTL)", re.IGNORECASE)
RULE = "=" * 78


def read(files: list[Path]) -> str:
    texts = dict.fromkeys(f.read_text(encoding="utf-8", errors="replace").strip() for f in files)
    return "\n\n".join(t for t in texts if t)


def own_files(folder: Path) -> list[Path]:
    return sorted(f for f in folder.iterdir() if f.is_file() and NAMES.match(f.name))


def tools() -> list[tuple[str, str]]:
    found = []
    for listing in sorted((ROOT / "dist/mas-tools").glob("SOURCES.*.txt")):
        for line in listing.read_text(encoding="utf-8").splitlines():
            if line.startswith("#") or not line.strip():
                continue
            name, address, sha256, licence = line.split("|")
            folder = next((ROOT / "dist/mas-src/build").glob(f"{name}*"))
            files = own_files(folder)
            if licence.startswith("LGPL"):
                files = [f for f in files if "GPLv" not in f.name or "LGPLv2.1" in f.name]
            if licence == "FTL":
                files += [folder / "docs/FTL.TXT"]
            found.append((f"{name} ({licence})", f"Source: {address}\nSHA-256: {sha256}\n\n{read(files)}"))
    return found


def python() -> list[tuple[str, str]]:
    runtime = ROOT / "dist/mas-runtime"
    found = [("Python", read(sorted(runtime.glob("engine/lib/python3*/LICENSE.txt"))))]
    packages: dict[str, list[Path]] = {}
    for package in sorted((runtime / "NOTICES").glob("*/*")):
        packages.setdefault(package.name, []).extend(sorted(f for f in package.iterdir() if f.is_file()))
    for name, files in sorted(packages.items()):
        found.append((name, read(files)))
    found.append(("Applio", read(own_files(runtime / "applio-src"))))
    found.append(
        (
            "Normox",
            read([*own_files(ROOT / "engine/vendor/normox"), ROOT / "engine/vendor/normox/THIRD_PARTY_NOTICES.md"]),
        )
    )
    found.append(("The model code of ZONOS3-Mini", "MIT, Copyright (c) 2026 Zyphra, Inc.: see ZONOS3-Mini above."))
    return found


def rust() -> list[tuple[str, str]]:
    meta = json.loads(
        subprocess.run(
            [
                *("cargo", "metadata", "--format-version=1", "--offline", "--locked", "--no-default-features"),
                *("--features=appstore", "--filter-platform=aarch64-apple-darwin"),
                f"--manifest-path={ROOT / 'crates/desktop/Cargo.toml'}",
            ],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo, used = [meta["resolve"]["root"]], set()
    while todo:
        here = todo.pop()
        if here in used:
            continue
        used.add(here)
        todo += [d["pkg"] for d in nodes[here]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]
    found = []
    for p in sorted(meta["packages"], key=lambda p: (p["name"], p["version"])):
        folder = Path(p["manifest_path"]).parent
        if p["id"] not in used or (p["source"] is None and "vendor" not in folder.parts):
            continue
        authors = ", ".join(p["authors"])
        head = [p["license"] or "", p["repository"] or "", f"Authors: {authors}" if authors else ""]
        found.append((f"{p['name']} {p['version']}", "\n".join(filter(None, head)) + "\n\n" + read(own_files(folder))))
    return found


def main() -> None:
    parts = [
        ("", [("", (ROOT / "THIRD_PARTY_NOTICES.md").read_text(encoding="utf-8"))]),
        ("Programs inside the app", tools()),
        ("Python and its packages", python()),
        ("Rust libraries of the app", rust()),
    ]
    out = []
    for title, entries in parts:
        if title:
            out.append(f"{RULE}\n{title}\n{RULE}\n")
        for name, text in entries:
            if not text.strip():
                raise SystemExit(f"no licence found for {name}")
            out.append(f"{name}\n{'-' * len(name)}\n{text.strip()}\n" if name else text.strip() + "\n")
    Path(sys.argv[1]).write_text("\n\n".join(out), encoding="utf-8")


if __name__ == "__main__":
    main()
