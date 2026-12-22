"""Turns training pairs into number arrays that a graphics card reads fast, and cuts them into batches."""

import json
from collections import Counter
from dataclasses import dataclass
from itertools import islice
from typing import TYPE_CHECKING, Self

import numpy as np

if TYPE_CHECKING:
    from collections.abc import Iterator
    from pathlib import Path

    from .language import Language

MOST_OPTIONS = 64
UNKNOWN = 1


class Letters:
    """Letter -> number. 0 is empty space after a text, 1 is a letter the model does not know."""

    def __init__(self, letters: list[str]) -> None:
        self.letters = letters
        self.numbers = {letter: i for i, letter in enumerate(letters, 2)}

    @classmethod
    def of(cls, pairs: Path, texts: int = 400_000) -> Self:
        counts: Counter = Counter()
        with pairs.open(encoding="utf-8") as lines:
            for line in islice(lines, texts):
                counts.update(json.loads(line)[0])
        return cls([letter for letter, times in counts.most_common(250) if times >= 20])

    def __len__(self) -> int:
        return len(self.letters) + 2

    def encode(self, text: str) -> np.ndarray:
        return np.array([self.numbers.get(letter, UNKNOWN) for letter in text], np.uint8)


@dataclass
class Pairs:
    letters: np.ndarray  # all texts, one after another
    lengths: np.ndarray
    places: np.ndarray  # (text, first letter, last letter)
    options: np.ndarray  # place -> row of `table`
    right: np.ndarray  # place -> one bit for each right option
    table: np.ndarray  # rows of `texts`, -1 after the last option
    texts: np.ndarray  # every option as letters

    def __post_init__(self) -> None:
        self.starts = np.concatenate([[0], np.cumsum(self.lengths, dtype=np.int64)])
        self.first_place = np.searchsorted(self.places[:, 0], np.arange(len(self.lengths) + 1))

    @classmethod
    def load(cls, path: Path) -> Self:
        with np.load(path, allow_pickle=False) as file:
            return cls(**{name: file[name] for name in cls.__dataclass_fields__})

    def save(self, path: Path) -> None:
        np.savez(path, **{name: getattr(self, name) for name in self.__dataclass_fields__})

    def batches(self, letters: int, rng: np.random.Generator | None = None) -> Iterator[np.ndarray]:
        """Texts of similar length together, at most `letters` in a batch. In random order with `rng`."""
        order = rng.permutation(len(self.lengths)) if rng else np.arange(len(self.lengths))
        for at in range(0, len(order), 60_000):
            part = order[at : at + 60_000]
            part = part[np.argsort(self.lengths[part], kind="stable")]
            batches, i = [], 0
            while i < len(part):
                j = i + 1
                while j < len(part) and self.lengths[part[j]] * (j - i + 1) <= letters:
                    j += 1
                batches.append(part[i:j])
                i = j
            if rng:
                rng.shuffle(batches)
            yield from batches

    def batch(self, rows: np.ndarray) -> tuple[np.ndarray, ...]:
        """Letters of the texts, places, letters of the options, which options belong to a place, which are right."""
        width = -(-int(self.lengths[rows].max()) // 16) * 16
        letters, places, index = np.zeros((len(rows), width), np.int64), [], []
        for i, row in enumerate(rows):
            letters[i, : self.lengths[row]] = self.letters[self.starts[row] : self.starts[row + 1]]
            first, last = self.first_place[row], self.first_place[row + 1]
            here = self.places[first:last].copy()
            here[:, 0] = i
            places.append(here)
            index.append(np.arange(first, last))
        at = np.concatenate(index)
        table = self.table[self.options[at]]
        table = table[:, : (table >= 0).sum(1).max()]
        used, which = np.unique(table, return_inverse=True)
        which = which.reshape(table.shape)
        if used[0] < 0:
            used, which = used[1:], which - 1
        texts = self.texts[used]
        texts = texts[:, : max(5, int((texts != 0).sum(1).max()))]
        right = (self.right[at][:, None] >> np.arange(table.shape[1], dtype=np.uint64)) & np.uint64(1)
        return letters, np.concatenate(places).astype(np.int64), texts.astype(np.int64), which, right.astype(bool)


def pack(pairs: Path, language: Language, letters: Letters) -> Pairs:
    known: dict[str, int] = {}
    lowered: list[str] = []
    rows: dict[tuple, int] = {}
    table: list[list[int]] = []
    texts, lengths, places, options, right = [], [], [], [], []
    with pairs.open(encoding="utf-8") as lines:
        for line in lines:
            text, found, _ = json.loads(line)
            used = False
            for start, end, key_list, words in found:
                key = tuple(key_list)
                if key not in rows:
                    rows[key] = len(table)
                    for said in language.choices(key)[:MOST_OPTIONS]:
                        if said not in known:
                            known[said] = len(known)
                            lowered.append(language.fold(said))
                    table.append([known[said] for said in language.choices(key)[:MOST_OPTIONS]])
                row = table[rows[key]]
                # German nouns of units start with a capital letter, the words found in the text are lowered.
                wanted = {language.fold(said) for said in words}
                bits = sum(1 << i for i, said in enumerate(row) if lowered[said] in wanted)
                # A place with one option teaches nothing.
                if not bits or len(row) < 2:
                    continue
                places.append((len(lengths), start, end - 1))
                options.append(rows[key])
                right.append(bits)
                used = True
            if used:
                texts.append(letters.encode(text))
                lengths.append(len(text))
    padded = np.full((len(table), max(map(len, table))), -1, np.int32)
    for i, row in enumerate(table):
        padded[i, : len(row)] = row
    written = np.zeros((len(known), max(map(len, known))), np.uint8)
    for said, i in known.items():
        written[i, : len(said)] = letters.encode(said)
    return Pairs(
        np.concatenate(texts),
        np.array(lengths, np.int32),
        np.array(places, np.int32),
        np.array(options, np.int32),
        np.array(right, np.uint64),
        padded,
        written,
    )
