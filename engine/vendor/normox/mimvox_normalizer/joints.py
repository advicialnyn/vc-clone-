"""Two numbers that belong together: "2в1", "3:1", "14. - 16. května", "15.06-30.08", and the inches of 32".

The shapes are the same in every language. The words for them are in additions.json; a language without the words keeps
the text as it is.
"""

import re
from typing import TYPE_CHECKING

from .rules import LETTER, SPACE, ahead, either, quoted
from .shapes import DAYS, MONTHS, YEAR

if TYPE_CHECKING:
    from .language import Language
    from .shapes import Shapes

DASH = rf"{SPACE}?[-–—]{SPACE}?"
DAY, MONTH = r"(?:0?[1-9]|[12]\d|3[01])", r"(?:0?[1-9]|1[0-2])"
# Minutes that a clock often shows and that are months too: "10.05-11.10" may be two hours.
ROUND_MINUTES = {5, 10}
LONGEST_MONTH_DAY = 24
FRACTION = r"(?:\d+[  ])?[1-9]/(?:2|3|4|8|16)"


class Joints:
    def __init__(self, language: Language, shapes: Shapes) -> None:
        self.language, self.shapes = language, shapes
        self.in_one = None
        if one := language.in_one:
            words = "|".join(dict.fromkeys([*one["words"], "in", "In", "IN"]))
            # "5 в 1 классе" counts pupils of the first form, but "2в1" and "2-in-1" have one reading.
            self.in_one = re.compile(
                rf"(?<![\w.,/:-])(?P<many>[2-9]|1\d)(?:(?P<left>{SPACE}|-)?(?:{words})(?P<right>-)?"
                rf"|(?P<apart>{SPACE})(?:{words}){SPACE})1(?![\w/:]|[.,]\d|-\d)(?P<after>{SPACE}{LETTER}+)?"
            )
            self.counts = re.compile(rf"{SPACE}(?:{one.get('counts') or '(?!)'})", re.IGNORECASE)
        self.proportion = None
        if by := language.proportion:
            self.proportion = re.compile(
                rf"(?i)(?<!\w)((?:{by['before']})(?:{SPACE}+{LETTER}+){{0,3}}?:?{SPACE}+\(?)"
                rf"(\d{{1,3}}):(\d{{1,3}}(?:[ .]\d{{3}})+|\d{{1,6}})(?![\w:]|[.,]\d)"
            )
        self.rounds = re.compile(rf"(?<![\w./,-])1/(2|4|8|16|32|64)(?={SPACE}(?:{language.rounds or '(?!)'}))")
        self.at_dot = re.compile(
            rf"(?i)(?<!\w)((?:{either(language.clock_at_dot)}){SPACE})([01]?\d|2[0-3])\.([0-5]\d)(?![\w:/-]|[.,]\d)"
            rf"(?!{SPACE}?(?:(?:{either([*language.scales])})(?!\w)|раз|raz|[xх×*])){shapes.unit}"
        )
        self.label = re.compile(
            rf"(?i)(?<!\w)((?:{language.clock_labels or '(?!)'}){SPACE}?:{SPACE}?)([01]?\d|2[0-3])\.([0-5]\d)"
            rf"(?![\w:/-]|[.,]\d){shapes.unit}"
        )
        # Dates are written with full stops where decimals have a comma.
        self.dotted = language.decimal != "." and bool(language.mark or language.cyrillic)
        months = either(language.months)
        self.dotted_days = re.compile(
            rf"(?<![\w.,:/-])({DAY})\.{DASH}({DAY})\.(?:{SPACE}?({MONTH})\.(?:{SPACE}?({YEAR}|\d\d)(?!\d))?"
            rf"(?![\w]|[.,]\d)|(?={SPACE}?({months}|{LETTER}{{2}})))",
            re.IGNORECASE,
        )
        self.day_months = re.compile(
            rf"(?<![\w.,:/$€£-])({DAY})\.({MONTH})\.?({DASH})({DAY})\.(0[1-9]|1[0-2])\.?(?![\w:/-]|[.,]\d){shapes.unit}"
        )
        self.days_month = re.compile(
            rf"(?<![\w.,:/$€£-])({DAY})([-–—])({DAY})\.(0[1-9]|1[0-2])(?![\w:/-]|[.,]\d){shapes.unit}"
        )
        self.year_apart = re.compile(rf"(?<![\w.,:/$€£-])({DAY})\.(0[1-9]|1[0-2]){SPACE}({YEAR})(?!\d|[.,/]\d)")
        self.clock_word = re.compile(
            rf"(?i)(?<!\w)(?:{either([*language.clock_before])}|\w*час\w*|годин\w*|godz\w*)\W*$"
        )
        year = rf"(?:{SPACE}(?:de{SPACE})?{YEAR}(?:{SPACE}?(?:r|г|р)\.)?)?"
        if language.month_days:
            date = rf"(?:{months}){SPACE}{DAY}(?:,{SPACE}{YEAR})?(?!\d)"
        else:
            # "22 Mai - 12. Juni": a day without its full stop would lose the ordinal.
            dot = r"\." if language.mark and not language.range_case else ""
            date = rf"{DAY}{dot}{SPACE}(?:de{SPACE})?(?:{months})(?!\w){year}"
        self.two_dates = re.compile(rf"(?<![\w.,:/-])({date}){DASH}(?={date})", re.IGNORECASE)
        self.inch = None
        if inch := language.inch:
            sign = rf"(?P<sign>{either(inch['signs'])})"
            self.inch = re.compile(
                rf"(?<![\w\"“”„«°′″'.,/=])(?<![′'°]{SPACE})(?:(?P<part>{FRACTION})|(?P<size>\d{{1,3}}(?:[.,]\d\d?)?)){SPACE}?"
                rf"{sign}(?![\w\"”“'])"
            )

    def prepare(self, text: str) -> str:
        # "14, 000" and "7. 000": no number is "000".
        text = re.sub(r"(?<![\d.,])([1-9]\d{0,2}[.,])[  ](?=000(?!\d|[.,]\d))", r"\1", text)
        if self.in_one:
            text = self.in_one.sub(self._in_one, text)
        if self.proportion:
            text = self.proportion.sub(self._proportion, text)
        if self.language.ratio:
            text = self._scores(text)
        if self.inch:
            text = self.inch.sub(self._inches, text)
        if self.language.clock_at_dot:
            text = self.at_dot.sub(r"\1\2:\3", text)
        if self.language.clock_labels:
            # "Начало: 12.10" may be a day.
            text = self.label.sub(lambda m: m[0] if 0 < int(m[3]) <= MONTHS else f"{m[1]}{m[2]}:{m[3]}", text)
        return self._days(text) if self.dotted else text

    def _in_one(self, found: re.Match[str]) -> str:
        after = found["after"] or ""
        if found["apart"] and self.counts.match(after):
            return found[0]
        language = self.language
        many = language.say(language.counting, int(found["many"])) or found["many"]
        left, right = "-" if found["left"] == "-" else " ", found["right"] or " "
        said = f"{many}{left}{language.in_one['said'].replace(' ', right, 1)}{after}"
        return said if found.start() else language.capital(said)

    def _proportion(self, found: re.Match[str]) -> str:
        language, by = self.language, self.language.proportion
        before = found[1].rstrip(" (:\u00a0").split()[-1].lower()
        if before in language.clock_before and before not in by.get("not_clock", ()):
            return found[0]
        gender = by.get("gender", "masculine")
        table = next(
            (n for n, about in language.tables.items() if about == (False, gender, by.get("case", ""), False)),
            language.first,
        )
        one = language.say(by.get("table", language.counting), int(found[2]))
        other = language.say(table if by.get("case") else language.first, int(re.sub(r"\D", "", found[3])))
        return f"{found[1]}{one} {by['word']} {other}" if one and other else found[0]

    def _scores(self, text: str) -> str:
        """Read "2 : 0" and "19:21-Sieg", which is no time of the day."""
        language = self.language

        def said(found: re.Match[str]) -> str:
            one, two = (language.say(language.first, int(n)) for n in (found[1], found[2]))
            return f"{one} {language.ratio} {two}"

        if language.score_nouns:
            text = re.sub(rf"(?<![\w.,:])(\d{{1,3}}):(\d{{1,3}})(?=-(?:{language.score_nouns}))", said, text)
        named = rf"(?<![\w.,:/-])(?<!{LETTER}\.{SPACE})(\d{{1,2}}){SPACE}:{SPACE}(\d{{1,2}})(?![\w:/%]|[.,]\d)"

        def apart(found: re.Match[str]) -> str:
            before = ahead(text, found.start())
            if not before.strip() or before.endswith("\n") or re.search(language.score_not or "(?!)", before):
                return found[0]
            return said(found)

        return re.sub(named, apart, text)

    # Days.

    def _date(self, day: int, month: int, year: str = "") -> str:
        if len(year) == 2:
            year = "20" + year
        return self.shapes.day_of(day, month, year)

    def _between(self, first: int) -> str:
        """The first day and the dash: "14. - " where a full stop marks an ordinal. The reader says the range word."""
        word = self.language.range_word
        return f"{first}. - " if word and self.language.mark and not self.language.range_case else f"{first}-"

    def _days(self, text: str) -> str:
        text = self.dotted_days.sub(self._dotted_days, text)
        text = self.day_months.sub(self._day_months, text)
        text = self.days_month.sub(self._days_month, text)
        return self.year_apart.sub(
            lambda m: self._date(int(m[1]), int(m[2]), m[3]) + " " * m.string[m.end() : m.end() + 1].isalpha(), text
        )

    def _dotted_days(self, found: re.Match[str]) -> str:
        """Read "14. - 16. května", "11.-14.5.2017" and "14. - 16. století": the first number is an ordinal too."""
        first, second = int(found[1]), int(found[2])
        if first >= second:
            return found[0]
        if not found[3]:
            named = found[5].lower() in {month.lower() for month in self.language.months}
            if not named and not (self.language.mark and self.language.range_word):
                return found[0]
            between = self._between(first)
            return f"{between}{second}{'.' if '.' in between else ''}"
        said = self._between(first) + self._date(second, int(found[3]), found[4] or "")
        # The full stop after the month ends the sentence at the end of a line.
        return said + "." * (not found[4] and not found.string[found.end() :].split("\n")[0].strip())

    def _timed(self, found: re.Match[str]) -> bool:
        return self.clock_word.search(ahead(found.string, found.start())) is not None

    def _day_months(self, found: re.Match[str]) -> str:
        """Read "15.06-30.08" as two days. "10.05-11.10" may be two hours, and then nothing changes."""
        (day, month), (last, until) = ((int(found[a]), int(found[b])) for a, b in ((1, 2), (4, 5)))
        hours = max(day, last) <= LONGEST_MONTH_DAY and {month, until} <= ROUND_MINUTES
        if hours or self._timed(found) or (month, day) == (until, last):
            return found[0]
        return f"{self._date(day, month)} {found[3].strip()} {self._date(last, until)}"

    def _days_month(self, found: re.Match[str]) -> str:
        """Read "20-21.03" as two days of a month."""
        first, second, month = int(found[1]), int(found[3]), int(found[4])
        late = second > LONGEST_MONTH_DAY or month not in ROUND_MINUTES
        if first >= second or second > DAYS or not late or self._timed(found):
            return found[0]
        return f"{self._between(first)}{self._date(second, month)}"

    def dates(self, text: str) -> str:
        """Say the word of a range between two dates: "27 maja 2019 r. do 2 czerwca 2019 r."."""
        word, by = self.language.range_word, self.language.range_by
        if not word:
            return text

        def joined(found: re.Match[str]) -> str:
            before = re.search(rf"({LETTER}+){SPACE}$", ahead(text, found.start()))
            return f"{found[1]} {(before and by.get(before[1].lower())) or word} "

        return self.two_dates.sub(joined, text)

    # Inches.

    def _inches(self, found: re.Match[str]) -> str:
        """Read 32" as inches, unless the quote closes one that was opened before."""
        line, sign = found.string[: found.start()].rsplit("\n", 1)[-1][-200:], found["sign"]
        opened = {
            '"': quoted(line),
            "”": re.search(r"(?:„|(?<!\d)“)[^“”\"]*$", line),
            "“": re.search(r"(?:„|(?<!\d)“)[^“”\"]*$", line),
            "″": re.search(r"[°′'][^\w]*\d*[′']?\s*$", line),
            "''": re.search(r"''[^']*$", line) and not re.search(r"\d''[^']*$", line),
        }
        if opened[sign] or (sign == '"' and opened["”"]):
            return found[0]
        inch = self.language.inch
        return f"{found['part']} {inch['of']}" if found["part"] else f"{found['size']} {inch['word']}"
