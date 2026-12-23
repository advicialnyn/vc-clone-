"""Short forms that stand for words: "woj." is "województwo", in the case that the words around it ask for.

languages/<code>/shorts.json has the words and the fixed short forms, languages/<code>/cases.npz the weights that pick a
case. The weights are small whole numbers, one row for each hashed clue: the words before and after, their endings.
"""

import json
import re
from typing import TYPE_CHECKING
from zlib import crc32

import numpy as np

from .rules import SPACE, either

if TYPE_CHECKING:
    from pathlib import Path

TOKEN = re.compile(r"\w+|[^\w\s]")
ROMAN = re.compile("[IVXІХ]+")
# "ХІ ст." has Cyrillic letters for ten and one. "І" and "ХХ" alone are a word and a blank.
CYRILLIC = re.compile(
    r"(?<!\w)(?<![^\W_IVXІХ]-)(?=[IVXІХ]*[ІХ])(?:"
    r"[IVXІХ]+(?= ?(?:[-–—] ?[IVXІХ]+ ?)?(?:ст\.|тис\. до|столі|тисячолі|століт)| (?:вв?\.|век))"
    r"|[IVXІХ]+(?=(?: ?[–—] ?|-)[IVXІХ]{2,}(?!\w))|(?=[VXХ]*[IІ])[IVXІХ]{2,}(?!\w))"
)
LATIN = str.maketrans("ІХ", "IX")
LINK = re.compile(r"(?:https?://|www\.)\S+|[\w.+-]+@[\w-]+(?:\.[\w-]+)+")
# How much of the text on each side the weights have learned from.
BEFORE, AFTER = 80, 60
# A noun has six cases, first for one and then for many, and how much less often a short form stands for many.
SINGULAR, PLURAL = 6, 0.25
GENITIVE = 1


def _shape(token: str) -> str:
    if token[0].isdigit():
        return "#"
    if ROMAN.fullmatch(token):
        return "I"
    if not token[0].isalnum():
        return token
    return "C" if token[0].isupper() else "c"


def _end(token: str, letters: int) -> str:
    return token[-letters:] if token[0].isalpha() else token


def clues(word: str, kind: str, before: str, after: str) -> list[str]:
    """What tells the case of `word` between two texts."""
    last = [t.lower() for t in reversed(TOKEN.findall(before)[-4:])] + ["^"] * 4
    p = [f"#{t[-1]}" if t[0].isdigit() else t for t in last]
    tokens = TOKEN.findall(after)[:4] + ["$"] * 4
    s = [_shape(t) for t in tokens]
    n = [t.lower() if t[0].isalpha() else shape for t, shape in zip(tokens, s, strict=True)]
    found = {
        "w=": word,
        "p1=": p[0],
        "p1w=": f"{p[0]}|{word}",
        "p21=": f"{p[1]}|{p[0]}",
        "p2=": p[1],
        "p3=": p[2],
        "p1e3=": _end(p[0], 3),
        "p1e2=": _end(p[0], 2),
        "p1e1=": _end(p[0], 1),
        "p2e2p1=": f"{_end(p[1], 2)}|{p[0]}",
        "p21e=": f"{_end(p[1], 2)}|{_end(p[0], 2)}",
        "n1=": s[0],
        "n1e3=": _end(n[0], 3),
        "n1e2=": _end(n[0], 2),
        "n2e2=": _end(n[1], 2),
        "n12=": f"{_end(n[0], 2)}|{_end(n[1], 2)}",
        "p1n1=": f"{p[0]}|{_end(n[0], 2)}",
        "p1en1=": f"{_end(p[0], 2)}|{_end(n[0], 2)}",
        "s123=": f"{word}{s[0]}{s[1]}{s[2]}",
        "p1s=": f"{p[0]}{s[0]}{s[1]}",
        "n1w=": n[0],
        "p321=": f"{p[2]}|{p[1]}|{p[0]}",
        "we2n=": f"{word}{_end(n[0], 2)}",
        "p2w=": f"{p[1]}|{word}",
    }
    return [kind + name + value for name, value in found.items()]


class Cases:
    """The words behind the short forms of one language, and which form of them a text asks for."""

    def __init__(self, folder: Path, *, weights: bool = True) -> None:
        data = json.loads((folder / "shorts.json").read_text("utf-8")) if (folder / "shorts.json").exists() else {}
        self.words: dict[str, dict] = data.get("words", {})
        # [what, with what, whether its full stop may end the sentence too]
        self.fixed = [(re.compile(what), by, bool(ends)) for what, by, *ends in data.get("fixed", [])]
        self.weights, self.step = np.zeros((1, 1), np.int8), 1.0
        if self.words and weights:
            with np.load(folder / "cases.npz") as saved:
                self.weights, self.step = saved["table"], float(saved["step"])
        # Before a number, "poz. 5", "rozdz. IV", or one letter, "lit. c". The others stand before a word.
        follows = {
            "number": rf"{SPACE}?\d|{SPACE}[IVX]+(?!\w)",
            "letter": rf"{SPACE}?\d|{SPACE}[IVX]+(?!\w)|{SPACE}[^\W\d_](?![\w.])",
            "word": rf"{SPACE}?[„“\"«'(]?[^\W\d_]",
            "any": r"\W|\d|$",
            # "ul. 3 Maja": the names of streets begin with a number too.
            "street": rf"{SPACE}?\d",
        }
        places: dict[tuple[str, str], list[str]] = {}
        self.named: dict[str, dict[str, str]] = {}
        for name, word in self.words.items():
            side = "letter" if word.get("letters") else "street" if word.get("street") else word["where"]
            if not (after := follows.get(side)):
                continue
            if "next" in word:
                after = f"{SPACE}?(?:{word['next']})"
            behind = "".join(f"(?<!{one})" for one in word.get("not_after", "").split("|") if one)
            for short in word["short"]:
                places.setdefault((behind, after), []).extend([short, short[0].upper() + short[1:]])
                self.named.setdefault(after, {}).update({short: name, short[0].upper() + short[1:]: name})
        # Each with the words its short forms stand for: "гр." is a group before a number and a citizen before a name.
        self.places = [
            (
                # "dr" is no part of "drzwi".
                re.compile(
                    rf"(?<![\w./-]){behind}(?P<short>{either(shorts)})(?:(?<=\.)|(?!\w)){SPACE}?(?={after})"
                    r"(?=(?P<next>[\w„“«\"'(])?)"
                ),
                self.named[after],
            )
            for (behind, after), shorts in places.items()
        ]

    def said(self, text: str) -> str:
        """`text` with the short forms that always stand for the same words written out."""
        if not self.fixed:
            return text
        text = CYRILLIC.sub(lambda m: m[0].translate(LATIN), text)
        links = [m.span() for m in LINK.finditer(text)]

        def write(found: re.Match[str], by: str, ends: bool) -> str:
            if any(a <= found.start() < b for a, b in links):
                return found[0]
            out = found.expand(by)
            if found[0][:1].isupper() and re.search(r"[^\W\d_A-ZА-ЯҐЄІЇ]", found[0]):
                out = out[:1].upper() + out[1:]
            last = found[0].endswith(".") and re.match(r"\s*$|\s+[^\W\d_a-zа-яґєії]\w*[^\W\d_A-Z]", text[found.end() :])
            return f"{out}." if ends and last else out

        for what, by, ends in self.fixed:
            changed = what.sub(lambda m, by=by, ends=ends: write(m, by, ends), text)
            if changed != text:
                text = changed
                links = [m.span() for m in LINK.finditer(text)]
        return text

    def choose(
        self, name: str, before: str, after: str, model: list[tuple[str, float]] | None = None
    ) -> list[tuple[str, float]]:
        """The forms of the word with their shares, the best one first. `model` is what the model says, if anything."""
        word = self.words[name]
        if "part_of" in word and re.search(word["part_of"], before[-BEFORE:]):
            # "ч. 4 ст. 209" is a part of the article.
            return [(word["forms"][GENITIVE], 1.0)]
        rows = [
            crc32(clue.encode()) % len(self.weights)
            for clue in clues(name, word["kind"], before.rsplit("\n", 1)[-1][-BEFORE:], after.split("\n", 1)[0][:AFTER])
        ]
        scores = self.weights[rows].sum(0, dtype=np.int64)[: len(word["forms"])] * self.step
        shares = np.exp(scores - scores.max())
        if len(shares) == 2 * SINGULAR:
            # Short forms mostly stand for one: "у с. Іванівка", "rozdz. 5".
            shares[SINGULAR:] *= PLURAL
        out: dict[str, float] = {}
        for form, share in zip(word["forms"], shares / shares.sum(), strict=True):
            out[form] = out.get(form, 0.0) + float(share)
        if model and len(model) > 1:
            theirs = dict(model)
            out = {form: (share + 1e-4) * (theirs.get(form, 0.0) + 1e-3) ** 0.5 for form, share in out.items()}
            whole = sum(out.values())
            out = {form: share / whole for form, share in out.items()}
        return sorted(out.items(), key=lambda one: -one[1])
