"""A trained voice as it goes to another computer: numbers and plain settings only, in the layout of safetensors.
Reading one runs nothing that is in it. Imports only NumPy: the RVC worker loads this file by its path."""

import json
import math
from collections.abc import Iterator
from pathlib import Path
from typing import Any, BinaryIO

import numpy as np

SUFFIX = ".voice"
MAX_BYTES = 1 << 30
MAX_HEADER = 4 << 20
MAX_TENSORS = 4096
INDEX = "index."  # the names of what is searched, beside those of the model
VECTORS, CENTROIDS = INDEX + "vectors", INDEX + "centroids"
_TYPES = {"F16": np.dtype("<f2"), "F32": np.dtype("<f4")}
_NAMES = {kind: name for name, kind in _TYPES.items()}
_RATES = (24000, 32000, 40000, 48000)
_VOCODERS = ("HiFi-GAN", "MRF HiFi-GAN", "RefineGAN")
_CONFIG = 18  # the settings of an RVC network, the sample rate last


class NotAVoice(ValueError):
    pass


def write(path: Path, model: dict[str, np.ndarray], index: dict[str, np.ndarray], about: dict[str, Any]) -> None:
    check(about)
    tensors = {**model, **index}
    header: dict[str, Any] = {"__metadata__": {"voice": json.dumps(about)}}
    at = 0
    for name, x in tensors.items():
        header[name] = {"dtype": _NAMES[x.dtype], "shape": list(x.shape), "data_offsets": [at, at + x.nbytes]}
        at += x.nbytes
    head = json.dumps(header).encode()
    head += b" " * (-len(head) % 8)
    if len(head) > MAX_HEADER or 8 + len(head) + at > MAX_BYTES:
        raise NotAVoice("the voice is too large")
    with path.open("wb") as fh:
        fh.write(len(head).to_bytes(8, "little") + head)
        for x in tensors.values():
            fh.write(np.ascontiguousarray(x).data)


def _plain(value: Any) -> bool:
    if isinstance(value, int):  # also False, of a setting that is off
        return 0 <= value <= 2048
    if isinstance(value, str):
        return value in ("1", "2")
    if isinstance(value, list):
        return 0 < len(value) <= 16 and all(_plain(v) for v in value)
    return isinstance(value, float) and math.isfinite(value) and 0 <= value <= 1


def check(about: Any) -> dict[str, Any]:
    """The settings a network is built from: each within what RVC uses, so that none asks for all of the memory."""
    if not isinstance(about, dict) or set(about) - {"config", "f0", "version", "vocoder", "nprobe"}:
        raise NotAVoice("other settings than those of a voice")
    config, nprobe = about.get("config"), about.get("nprobe", 1)
    if not isinstance(config, list) or len(config) != _CONFIG or not all(_plain(v) for v in config[:-1]):
        raise NotAVoice("no settings of an RVC network")
    fits = (
        config[-1] in _RATES
        and about.get("f0") in (0, 1)
        and about.get("version") in ("v1", "v2")
        and about.get("vocoder") in _VOCODERS
        and type(nprobe) is int
        and 1 <= nprobe <= 1024
    )
    if not fits:
        raise NotAVoice("settings that no RVC voice has")
    return about


def _header(fh: BinaryIO, size: int) -> tuple[dict[str, Any], int]:
    length = int.from_bytes(fh.read(8), "little")
    if not 2 <= length <= min(MAX_HEADER, size - 8) or size > MAX_BYTES:
        raise NotAVoice("no list of its contents")
    try:
        header = json.loads(fh.read(length))
        about = json.loads(header.pop("__metadata__")["voice"])
    except (ValueError, KeyError, TypeError, AttributeError, RecursionError) as exc:
        raise NotAVoice("no list of its contents") from exc
    if len(header) > MAX_TENSORS:
        raise NotAVoice("too many parts")
    return {"about": check(about), "tensors": header}, 8 + length


def _tensors(header: dict[str, Any], start: int, size: int, index: bool) -> Iterator[tuple[str, int, np.dtype, tuple]]:
    for name, said in header.items():
        if name.startswith(INDEX) != index:
            continue
        try:
            kind, shape, (begin, end) = _TYPES[said["dtype"]], said["shape"], said["data_offsets"]
        except (KeyError, TypeError, ValueError) as exc:
            raise NotAVoice("a part of an unknown kind") from exc
        whole = isinstance(shape, list) and len(shape) <= 4 and all(type(n) is int and n >= 0 for n in shape)
        if not whole or type(begin) is not int or type(end) is not int or not 0 <= begin <= end <= size - start:
            raise NotAVoice("a part outside the file")
        if math.prod(shape) * kind.itemsize != end - begin:
            raise NotAVoice("a part of a wrong length")
        yield name, start + begin, kind, tuple(shape)


def read(path: Path, index: bool = False) -> tuple[dict[str, np.ndarray], dict[str, Any]]:
    """The parts of the model, or with ``index`` those that are searched, and the settings."""
    size = path.stat().st_size
    with path.open("rb") as fh:
        header, start = _header(fh, size)
        found = {}
        for name, at, kind, shape in _tensors(header["tensors"], start, size, index):
            fh.seek(at)
            x = np.fromfile(fh, dtype=kind, count=math.prod(shape))
            if x.size != math.prod(shape):
                raise NotAVoice("it is cut short")
            found[name] = x.reshape(shape)
    if index and found:
        vectors, centroids = found.get(VECTORS), found.get(CENTROIDS)
        width = 256 if header["about"]["version"] == "v1" else 768
        if vectors is None or vectors.dtype != np.float32 or vectors.ndim != 2 or vectors.shape[1] != width:
            raise NotAVoice("nothing to search in")
        if centroids is not None and (centroids.dtype != np.float32 or centroids.shape[1:] != (width,)):
            raise NotAVoice("no centres to search from")
        if any(not np.isfinite(x).all() for x in found.values()):
            raise NotAVoice("numbers that are none")
    return found, header["about"]
