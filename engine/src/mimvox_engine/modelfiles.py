"""Where setup's files are: the data folder's runtime, then the runtime of runtime.toml, which is only read."""

from __future__ import annotations

from pathlib import Path
from typing import Any

from . import config, worker_kit

_runtime: list[Path | None] = [None]


def configure(runtime: dict[str, Any]) -> None:
    _runtime[0] = config.runtime_root(runtime)


def folders(data_root: str | Path) -> list[Path]:
    own = Path(data_root) / "runtime"
    other = _runtime[0]
    return [own] if other is None or other == own else [own, other]


def find(data_root: str | Path, *file: str | Path) -> Path:
    """The file, or its place in the data folder when it is in neither."""
    return worker_kit.find_file(folders(data_root), Path(*file))
