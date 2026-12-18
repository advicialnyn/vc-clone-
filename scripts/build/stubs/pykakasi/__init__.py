"""Stands in for pykakasi (GPL), which Chatterbox calls to read kanji: the same answer from SudachiPy (Apache-2.0)."""

from __future__ import annotations

from sudachipy import Dictionary, SplitMode


def _hiragana(text: str) -> str:
    return "".join(chr(ord(c) - 0x60) if "ァ" <= c <= "ヶ" else c for c in text)


class kakasi:  # noqa: N801 - pykakasi's own name
    def __init__(self) -> None:
        self._tokenizer = Dictionary(dict="core").tokenizer(mode=SplitMode.C)

    def convert(self, text: str) -> list[dict[str, str]]:
        out = []
        for m in self._tokenizer.tokenize(text):
            reading = m.reading_form()
            # Sudachi has no reading for some symbols and unknown words: they are read as written.
            hira = _hiragana(reading if reading and m.surface().strip() else m.surface())
            out.append({"orig": m.surface(), "hira": hira, "kana": reading or m.surface()})
        return out
