"""Random documents, read and edited in the app in random order: no file is shared, and the M4B has the right order."""

import random
from types import SimpleNamespace

import pytest
from mimvox_engine import book

SEED = 20261224
SCENARIOS = 300
NAMES = ["Ash", "Bell", "Cove", "Dawn", "Elm", "Fire", "Gate", "Hill", "Isle", "June", "King", "Lake", "Moon", "Oak"]

# The edits that are made, and whether the document has chapters of one text.
KINDS = {
    "never edited": ([], False),
    "only splits": (["split"], False),
    "only joins": (["join"], False),
    "removals of read": (["remove read"], False),
    "removals of unread": (["remove unread"], False),
    "removals of both": (["remove read", "remove unread"], False),
    "automatic split and Undo split": (["split in all", "undo"], False),
    "one text twice": ([], True),
    "one text twice, any edits": (["split", "join", "remove read", "remove unread"], True),
    "any edits": (["split", "join", "remove read", "remove unread", "split in all", "undo"], False),
}
ORDERED = list(KINDS)[:7]


class Chapter:
    def __init__(self, parts, title, words):
        self.parts, self.title, self.words = parts, title, words
        self.text = "\n\n".join(f"<{words[p]}>" for p in parts)

    def cut(self, parts, title):
        return Chapter(parts, title, self.words)


def document(rng, twins):
    count = rng.randint(3, 12)
    names = rng.choice([[f"Chapter {n}" for n in range(1, count + 1)], rng.sample(NAMES, count), ["Chapter"] * count])
    same = list(range(count))
    if twins:
        first, second = rng.sample(range(count), 2)
        same[second] = same[first]
    words = {4 * i + k: 4 * same[i] + k for i in range(count) for k in range(4)}
    return [Chapter(range(4 * i, 4 * i + 4), names[i], words) for i in range(count)]


def edited(rng, edit, chapters, before, read):
    """The list and the one Undo split brings back, after ``edit``."""
    if edit == "undo":
        return (before, None) if before else (chapters, before)
    if edit == "join":
        at = rng.randrange(max(1, len(chapters) - 1))
        both = chapters[at : at + 2]
        joined = both[0].cut([p for c in both for p in c.parts], both[0].title)
        return [*chapters[:at], joined, *chapters[at + 2 :]], before
    if edit.startswith("split"):
        can = [i for i, c in enumerate(chapters) if len(c.parts) > 1]
        if not can or (before and edit == "split in all"):
            return chapters, before
        at = rng.choice(can)
        c, half = chapters[at], len(chapters[at].parts) // 2
        parts = [c.cut(c.parts[:half], c.title), c.cut(c.parts[half:], f"{c.title} (2)")]
        if edit == "split in all":
            parts, before = [c.cut([p], f"Part {k}") for k, p in enumerate(c.parts, 1)], chapters
        return [*chapters[:at], *parts, *chapters[at + 1 :]], before
    can = [i for i, c in enumerate(chapters) if (c.text in read) == (edit == "remove read")]
    if not can or len(chapters) == 1:
        return chapters, before
    at = rng.choice(can)
    return [*chapters[:at], *chapters[at + 1 :]], before


def places_in(chapters, texts):
    """Mirrors ``places_in`` and ``split_at`` of crates/desktop/src/ui/book.rs."""
    out = []
    for i, text in enumerate(texts):
        found = [k for k, c in enumerate(chapters) if c.text == text]
        if len(found) < texts.count(text):
            start = 0
            while start < len(chapters):
                end = start
                while end < len(chapters) and chapters[end].text != text and chapters[end].text in text:
                    end += 1
                if end > start and 3 * sum(len(c.text) for c in chapters[start:end]) >= len(text):
                    found.append(start)
                start = max(end, start + 1)
            found = sorted(found + [k for k, c in enumerate(chapters) if c.text != text and text in c.text])
        at = texts[:i].count(text)
        out.append(found[at] + 1 if len(found) == texts.count(text) else None)
    return out


def rows(picked, number=True):
    """Mirrors ``included`` and ``new_chapters`` of crates/desktop/src/ui/book.rs; 0.13.3 starts without numbers."""
    return [{"title": c.title, "text": c.text, "words": 1} | ({"number": n} if number else {}) for n, c in picked]


def in_order(chapters):
    """Whether none plays before one that is wholly before it in the document."""
    return not any(a.parts[0] > b.parts[-1] for i, a in enumerate(chapters) for b in chapters[i + 1 :])


@pytest.fixture
def shelf(monkeypatch, tmp_path):
    """One book in memory: thousands of them are made."""
    kept = {}
    monkeypatch.setattr(book, "_write_book", lambda data, bid, b: kept.update(book=b))
    monkeypatch.setattr(book, "_save_state", lambda data, bid, state: kept.update(state=state))
    monkeypatch.setattr(book, "_load", lambda data, bid: (kept["book"], kept["state"]))
    monkeypatch.setattr(book, "_folder_taken", lambda data, folder: [])
    monkeypatch.setattr(book, "books_dir", lambda data: tmp_path)
    monkeypatch.setattr(book.Path, "mkdir", lambda *args, **kwargs: None)
    return kept


@pytest.mark.parametrize("old", [False, True], ids=["new", "started by 0.13.3"])
@pytest.mark.parametrize("kind", KINDS)
def test_chapters_read_and_edited_at_random(shelf, tmp_path, kind, old):
    edits, twins = KINDS[kind]
    data, fell_back = SimpleNamespace(outputs=tmp_path), 0
    for scenario in range(SCENARIOS):
        rng = random.Random(f"{SEED} {kind} {scenario}")
        chapters, before, read, as_0_13_3 = document(rng, twins), None, [], []
        for turn in range(rng.randint(2, 4)):
            for edit in rng.choices(edits, k=rng.randint(1, 3)) if turn and edits else ():
                chapters, before = edited(rng, edit, chapters, before, {c.text for c in read})
            new = [(n, c) for n, c in enumerate(chapters, 1) if c.text not in {r.text for r in read}]
            picked = [new[i] for i in sorted(rng.sample(range(len(new)), rng.randint(min(1, len(new)), len(new))))]
            if not picked:
                continue
            if read:
                source = book._Source(places_in(chapters, [c.text for c in read]), len(chapters))
                book._add_chapters(data, "b", rows(picked), source=source)
                as_0_13_3 += [(n, c.title) for n, c in picked]
            else:
                total = 0 if old else len(chapters)
                book._create(data, "B", None, None, rows(picked, not old), {"read_titles": False}, total=total)
                as_0_13_3 = [(i, c.title) for i, (_, c) in enumerate(picked, 1)]
                for c in shelf["book"]["chapters"] if old else ():
                    del c["listed"]
            read += [c for _, c in picked]
            kept = shelf["book"]["chapters"]
            where = f"{kind}, {scenario}, reading {turn + 1}"
            assert len({book._same_name(c["file"]) for c in kept}) == len(read), where
            order = book._order(kept)
            if kind not in ORDERED:
                assert sorted(order) == list(range(len(read))), where
            elif len(read) > len(picked) and any(c["number"] is None for c in kept):
                fell_back += 1
                assert order == sorted(range(len(read)), key=lambda i: (as_0_13_3[i], i)), where
            else:
                assert in_order([read[i] for i in order]), where
    if kind in ORDERED:
        assert bool(fell_back) == (kind == "removals of both" or (old and kind == "removals of read"))
