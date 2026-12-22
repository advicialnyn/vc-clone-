"""Makes training pairs from the digits of writers, at places that tell by themselves how to read them.

Pairs from numbers written as words miss what nobody writes in words: "ст. 332", "2.1. Вступ", a cell of a table, "the
1982 election". The places come from the reader itself, so the model learns them as it will see them.
"""

import re
from typing import TYPE_CHECKING

from .rules import LETTER, ahead, either
from .text import LONGEST, Finder, parts

if TYPE_CHECKING:
    import random
    from collections import Counter
    from collections.abc import Iterator

    from .language import Key, Language

Place = tuple[int, int, "Key", list[str]]

# Every second number is a new one, so that the model learns the place and not the number.
CHANGED = 0.5
# Lists and tables have the most numbers by far, and years after "in" are in the other pairs already.
KEPT = {"list": 0.05, "run": 0.08, "cell": 0.1, "model": 0.15, "named": 0.25, "latin": 0.25, "colon": 0.3, "note": 0.4}
KEPT |= {"section": 0.5, "dated": 0.3, "in": 0.1, "goods": 0.4}
# A line of a shop or a headline is short and has no sentence in it.
SHORT = 70
SENTENCE = re.compile(r"[.!?;](?:\s|$)")
GOVERNS = 3
# Few people write "1,982 votes", so each such place gives more than one pair.
COUNTS = 3
MONTH = 31
WITH_COMMA = re.compile(r"(?<![\w.,$£€-])([12]),(\d{3})(?![\w%]|[.,-]\d)")


class Digits:
    def __init__(self, language: Language, written: Counter) -> None:
        """`written` tells how often people write numbers of a size beside a word, see `corpus.Counts.digits`."""
        self.language, self.finder, self.written = language, Finder(language), written
        months = either(language.months)
        self.months = re.compile(rf"(?:(?: ?[-–] ?| (?:по|до) )\d\d?)? (?:{months})(?!\w)(?!\s*[-–—|:])", re.IGNORECASE)
        self.named_months = re.compile(rf" (?:{months})(?!\w)", re.IGNORECASE)
        year = language.units.get("duration-year", {"forms": {}})["forms"]
        # "Року" -> the cases of one year: "2015 року" is "дві тисячі п'ятнадцятого року".
        self.year_cases: dict[str, list[str]] = {}
        for key, form in year.items():
            if key.startswith("one|"):
                self.year_cases.setdefault(form, []).append(key[4:])
        # "Року" is a locative too, but people write "у 2015 році".
        self.year_cases = {
            form: ["genitive"] if "genitive" in cases else cases for form, cases in self.year_cases.items()
        }
        counted = {form for unit in language.units.values() for form in unit["forms"].values() if form.isalpha()}
        self.counted = re.compile(rf" (?:{either([*counted, *language.short])})(?!\w)")
        start, end = r"(?:^|\n)[^\w\n]*$", r"\s*(?:$|[\n|;)\]]|[.,](?!\d))"
        nouns, streets = language.numbered, language.streets
        # Kind -> what stands before the number, what after it, the highest new number.
        kinds = {
            "section": (start, r"[.)]*\s*(?=[^\W\d])", 0),
            "list": (start, r"[.)]+\s*(?=[^\W\d])", 40),
            "cell": (r"(?:^|\n|\|)\s*$", r"\s*(?:$|\n|\|)", 5000),
            "colon": (rf"{LETTER}\)?[:=] ?$", end, 5000),
            "note": (r"\[$", r"\]", 99),
            "named": (rf"(?<!\w)(?:{nouns})\.? ?$" if nouns else "", r"(?!\w)", 400),
            "street": (rf"(?<!\w)(?:{streets})[^\d,\n]{{3,35}}(?:, ?| )$" if streets else "", r"(?!\w)", 200),
            # "Су-34" and "Аполлон-11".
            "model": (r"(?<![\w-])[^\W\d_a-zа-яґєії][^\W\d_]*-$", r"(?![\w-]|[:.,]\d)", 300),
            # "Windows 10": a word of another alphabet bends no number.
            "latin": (r"(?<![\w.])[A-Za-z]{2,} $" if language.cyrillic else "", r"(?!\w| ?[-–] ?\d| [а-яґєії])", 900),
        }
        self.month_before = re.compile(rf"(?:{months}) $", re.IGNORECASE)
        self.title = re.compile(rf"(?<=[\w,»”\"] )([A-ZА-ЯҐЄІЇĄĆĘŁŃÓŚŹŻČĎĚŇŘŠŤŮÚŽÝÁÉÍ]{LETTER}{{2,}})[»”\"]? $")
        self.kinds = {
            kind: (re.compile(before), re.compile(after), most)
            for kind, (before, after, most) in kinds.items()
            if before
        }
        self.run = re.compile(r"(?<![\w.,+])\d{1,4}(?:[ -]\d{1,4}){2,}(?![\w.,]?\d)")
        self.score = re.compile(r"(?<![\w.,:–-])(\d\d?)(?:[-–](\d\d?)|:(\d))(?![\w:–-]|[.,]\d| ?[^\W\d_A-ZА-ЯҐЄІЇ])")

    def pairs(self, document: str, rng: random.Random, *, change: bool) -> Iterator[tuple[str, list[Place]]]:
        foreign, years = self.language.letters, bool(self.language.year_span)
        for chunk in self.chunks(document, rng):
            if foreign and foreign.search(chunk):
                continue
            text = self.finder.prepare(chunk)
            if not years:
                pair = self.alone(text, rng, change=change)
                if pair:
                    yield pair
                continue
            for _ in range(COUNTS if change and WITH_COMMA.search(text) else 1):
                if pair := self.years(text, rng, change=change):
                    yield pair

    @staticmethod
    def chunks(document: str, rng: random.Random) -> Iterator[str]:
        """Lines with digits, alone or together with the next ones, as people paste them."""
        held = ""
        for line in (*filter(None, (line.strip() for line in document.split("\n"))), ""):
            if held and (not line or len(held) + len(line) >= LONGEST - 1 or rng.random() < 0.6):
                for first, last in parts(held):
                    chunk = held[first:last].strip()
                    if 3 < len(chunk) < LONGEST and re.search(r"\d", chunk):
                        yield chunk
                held = ""
            held = f"{held}\n{line}" if held and line else held or line

    def alone(self, text: str, rng: random.Random, *, change: bool) -> tuple[str, list[Place]] | None:
        """Numbers that count nothing: of a list, a page, a house, an article of law."""
        # "400 000 000" is one number.
        runs = [m.span() for m in self.run.finditer(text) if not re.fullmatch(r"\d{1,3}(?: \d{3})+", m[0])]
        # "3-1" is a score, and "1-3" may be a range.
        scores = (m for m in self.score.finditer(text) if int(m[1]) >= int(m[2] or m[3]))
        runs += [m.span(i) for m in scores for i in (1, 2, 3) if m[i]]
        edits = []
        for found in self.finder.find(text):
            if not found.key or found.minutes or found.key[0] == "w" or found.key[3] not in {"", "§"}:
                continue
            start, end, key = found.start, found.end, found.key
            if change and (decimal := self._decimal(text[start:end], key, rng)):
                edits.append((start, end, *decimal))
                continue
            if key[3] == "" and (right := self._dated(text, start, end, key)):
                if key[2] and not self._sure(text[start:end], key[2], right):
                    continue
                if rng.random() < KEPT["dated"]:
                    day = (
                        change
                        and key[0] <= MONTH
                        and self.months.match(text[end : end + 40])
                        and rng.random() < CHANGED
                    )
                    if day:
                        key = (rng.randint(1, MONTH), "", "", "")
                        right = self._dated(text, start, end, key)
                    edits.append((start, end, str(key[0]) if day else text[start:end], key, right))
                continue
            kind, most = self._kind(text, start, end, key, runs)
            if not kind or len(self.language.choices(key)) < 2 or rng.random() > KEPT.get(kind, 1):
                continue
            written = text[start:end]
            if change and most and not key[1] and not key[2] and rng.random() < CHANGED:
                # Small ones more often, as everywhere.
                number = min(most, int(most ** rng.random()))
                written, key = str(number), (number, "", "", "")
            right = self._right(key, kind)
            if right and (not key[2] or self._sure(written, key[2], right)):
                edits.append((start, end, written, key, right))
        return self._put(text, edits)

    def _sure(self, written: str, unit: str, right: list[str]) -> bool:
        """Whether the unit is certain: "2300 г." may be a year, and "od 34 dnia" is "od trzydziestego czwartego"."""
        short = written.lstrip("0123456789., \u00a0")
        about = self.language.short.get(short) or self.language.short.get(short.rstrip("."), [])
        if "duration-year" in about and unit != "duration-year":
            return False
        word = short.rstrip(".")
        return word not in self.language.units[unit]["forms"].values() or all(said.endswith(word) for said in right)

    def _dated(self, text: str, start: int, end: int, key: Key) -> list[str]:
        """Days, years and numbers after a word that takes one case: what stands beside them gives the form."""
        language, (number, decimals, unit, _) = self.language, key
        before, after = ahead(text, start), text[end : end + 40]
        dates = bool(language.date_cases)
        if dates and not unit and not decimals and 0 < number <= MONTH and self.months.match(after):
            first = re.sub(r"\d\d? ?[-–] ?$", "", before)
            word = re.search(rf"({LETTER}[\w']*) $", first)
            # "14 жовтня" in a heading may have any case.
            if not word and len(text) < 40:
                return []
            near = word[1].lower() if word else ""
            # "Windows 10 травня" is the name of a thing or a day.
            if language.cyrillic and re.fullmatch(r"[a-z]{2,}", near):
                return []
            case = None if near in language.date_names else language.date_cases.get(near, language.date_cases[""])
            return [said] if case is not None and (said := language.ordinal(number, language.date_gender, case)) else []
        if dates and not unit and not decimals and 1000 < number <= 2100 and number % 100:
            noun = re.match(rf" ({LETTER}+)", after)
            if noun and (cases := self.year_cases.get(noun[1])):
                # "В 2011 году" is no dative, though "к 2011 году" is.
                word = re.search(rf"({LETTER}+) $", before)
                allowed = language.case_after.get(word[1].lower(), []) if word else []
                cases = [case for case in cases if case in allowed] or cases
                return [*{said for case in cases if (said := language.ordinal(number, "masculine", case))}]
            if self.month_before.search(before) and re.match(r"\s*(?:$|[^\w\s-])", after):
                # "30 września 2014"
                return [language.ordinal(number, "masculine", "genitive")]
            title = self.title.search(before)
            if title and not self.named_months.match(f" {title[1]}") and re.match(r"\s*(?:$|[^\w\s-])", after):
                # "Loud Tour 2011" is a name.
                return [language.unbent(number)]
            alone = re.search(r"(?:^|[(|:©\n]|\d{4} ?[-–]) ?$", before)
            if number > 1700 and alone and re.match(r"\s*(?:$|[|\n);,.]| ?[-–] ?\d{4})", after):
                # "(2015)" may be "2015" or "of 2015", but it counts nothing.
                return [language.ordinal(number, "masculine", case) for case in ("", "genitive")]
            return []
        word = re.search(rf"({LETTER}[\w']*) $", before)
        cases = language.case_after.get(word[1].lower(), []) if word else []
        loose = not unit and (number <= MONTH or not re.match(r"\s*(?:$|[),;\n]|\.\s)| (?:до|і|та) ", after))
        if len(cases) != 1 or loose or unit.startswith(("duration-hour", "duration-year", "duration-century")):
            return []
        options = language.options(*key).items()
        about = language.tables
        return [
            said
            for said, tables in options
            if any(about[t][:1] + about[t][2:] == (False, cases[0], False) for t in tables)
        ]

    def _decimal(self, written: str, key: Key, rng: random.Random) -> tuple[str, Key, list[str]] | None:
        """A number with a comma is no section, so with a full stop it shows when "2.5" is "two and a half"."""
        number, decimals, unit, ending = key
        if not self.language.sections or not decimals or unit or ending or "," not in written or rng.random() > CHANGED:
            return None
        section = self.language.section(number, decimals)
        key = (number, decimals, "", "§")
        return written.replace(",", "."), key, [said for said in self.language.choices(key) if said != section]

    def _kind(self, text: str, start: int, end: int, key: Key, runs: list[tuple[int, int]]) -> tuple[str, int]:
        """What tells how to read this number, and the highest number to put there instead."""
        # "Wydanie: 2016 r." is a year and no count of years.
        if 1700 <= key[0] < 2100 and key[2] in {"", "duration-year", "duration-years"}:
            return "", 0
        if any(a <= start and end <= b for a, b in runs):
            return "run", 99 if end - start < 3 else 0
        before, after = ahead(text, start), text[end : end + 40]
        # "Урок 2009 року", "сторінка 5 травня".
        if self.named_months.match(after) or (self.counted.match(after) and not key[2]):
            return "", 0
        for kind, (left, right, most) in self.kinds.items():
            if (kind == "section") > (key[3] == "§") or not left.search(before) or not right.match(after):
                continue
            # "2015" alone may also be "of 2015", and no list is that long.
            # "10.00 Екскурсія" is a time.
            if kind == "section" and len(key[1]) == 2 and not after.startswith("."):
                return "", 0
            if (kind != "named" and 1700 <= key[0] < 2100 and not key[2]) or (kind == "list" and key[0] > 150):
                return "", 0
            return kind, most
        if key[2] and not key[2].startswith("duration") and len(text) < SHORT and not SENTENCE.search(text):
            word = re.search(rf"({LETTER}{{4,}})[\"”»)]?[,:]? $", before)
            # "Czarcie żebro 100 g". Short words are mostly prepositions, which change the case: "z prędkością 90 km/h".
            governed = any(
                len(other) < GOVERNS or other in self.language.case_after
                for other in re.findall(rf"(?<!\w){LETTER}+(?!\w)", before)
                if other.islower()
            )
            if word and not governed and not re.search(r"\w", after[:30]):
                return "goods", 0
        return "", 0

    def _right(self, key: Key, kind: str) -> list[str]:
        language, (number, decimals, unit, ending) = self.language, key
        if ending == "§":
            return [language.section(number, decimals)] if kind in {"section", "named", "latin", "model"} else []
        if not unit:
            said = "" if decimals else language.unbent(number)
            return [said] if said in language.choices(key) else []
        if kind not in {"cell", "colon", "goods"}:
            return []
        # "Ціна: 500 грн" names the price.
        return [
            said
            for said, tables in language.options(*key).items()
            if any(not language.tables[table][0] and not language.tables[table][2] for table in tables)
        ]

    def years(self, text: str, rng: random.Random, *, change: bool) -> tuple[str, list[Place]] | None:
        """Years as people write them, and counts between 1100 and 2099, which some write with a comma."""
        counts = {m.start() - i for i, m in enumerate(WITH_COMMA.finditer(text))}
        text, edits = WITH_COMMA.sub(r"\1\2", text), []
        for found in self.finder.find(text):
            start, end, key = found.start, found.end, found.key
            if not key or key[1:] != ("", "", "") or end - start != 4 or len(self.language.choices(key)) < 2:
                continue
            number, noun = key[0], re.match(rf"[ \u00a0]({LETTER}[\w']*)", text[end:])
            table = self.language.first if start in counts else self.language.year_table
            if start in counts and noun and noun[1].islower():
                # Without a comma 1982 is nearly always a year, 1250 is not.
                new = rng.choice([rng.randint(1101, 1899), number])
            elif start in counts:
                # "He scored 1,982." shows little: without a noun such a number is nearly always a year.
                if change and rng.random() > 1 / COUNTS:
                    continue
                new = number
            elif self._year(text, start, number, noun[1].lower() if noun else "", rng):
                new = rng.choice([number, number, rng.randint(1101, 2060), rng.randint(1800, 2030)])
            else:
                continue
            number = new if change else number
            edits.append((start, end, str(number), (number, "", "", ""), [self.language.say(table, number) or ""]))
        return self._put(text, edits)

    def _year(self, text: str, start: int, number: int, noun: str, rng: random.Random) -> bool:
        if not 1600 < number <= 2060 or not number % 50:
            return False
        before = re.search(rf"({LETTER}[\w']*)[ \u00a0]$", ahead(text, start))
        word = before[1].lower() if before else ""
        if word in self.language.year_before and rng.random() > KEPT["in"]:
            return False
        # Sizes 5 and 6 are 21 to 999, and 7 has the years: "people" follows mostly the first two, "election" the last.
        beside = noun or f"<{word}"
        years, others = self.written[7, beside], self.written[5, beside] + self.written[6, beside]
        return others <= 3 * years + 3

    @staticmethod
    def _put(text: str, edits: list[tuple]) -> tuple[str, list[Place]] | None:
        out, places, position, length = [], [], 0, 0
        for start, end, written, key, right in edits:
            out += [text[position:start], written]
            length += start - position
            places.append((length, length + len(written), key, right))
            length, position = length + len(written), end
        return ("".join([*out, text[position:]]), places) if places else None
