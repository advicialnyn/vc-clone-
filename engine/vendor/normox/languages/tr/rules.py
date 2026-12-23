"""Turkish writes the ending of a number after an apostrophe: "2014'te" is "iki bin on dörtte"."""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules
from mimvox_normalizer.rules import LETTER, Found, ahead
from mimvox_normalizer.written import from_roman, roman

if TYPE_CHECKING:
    from mimvox_normalizer.language import Language

BACK, FRONT = "aıou", "eiöü"
HARD = "çfhkpsşt"
HIGH = {**dict.fromkeys("aı", "ı"), **dict.fromkeys("ei", "i"), **dict.fromkeys("ou", "u"), **dict.fromkeys("öü", "ü")}
ORDINAL = re.compile(r"[ıiuü]?nc[ıiuü](.*)")
# Borrowed words that take front vowels after a back one.
SOFT = ("saat", "gol")
DATE_RANGE = re.compile(r"(?<![\d.])(\d{1,2}\.\d{1,2}\.\d{4})[-–](?=\d{1,2}\.\d{1,2}\.\d{4}(?!\d))")
# "29/03.2020": a day, a month and a year with two different marks between them.
MIXED_DATE = re.compile(r"(?<![\w./-])(\d{1,2})([./-])(\d{1,2})(?!\2)[./-](\d{4})(?!\w|/\S|[.,]\d)")
# "1/28/2003" has the month first, as there is no month 28.
MONTH_FIRST = re.compile(r"(?<![\w./-])(0?[1-9]|1[0-2])/(1[3-9]|2\d|3[01])/((?:19|20)\d\d)(?!\w|/\S|[.,]\d)")
# The first three letters of each month: "25.Ağu.11", "3 Kas 2020".
MONTH_ABBR = ["Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara"]


class Rules(rules.Rules):
    def __init__(self, language: Language) -> None:
        super().__init__(language)
        upper = {month: month.replace("i", "İ").upper() for month in [*language.months, *MONTH_ABBR]}
        months = "|".join(
            sorted({form for month in language.months for form in (month, upper[month])}, key=len, reverse=True)
        )
        abbr = "|".join(f"{short}|{upper[short]}" for short in MONTH_ABBR)
        # A full stop or a space on both sides, and a year after: "Mar 5" or "5 Mar" alone is no date.
        self.short_month = re.compile(
            rf"(?<![\w.])(\d{{1,2}})(?:\.({abbr})\.(\d{{2}}|\d{{4}})|[ ]({abbr})[ ](\d{{4}}))(?![\w.]|[.,]\d)"
        )
        # "06-07 EKİM": the days of a range with a zero before them.
        self.zero_days = re.compile(rf"(?<![\w.,:/-])0([1-9])([-–])0?([1-9]|[12]\d|3[01])(?= (?:{months})(?!\w))")

    def prepare(self, text: str) -> str:
        """Dates in one shape: "01.01.2012-30.09.2012" with spaces around the dash, "29/03.2020" as "29.03.2020"."""
        text = DATE_RANGE.sub(r"\1 - ", text)
        text = MIXED_DATE.sub(self._mixed, text)
        text = MONTH_FIRST.sub(r"\2.\1.\3", text)
        text = self.short_month.sub(self._short_month, text)
        return self.zero_days.sub(r"\1\2\3", text)

    @staticmethod
    def _mixed(found: re.Match[str]) -> str:
        day, month = int(found[1]), int(found[3])
        return f"{found[1]}.{found[3]}.{found[4]}" if 1 <= day <= 31 and 1 <= month <= 12 else found[0]

    @staticmethod
    def _short_month(found: re.Match[str]) -> str:
        short, year = found[2] or found[4], found[3] or found[5]
        month = next(i for i, name in enumerate(MONTH_ABBR, 1) if short in (name, name.replace("i", "İ").upper()))
        return f"{found[1]}.{month:02}.{year}"

    def finish(self, text: str, place: Found) -> Found:
        """What follows an apostrophe after the digits is the ending of the last word: "5 km'de", "3'üncü"."""
        suffix = re.compile(rf"'({LETTER}+)").match(text, place.end)
        if not suffix or place.minutes:
            return place
        said, letters = place.said, suffix[1].lower()
        if place.key:
            number = place.key[0]
            if (ordinal := ORDINAL.fullmatch(letters)) and not place.key[2] and isinstance(number, int):
                said, letters = self.language.ordinal(number, "", ""), ordinal[1]
            elif place.key[3:] == ("o",):
                said = self.language.say(self.language.first, number) or ""
            else:
                said = next(iter(self.language.choices(place.key)), "")
        if not said:
            return place
        if re.search(rf"{LETTER} \d+\.\d$", ahead(text, place.end)) and not (place.key and place.key[2]):
            # "Endüstri 4.0'a": a version, not the number 4,0.
            said = said.replace(" virgül ", f" {self.language.point} ")
        return Found(place.start, suffix.end(), None, self.attach(said, letters) if letters else said)

    def roman(self, found: re.Match[str], noun: str, dot: int) -> list[Found]:
        text, (start, end), digits = found.string, found.span(), found["digits"]
        number = from_roman(digits)
        if roman(number) != digits:
            return []
        if dot and noun and (len(digits) > 1 or noun.lower() in self.language.roman_before):
            return [Found(start, end + 1, None, self.language.ordinal(number, "", ""))]
        word = re.search(rf"({LETTER}{{3,}}) $", ahead(text, start))
        suffix = re.compile(rf"'{LETTER}").match(text, end)
        if (suffix and digits != "I") or (len(digits) > 1 and word and not word[1].isupper()):
            return [Found(start, end, None, self.language.say(self.language.first, number) or "")]
        return []

    @staticmethod
    def attach(word: str, suffix: str) -> str:
        """The word with a suffix that people wrote after digits or a short form, in the sounds that fit this word."""
        suffix = suffix.replace("İ", "i").replace("I", "ı").lower()
        last = "e" if word.endswith(SOFT) else next((c for c in reversed(word.lower()) if c in BACK + FRONT), "e")
        if word[-1] in BACK + FRONT:
            if suffix[0] in "ae":
                suffix = "y" + suffix
            elif suffix[0] in "ıiuü":
                suffix = ("n" if suffix[1:2] == "n" else "y") + suffix
        elif re.match(r"[yn][aeıiuü]|s[ıiuü](?!z)|ş[ae]|y[dlmsk]", suffix):
            suffix = suffix[1:]
        if suffix[0] in "dt" and suffix[1:2]:
            suffix = ("t" if word[-1] in HARD else "d") + suffix[1:]
        out = ""
        for i, written in enumerate(suffix):
            # "-ki" and "-ken" keep their vowel: "1990'daki", "5'ken".
            fixed = suffix[i - 1 : i + 2] == "ken" or (suffix[max(0, i - 1) : i + 1] == "ki" and i > 2)
            letter = written
            if written in "ae" and not fixed:
                letter = "a" if last in BACK else "e"
            elif written in "ıiuü" and not fixed:
                letter = HIGH[last]
            last = letter if letter in BACK + FRONT else last
            out += letter
        if word.endswith("dört") and out[0] in BACK + FRONT:
            word = word[:-1] + "d"
        return word + out
