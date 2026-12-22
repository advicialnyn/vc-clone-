"""Normox without PyTorch: the same calculation as in model.py with NumPy, for places where PyTorch does not fit."""

import json
from typing import TYPE_CHECKING, Self

import numpy as np

from .pack import Letters

if TYPE_CHECKING:
    from pathlib import Path

TYPES = {"F32": np.float32, "F16": np.float16, "I8": np.int8}
EPSILON = float(np.finfo(np.float32).eps)


def read(data: bytes) -> tuple[dict[str, np.ndarray], dict[str, str]]:
    """The weights and the description in a safetensors file: https://huggingface.co/docs/safetensors."""
    start = 8 + int.from_bytes(data[:8], "little")
    header = json.loads(data[8:start])
    about, parts = header.pop("__metadata__"), {}
    for name, part in header.items():
        first, last = part["data_offsets"]
        numbers = np.frombuffer(data[start + first : start + last], TYPES[part["dtype"]])
        parts[name] = numbers.reshape(part["shape"]).astype(np.float32)
    for name in [name for name in parts if name.endswith(".scale")]:
        scale, name = parts.pop(name), name.removesuffix(".scale")  # noqa: PLW2901
        parts[name] = (parts[name].reshape(len(scale), -1) * scale).reshape(parts[name].shape)
    return parts, about


def gelu(x: np.ndarray) -> np.ndarray:
    """With the error function from Abramowitz and Stegun, 7.1.26, which is right to seven digits."""
    z = np.abs(x) / np.float32(2**0.5)
    t = 1 / (1 + 0.3275911 * z)
    series = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))))
    return x * (1 + np.sign(x) * (1 - series * np.exp(-z * z))) / 2


def norm(x: np.ndarray, weight: np.ndarray) -> np.ndarray:
    return x / np.sqrt((x * x).mean(-1, keepdims=True) + EPSILON) * weight


def near(x: np.ndarray, weight: np.ndarray, bias: np.ndarray) -> np.ndarray:
    """A convolution over the letters, the second to last axis. One filter for each number if `weight` is deep only."""
    size = weight.shape[-1]
    wide = np.pad(x, [(0, 0)] * (x.ndim - 2) + [(size // 2, size // 2), (0, 0)])
    out = np.broadcast_to(bias, (*x.shape[:-1], len(bias))).copy()
    for i in range(size):
        part = wide[..., i : i + x.shape[-2], :]
        out += part * weight[:, 0, i] if weight.shape[1] == 1 else part @ weight[:, :, i].T
    return out


class Normox:
    def __init__(self, weights: dict[str, np.ndarray], about: dict[str, str]) -> None:
        self.weights, self.size = weights, json.loads(about["size"])
        self.letters, self.language = Letters(json.loads(about["letters"])), about["language"]

    @classmethod
    def load(cls, path: Path) -> Self:
        return cls(*read(path.read_bytes()))

    def _linear(self, name: str, x: np.ndarray) -> np.ndarray:
        return x @ self.weights[f"{name}.weight"].T + self.weights.get(f"{name}.bias", np.float32(0))

    def _near(self, name: str, x: np.ndarray) -> np.ndarray:
        return near(x, self.weights[f"{name}.weight"], self.weights[f"{name}.bias"])

    def _layer(self, name: str, x: np.ndarray, cos: np.ndarray, sin: np.ndarray) -> np.ndarray:
        length, width = x.shape
        y = norm(x, self.weights[f"{name}.before_look.weight"])
        y = y + self._near(f"{name}.near", y)
        three = self._linear(f"{name}.ask", y).reshape(length, 3, self.size["heads"], -1).transpose(1, 2, 0, 3)
        query, key, value = three

        def turned(part: np.ndarray) -> np.ndarray:
            a, b = np.split(part, 2, -1)
            return np.concatenate([a * cos - b * sin, a * sin + b * cos], -1)

        scores = turned(query) @ turned(key).transpose(0, 2, 1) / np.float32(query.shape[-1] ** 0.5)
        shares = np.exp(scores - scores.max(-1, keepdims=True))
        y = (shares / shares.sum(-1, keepdims=True)) @ value
        x = x + self._linear(f"{name}.answer", y.transpose(1, 0, 2).reshape(length, width))
        y = norm(x, self.weights[f"{name}.before_think.weight"])
        return x + self._linear(f"{name}.think.2", gelu(self._linear(f"{name}.think.0", y)))

    def read_places(self, letters: np.ndarray, spans: np.ndarray) -> np.ndarray:
        """Like `Normalizer.places`, for one sentence."""
        x = self.weights["sentence.letters.weight"][letters[0]]
        x = x + gelu(self._near("sentence.near", x))
        turn = self.size["width"] // self.size["heads"]
        steps = np.arange(0, turn, 2, dtype=np.float32) / turn
        angle = np.arange(len(x), dtype=np.float32)[:, None] * np.float32(10_000) ** -steps
        for i in range(self.size["layers"]):
            x = self._layer(f"sentence.layers.{i}", x, np.cos(angle), np.sin(angle))
        x = norm(x, self.weights["sentence.last.weight"])
        both = np.concatenate([x[spans[:, 1]], x[spans[:, 2]]], -1)
        return self._linear("place.2", gelu(self._linear("place.0", both)))

    def read_options(self, letters: np.ndarray) -> np.ndarray:
        mask = (letters != 0)[..., None]
        x = self.weights["option.letters.weight"][letters] * mask
        for i in range(2):
            x = (x + gelu(self._near(f"option.near.{i}", x))) * mask
        count = mask.sum(1)
        last = x[np.arange(len(x)), count[:, 0] - 1]
        most = np.where(mask, x, np.float32(-1e4)).max(1)
        return self._linear("option.out", np.concatenate([x.sum(1) / count, most, last], -1).astype(np.float32))
