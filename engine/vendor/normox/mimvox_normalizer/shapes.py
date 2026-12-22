"""Dates, times, big numbers and signs between numbers, brought to the one form the rest of the program reads.

The shapes are the same in every language. The words for them are in additions.json.
"""

import re
from typing import TYPE_CHECKING

from .rules import LETTER, SPACE, ahead, either

if TYPE_CHECKING:
    from .language import Language

YEAR = r"(?:1[89]|20)\d\d"
# "24.03.16" is 2016 and "03.06.85" is 1985.
CENTURY_ENDS = 35
# From here on a day and a month at the start of a line are no section: "28.2. mi skončila".
SECTIONS = 12
# Stands for "=" while the numbers before it get their form: its word is no noun that they count.
EQUALS = "\ue000"
MONTHS = 12
DAYS = 31
# The languages where big words after a code of money, the month before the day and grouped sizes were checked.
WESTERN = {"de", "en", "es", "fr", "it", "pt", "tr"}
# After these words "08.02.03" and "05/02" are codes.
CODE = re.compile(
    r"(?i)(?<!\w)(?:спеціальн\w*|специальн\w*|код\w*|шифр\w*|верс\w*|номер\w*|rt|rw|ver\w*|no|nr)[.:]? ?$"
)
# A date of numbers right before a time ("2020-01-01 ", "01.01.2020, ") or right after it.
DATE = re.compile(rf"(?:\d{{4}}-\d\d-\d\d|\d\d?[./-]\d\d?[./-]\d{{2,4}})[T,]?{SPACE}?$")
DATE_AFTER = re.compile(rf"{SPACE}?\(?(?:[^\W\d]{{1,3}} )?(?:\d{{4}}-\d\d-\d\d|\d\d?[./-]\d\d?[./-]\d{{2,4}})(?![\d:])")


def codes_of(language: Language) -> list[str]:
    """Money that has a code of three capital letters: "USD", and "INR" where the language lists it."""
    known = ("EUR", "USD", "CHF", "GBP", "PLN", "CZK", *language.money_codes)
    return [s for s in known if s in language.short]


# Words before two days such as "7.07–18.07".
DAYS_OFF = re.compile(
    r"(?i)(?:отпуск|відпуст|канікул|лікарнян|больничн|каникул|(?:^|\s)дн[іи]|період|период|dniach|dniami|urlop|ferie|termin|акці|акци|promocj"
    r"|dovolen|akce|urlaub|ferien)\w*[^\d\n]{0,20}$"
)


class Shapes:
    def __init__(self, language: Language) -> None:
        self.language = language
        months = either(language.months)
        of = r"(?:de |of )?"
        self.zero_day = re.compile(rf"(?<![\w.,:/-])0([1-9])(?=\.? {of}(?:{months})(?!\w))", re.IGNORECASE)
        names: dict[str, list[int]] = {}
        for i, month in enumerate(language.months):
            names.setdefault(month[:3].lower(), []).append(i)
        self.short_months = {short: i[0] + 1 for short, i in names.items() if len(i) == 1 and not language.cyrillic}
        short = either([*self.short_months])
        self.short_month = re.compile(
            rf"(?<![\w.,:/-])(0?[1-9]|[12]\d|3[01]) {of}({short})\.? {of}((?:19|20)\d\d)(?!\d)", re.IGNORECASE
        )
        units = either([short for short in language.short if short != "." and short not in language.short_if])
        ruled = "|".join(
            rf"{re.escape(short)}(?!\w)(?={rule.pattern})"
            for short, rule in language.short_if.items()
            if short in language.short
        )
        self.unit = rf"(?-i:(?!{SPACE}?(?:{units})(?!\w)|{SPACE}?(?:{ruled or '(?!)'})|{SPACE}?[%°$€£]))"
        # "Lc 18,8", "Josué 15:19", "Eb 10,11-14.18": a chapter and its verses after the name of a book of the Bible.
        self.verses = None
        if language.books:
            verse, scales = r"\d{1,3}[a-f]?", either([*language.scales])
            self.verses = re.compile(
                rf"(?<![\w.])((?:{either(language.books)})\.?{SPACE})(\d{{1,3}})[,:]({verse}(?:(?:{SPACE}?[-–]{SPACE}?|[.,]{SPACE}?){verse})*)"
                rf"(?![\d:]|[.,]\d|{SPACE}?(?:{scales})(?!\w)){self.unit}"
            )
        # "EUR 15" and "INR 50" stand before the number.
        codes = either(codes_of(language) or ["EUR"])
        # "Chf 700" is written so too.
        # "USD 20 million": the money stands after the big word.
        big = language.big_words or sorted(set(language.scale_words.values()))
        big = big if language.code in WESTERN else []
        big = [*big, "mil"] if big and language.million_join else big
        self.money = re.compile(
            rf"(?<!\w)((?i:{codes})){SPACE}?(\d+(?:[., ]\d{{3}})*(?:[.,]\d{{1,2}})?)(?![\w.,]*\d)"
            rf"(?P<big>{SPACE}(?:{either(big)})(?!\w))?"
        )
        before = either(sorted(language.clock_before))
        # "alle 2,50 sterline" and "le 3,25 volte" are no times.
        nouns = {f.split()[0] for unit in language.units.values() for f in unit["forms"].values() if f.strip()}
        nouns |= {word for key, word in language.times.items() if key in {"one", "other"}}
        counted = rf"(?!{SPACE}?(?:{either(sorted(nouns))})(?!\w))" if language.clock_comma else ""
        self.clock = re.compile(
            rf"(?<!\w)({before})({SPACE})(\d{{1,2}})[.{',' * language.clock_comma}]([0-5][05])"
            rf"(?!\d|[.,:]\d|\.\w| ?(?:раз|raz)){self.unit}{counted}",
            re.IGNORECASE,
        )
        # "18.45 Concerto" at the start of a line; "2.15 Note" and "12.30 Analisi" may be sections.
        self.line_time = re.compile(
            rf"(?m)(^[ \t]*(?:[-–—•*·|]+[ \t]*)?)(1[3-9]|2[0-3])\.([0-5]\d)(?=[ \t]+[^\W\d_]){self.unit}{counted}"
        )
        after = either(language.clock_after)
        self.clock_word = re.compile(rf"(?<![\d.,:])(\d{{1,2}})\.([0-5]\d)(?={SPACE}?(?:{after})(?!\w))")
        # Where decimals have a comma, "12.00" without money or a unit is a time.
        self.full_hour = re.compile(
            rf"(?<![\w.,:/$€£*-])(?<![$€£xх×] )(\d\d)\.00(?!{SPACE}?[xх×*]|[\w:/-]|[.,]\d){self.unit}"
        )
        # A date right before or after a time: "2020-01-01 00:15:30", "14:52:59 02-06-2014", "5 de marzo 00:15:30".
        self.month_before = re.compile(rf"(?:{months})\.?,?{SPACE}?(?:\d{{4}},?{SPACE}?)?$", re.IGNORECASE)
        self.clock_range = re.compile(
            rf"(?<![\w.,:/])(\d{{1,2}})\.([0-5][05])({SPACE}?[-–—]{SPACE}?)(\d{{1,2}})\.([0-5][05])(?![\w:]|[.,-]\d)"
            rf"{self.unit}"
        )
        self.month_abbr = None
        if language.month_abbr:
            names = {a.lower(): i + 1 for i, abbrs in enumerate(language.month_abbr) for a in abbrs}
            self.abbr_months = names
            short = either(sorted(names, key=len, reverse=True))
            self.month_abbr = re.compile(
                rf"(?<![\w.,/:-])(0?[1-9]|[12]\d|3[01]){SPACE}({short})(?:\.?{SPACE}({YEAR})(?![\w:]|[.,]\d|{SPACE}?[гр]))?"
                rf"(?![\w²³%°/])",
                re.IGNORECASE,
            )
            # "5 лип" alone is "planted 5 lip(s)"; with a year, a full stop or another date beside it, it is a date.
            joint = rf"\.?{SPACE}?(?:[,;]|[-–—]|і|й|и|та|a|až|do|oraz)?{SPACE}?"
            day = rf"(?:0?[1-9]|[12]\d|3[01]){SPACE}(?:{short})(?![\w²³%°/])"
            self.abbr_clear = re.compile(rf"(?:\.|\.?{SPACE}?{YEAR}(?!\d)|{joint}{day})", re.IGNORECASE)
            self.abbr_before = re.compile(rf"{day}{joint}$", re.IGNORECASE)
            # A dateline: "МОСКВА, 21 янв — РАПСИ".
            self.abbr_line = re.compile(rf"(?<![^\W\d_a-zа-яёґєії])[^\W\d_a-zа-яёґєії]{{3,}},{SPACE}$")
        self.clock_noun = None
        if language.clock_nouns:
            self.clock_noun = re.compile(
                rf"(?<![\w.,:])(\d{{1,2}}:[0-5]\d(?::[0-5]\d)?){SPACE}?({either(sorted(language.clock_nouns))})(?!\w)\.?"
            )
        self.slash_word = re.compile(rf"(?<!\w)(?:{either(language.slash_dates)}) $", re.IGNORECASE)
        # "domingo (22/11)", "quarta-feira (11/8)" and "30/11 (Sábado)": a weekday beside a day and a month.
        days = either(language.weekdays)
        self.weekday_before = re.compile(rf"(?<!\w)(?:{days}),?{SPACE}?(?:[(]|[-–]{SPACE})?$", re.IGNORECASE)
        self.day_word = re.compile(rf"(?<!\w)(?:{either(language.day_words)}),?{SPACE}$", re.IGNORECASE)
        # "dal 28/1 al 5/2": two days with their months, and "dal 6/2", which is no fraction.
        self.day_pair = re.compile(
            rf"(?<!\w)((?:{either(language.slash_dates)}) )(\d{{1,2}})/(\d{{1,2}})( (?:al|a|au|até|ao|hasta el|hasta) )"
            rf"(\d{{1,2}})/(\d{{1,2}})(?![\w/%]|[.,-]\d)",
            re.IGNORECASE,
        )
        self.day_one = re.compile(
            r"(?<!\w)((?:dal|al|entro il|il|del|el|le|du|au|até) )(\d{1,2})/([1-9])(?![\w/%]|[.,-]\d| ?[\"″”'])",
            re.IGNORECASE,
        )
        self.weekday_after = re.compile(rf"{SPACE}?(?:[(]|[-–,]{SPACE}?)?(?:{days})(?!\w)", re.IGNORECASE)
        self.per = re.compile(
            rf"(?<=\d)({SPACE}?(?:{either([*language.short])})\.?){SPACE}?/{SPACE}?({either([*language.per_money])})(?![\w/²³])"
        )
        self.per_hundred = re.compile(
            rf"(?<=\d)({SPACE}?(?:{either([*language.short])})\.?){SPACE}?/{SPACE}?(?=100{SPACE}?(?:g|ml|km|m²|г|мл|км|м²)(?!\w))"
        )
        sure = either([short for short in language.short if short not in language.short_if])
        self.two_of_unit = re.compile(rf"(?<![\w.,/:-])(\d{{1,4}})/(?=(\d{{1,4}}){SPACE}?(?:{sure})(?![\w/]))")
        self.per_known = {s.replace(" ", "") for s in language.short if "/" in s}
        # "R$ 29,90/mês" and "$20/mo": the money before the slash.
        money = [
            s
            for s, names in language.short.items()
            if (names[0].startswith("x-") and not s.isalpha()) or s in codes_of(language)
        ]
        self.per_money = re.compile(
            rf"((?:{either(money)}){SPACE}?\d[\d.,]*|\d[\d.,]*{SPACE}?(?:{either(money)}))/({either([*language.per_money])})(?![\w/²³])"
        )

    def dates(self, text: str) -> str:
        if self.verses:
            text = self.verses.sub(self._verses, text)
        return self._dates(self._times(self._numbers(text)))

    def _verses(self, found: re.Match[str]) -> str:
        """Say the chapter and the verses as plain numbers: "Lc 18,8" is "Lc dieciocho ocho", never a decimal."""
        language = self.language
        to = f" {language.range_word} " if language.range_word else " - "
        said = [language.unbent(int(found[2])), " "]
        for part in re.split(rf"({SPACE}?[-–]{SPACE}?|[.,]{SPACE}?)", found[3]):
            if part and part[0].isdigit():
                digits = re.match(r"\d+", part)[0]
                said.append(language.unbent(int(digits)) + (f" {part[len(digits) :]}" if part[len(digits) :] else ""))
            else:
                said.append(to if re.search("[-–]", part) else ", ")
        return found[1] + "".join(said)

    # Numbers.

    def _numbers(self, text: str) -> str:
        """Groups of three digits with the sign of another country: "100.000" in French, "3.500,00" in Polish."""
        text = re.sub(r"(?<=\d)(?=[Ee]uros?(?!\w))", " ", text)
        if money := self.language.dash_money:
            named = rf"{SPACE}?(?:[$€£]|K[čČ]|z[łl]|[A-Z]{{3}}(?!\w)|Euro)"
            dash = rf"(?<![\w,$€£])(?<![$€£] )(?<![A-Z]{{3}} )(\d[\d.]*),[-–—−]{{1,2}}(?![\w-]|{named})"
            text = re.sub(dash, rf"\1 {money}", text)
        text = re.sub(r"(?<=\d)[,.][-–—−]{1,2}(?![\w-])", "", text)
        text = re.sub(r"(?<=\d),[-–—−]{1,2}(?=[^\W\d_])", " ", text)
        # "897,942,1050" and "1.32,1.33" are lists: no number has two commas unless they part groups of three.
        text = re.sub(r"(?<![\w.,])\d+(?:,\d+){2,}(?![\w.,]*\d)", self._list, text)
        text = re.sub(
            r"(?<![\w.,])\d{1,3}\.\d{1,3}(?:,\d{1,3}\.\d{1,3})+(?![\w.,]*\d)", lambda m: m[0].replace(",", ", "), text
        )
        # "EUR 15": the money stands after its number, as it is said.
        text = self.money.sub(self._money, text)
        if self.language.decimal == ".":
            return text
        text = re.sub(r"(?<=\d)(?:\.{2,3}|…)(?=[+−-]?\d)", "-", text)
        groups = r"(?<![\w.,])([1-9]\d{0,2}(?:%s\d{3})+)%s"
        text = re.sub(groups % (r"\.", r"(?=,\d{1,2}(?!\d|[.,]\d))"), lambda m: m[1].replace(".", ""), text)
        return re.sub(groups % (",", r"\.(\d\d)(?!\d|[.,]\d)"), lambda m: f"{m[1].replace(',', '')},{m[2]}", text)

    def _money(self, found: re.Match[str]) -> str:
        """Put the money after its number: "EUR 15" is "15 EUR", "USD 20 millones" is "20 millones de dólares"."""
        language, big = self.language, found["big"]
        if not big:
            return f"{found[2]} {found[1]}"
        noun = language.unit(language.short[found[1].upper()][0], "other", "") or found[1]
        return f"{found[2]}{big} {noun if big.strip() == 'mil' else language.after_million(noun)}"

    def _list(self, found: re.Match[str]) -> str:
        # "1,234,567" and the lakhs of "2,29,631" are one number.
        if re.fullmatch(r"\d{1,3}(?:,\d{3})+|\d{1,2}(?:,\d\d)+,\d{3}", found[0]):
            return found[0]
        return ", ".join(found[0].split(","))

    # Times.

    def _times(self, text: str) -> str:
        """Times with a full stop, where the words beside them or a second time tell that they are times."""
        # "2019-01-17T16:42:25" is a date and a time.
        text = re.sub(r"(?<=\d)T(?=[0-2]\d:[0-5]\d)", " ", text)
        if self.language.hms or self.language.hms_weak:
            # "Zeit 1:11:35" is a duration; "um 10:00:26" and "12:30:15 Uhr" are times of the day.
            clock = rf"(?!{SPACE}?(?:{either(self.language.clock_after)})(?!\w))" if self.language.clock_after else ""
            # "12:30:15 PM" keeps its "PM".
            marker = rf"(?:{SPACE}?([AaPp]\.?[Mm]\.?)(?!\w))?" if self.language.hms_join else ""
            hms = rf"(?<![\d:.,])(\d{{1,2}}):([0-5]\d):([0-5]\d)(?![\d:]|[.,]\d){clock}{marker}"
            text = re.sub(hms, self._hms, text)
        if self.language.hms and self.language.hms_minutes:
            text = re.sub(r"(?<![\d:.,])(\d{1,2}):([0-5]\d)(?![\d:]|[.,]\d)", self._minutes, text)
        text = re.sub(r"(?<![\d:.,])(\d\d:[0-5]\d):00(?![\d:.,])", r"\1", text)
        if self.language.decimal == ".":
            return text
        if self.language.clock_before:
            text = self.clock.sub(self._time, text)
        if self.language.line_times:
            text = self.line_time.sub(r"\1\2:\3", text)
        if self.language.clock_after:
            text = self.clock_word.sub(lambda m: f"{m[1]}:{m[2]}" if int(m[1]) <= 24 else m[0], text)
        # The first hour of "Von 9.00 bis 18:00" and the second one of "8:30 - 10.30".
        to = rf"{SPACE}?(?:[-–—]|{LETTER}{{1,4}}(?={SPACE})){SPACE}?"
        first = rf"(?<![\w.,:/])(\d{{1,2}})\.([0-5][05])(?={to}\d\d?:[0-5]\d(?!\d))"
        text = re.sub(first, lambda m: f"{m[1]}:{m[2]}" if int(m[1]) <= 24 else m[0], text)
        second = rf"(?<![\d:.,])(\d\d?:[0-5]\d{SPACE}?[-–—]{SPACE}?\d{{1,2}})\.([0-5][05])(?![\w:]|[.,-]\d){self.unit}"
        text = re.sub(second, r"\1:\2", text)
        text = self.clock_range.sub(self._time_range, text)
        if self.language.clock_before or self.language.clock_after:
            text = self.full_hour.sub(lambda m: f"{m[1]}:00" if int(m[1]) <= 24 else m[0], text)
        if self.clock_noun:
            # "14:00 год." is "чотирнадцятої години": the word is no abbreviation of a unit here.
            # After "о" it is "о дев'ятій годині", the locative.
            at = self.language.clock_at

            def noun(m: re.Match[str]) -> str:
                word = re.search(rf"({LETTER}+){SPACE}$", m.string[: m.start()])
                return f"{m[1]} {(word and at.get(word[1].lower())) or self.language.clock_nouns[m[2]]}"

            text = self.clock_noun.sub(noun, text)
        return text

    def _hms(self, found: re.Match[str]) -> str:
        """Say "4:28:59", the time of a race, as "vier Stunden achtundzwanzig Minuten neunundfünfzig Sekunden"."""
        language, text = self.language, found.string
        before, after = text[max(0, found.start() - 40) : found.start()], text[found.end() : found.end() + 30]
        near = " ".join(before.split()[-4:] + after.split()[:3])
        hours, minutes, seconds = (int(part) for part in found.groups()[:3])
        # "00:02:27" is no time of the day: a video of two minutes; but "2020-01-01 00:15:30" is just after midnight.
        dated = DATE.search(before) or DATE_AFTER.match(after) or self.month_before.search(before)
        # "um 20:15:00", "at 9:05:10" and "12:30:15 PM" are a time of the day, whatever words stand near.
        word = re.search(rf"({LETTER}+){SPACE}?$", before)
        at = (word and word[1].lower() in language.clock_before | language.hms_at) or (language.hms_join and found[4])
        duration = hours >= 24 or (not at and not hours and minutes + seconds > 0 and not dated)
        # "Zeit 1:11:35" is a race; "Local time: 14:52:59" is a clock: the weak words ask for an hour of one digit.
        duration = duration or (not at and language.hms and language.hms.search(near))
        duration = duration or (not at and language.hms_weak and len(found[1]) == 1 and language.hms_weak.search(near))
        if duration:
            parts = (("hour", hours), ("minute", minutes), ("second", seconds))
            return self._first(before, " ".join(self._counted(u, n) for u, n in parts if n)) or found[0]
        # The clock reads "PM" only right after the minutes: away from them it is said here, as "p.m" is elsewhere.
        # A full stop that the pattern took with "PM." stays: it may end the sentence.
        mark = f" {found[4][0].lower()}.m" + "." * found[4].endswith(".") if language.hms_join and found[4] else ""
        if language.hms_join:
            # "12:30 and fifteen seconds PM": the seconds come before the half of the day, as people say it.
            more = f" {language.hms_join} {self._counted('second', seconds)}" if seconds else ""
            return f"{found[1]}:{found[2]}{more}{mark}" + ("," if DATE_AFTER.match(after) else "")
        # A time of the day has its hour read by the clock, the rest counted: "10:00:26" is "10:00", "zero minutes"
        # and "26 seconds" (a clock alone would lose the zero, or read "04" and "10" as two bare numbers).
        if not seconds:
            return f"{found[1]}:{found[2]}"
        # Where the hour has a word after it ("15:00 ч", "о 10:00 год."), it keeps that word: "пятнадцать часов".
        noun = next(iter(language.clock_nouns), "")
        hour = (f"{found[1]}:00 " + noun).strip()
        if language.clock_nominative and not (word and word[1].lower() in language.clock_before):
            # Without "о" before it, "14:52:59" is "чотирнадцять годин": a count, so the hour and its noun share a case.
            hour = self._first(before, self._counted("hour", hours))
        elif not noun and self._hour_unnamed():
            hour = self._first(before, self._counted("hour", hours))
        said = [
            hour,
            self._counted("minute", minutes) if minutes or seconds else "",
            self._counted("second", seconds),
        ]
        return " ".join(part for part in said if part) + ("," if DATE_AFTER.match(after) else "")

    def _minutes(self, found: re.Match[str]) -> str:
        """Say "Durata 47:17" and "Durée de la vidéo: 8:06" as minutes and seconds; "dure 1:30" is left to the clock."""
        language, text = self.language, found.string
        before = text[max(0, found.start() - 40) : found.start()]
        near = " ".join(before.split()[-6:])
        word = re.search(rf"({LETTER}+){SPACE}?$", before)
        if not language.hms.search(near) or (word and word[1].lower() in language.clock_before | language.hms_at):
            return found[0]
        minutes, seconds = int(found[1]), int(found[2])
        if minutes <= 24 and not language.hms_minutes.search(near):
            return found[0]
        # "dure de 8:30 à 10:00" is a span of the clock.
        if re.match(rf"{SPACE}?(?:[-–—]|{LETTER}{{1,3}}{SPACE})\d", text[found.end() :]):
            return found[0]
        said = self._counted("minute", minutes)
        if seconds:
            said += f"{language.clock_form.get('join', ' ')}{self._counted('second', seconds)}"
        return self._first(before, said)

    def _hour_unnamed(self) -> bool:
        form = self.language.clock_form
        return bool(form) and not form.get("hour") and not form.get("whole")

    def _first(self, before: str, said: str) -> str:
        """Words said here, not by the reader, take the capital of a sentence start ("2016 р. 14" has none)."""
        start = not before.strip() or re.search(r"(?:[!?…]|\w{3,}\.)\s+$", before)
        return self.language.capital(said) if start and said else said

    def _counted(self, unit: str, number: int) -> str:
        """A number in the nominative with the gender of its unit: "eine Minute", "elf Minuten"."""
        language, name = self.language, f"duration-{unit}"
        table = next(
            (
                n
                for n, (ordinal, gender, case, _) in language.tables.items()
                if not ordinal and not case and gender == language.units[name]["gender"]
            ),
            language.first,
        )
        count = language.plural(number or 5)
        said = language.compound(language.say(table, number) or str(number), number, count, "")
        return f"{said} {language.unit(name, count, '')}"

    @staticmethod
    def _time(found: re.Match[str]) -> str:
        # "Ab 10.10" may be a day, but a comma never marks one: "alle ore 10,10".
        hour, minute = int(found[3]), int(found[4])
        if hour > 24 or (0 < minute <= MONTHS and found.string[found.end(3)] != ","):
            return found[0]
        return f"{found[1]}{found[2]}{found[3]}:{found[4]}"

    @staticmethod
    def _time_range(found: re.Match[str]) -> str:
        first, second = int(found[1]), int(found[4])
        days = 0 < int(found[2]) <= MONTHS and 0 < int(found[5]) <= MONTHS
        if max(first, second) > 24 or days:
            return found[0]
        return f"{found[1]}:{found[2]}{found[3]}{found[4]}:{found[5]}"

    # Dates.

    def _dates(self, text: str) -> str:
        language = self.language
        text = self.zero_day.sub(r"\1", text)
        if not language.month_days:
            text = self.short_month.sub(
                lambda m: self.day_of(int(m[1]), self.short_months[m[2].lower()], m[3]),
                text,
            )
        # "26.10-30.11.2009": the first day has no year.
        if language.mark or language.cyrillic:
            text = self._day_ranges(text)
            # Nobody writes a decimal such as 03.02 where decimals have a comma.
            day = r"(?<![\w.,:/-])(0[1-9])\.(0[1-9])(?![\d:/-]|[.,]\d)"
            text = re.sub(day, lambda m: self._full(m, int(m[1]), int(m[2]), ""), text)
        # The year in front: "2018-04-17", "2017/05/08".
        text = re.sub(
            rf"(?<![\d./-])({YEAR})([-/.])(0[1-9]|1[0-2])\2(0[1-9]|[12]\d|3[01])(?![\d/-]|\.\d)",
            lambda m: self._apart(m, self.day_of(int(m[4]), int(m[3]), m[1])),
            text,
        )
        gap = f"{SPACE}?"
        text = re.sub(
            # "в Анапе.21.08.2017" has no space after the sentence.
            rf"(?:(?<![\d./])|(?<=[^\W\d_]{{3}}\.))(?<!\d-)(\d{{1,2}})(?:st|nd|rd|th)?{gap}([./]){gap}(\d{{1,2}}){gap}\2{gap}({YEAR})(?!\d|[./]\d)",
            self._day,
            text,
        )
        text = re.sub(r"(?<![\w./-])(\d{1,2})(-)(\d{1,2})-((?:19|20)\d\d)(?![\w/-])", self._day, text)
        text = re.sub(r"(?<![\w./])(?<!\d-)(\d\d)(\.)(\d\d)\.(\d\d)(?!\d|[./:-]\w)", self._day, text)
        text = re.sub(r"(?<![\w./-])(\d{1,2})(/)(\d{1,2})/(\d\d)(?![\d%]|[./:-]\w)", self._day, text)
        # "08 06 2015" with nothing but spaces: both numbers have two digits, so it is no list of numbers.
        text = re.sub(
            rf"(?<![\w./:,-])(?<!\d )(0[1-9]|[12]\d|3[01])( )(0[1-9]|1[0-2]) ({YEAR})(?![\d%]|[.,]\d)", self._day, text
        )
        if self.month_abbr:
            # "3 дек" and "25 lis" are a day and a month.
            text = self.month_abbr.sub(self._abbr, text)
        if language.mark:
            # "17.listopadu" has no space.
            text = re.sub(rf"(?<![\w.,])(\d{{1,2}}\.)(?=(?:{either(language.months)})(?!\w))", r"\1 ", text)
            text = re.sub(
                rf"(?<![\w.,/-])(0?[1-9]|[12]\d|3[01])\.({gap})(0?[1-9]|1[0-2])\.(?!\w|{SPACE}?\d{{1,2}}\.)",
                self._day_and_month,
                text,
            )
        if language.date.endswith("."):
            # "13.05.2020." at the end: the stop of "р." is enough.
            text = re.sub(rf"({YEAR} {LETTER}\.)\.(?=\s*$)", r"\1", text)
        if language.slash_dates and language.code in WESTERN:
            text = self.day_pair.sub(self._day_pair, text)
            text = self.day_one.sub(self._day_one, text)
        if language.slash_dates:
            text = re.sub(r"(?<![\w./,-])([0-3]?\d)/([01]\d)(?![\w/%]|[.,-]\d)", self._slash_day, text)
        if language.weekdays:
            # "quarta-feira (11/8)" has a month of one digit, and "dia 19-01" a hyphen.
            text = re.sub(r"(?<![\w./,-])([0-3]?\d)([/-])([1-9]|0[1-9]|1[0-2])(?![\w/%-]|[.,]\d)", self._weekday, text)
        return text

    def _day_ranges(self, text: str) -> str:
        """Both ends of "26.10-30.11.2009", "7.07–18.07" and "с 7.07 по 18.07" are dates."""
        month, dash = r"(0[1-9]|1[0-2])", rf"{SPACE}?[-–—]{SPACE}?"
        # A year after the second end is sure enough for a month of one digit. Without a year the same digits may be
        # hours, so a word before them has to speak of days.
        for number, year in ((r"(0?[1-9]|1[0-2])", r"\.(?:\d{4}|\d\d)"), (month, "")):
            first = rf"(?<![\d.,/-])(\d\d?)\.{number}\.?(?={dash}\d\d?\.{number}{year}(?!\d|,\d))"

            def start(found: re.Match[str], *, sure: bool = bool(year)) -> str:
                days = sure or DAYS_OFF.search(ahead(found.string, found.start()))
                return self._full(found, int(found[1]), int(found[2]), "") if days else found[0]

            text = re.sub(first, start, text)
        words = r"(?:[ЗзСсOo]|[Вв]ід|[Оо]т|[Пп]о|[Дд]о|[Oo]d|[Dd]o)"
        both = rf"(?<!\w)({words}) (\d\d?)\.{month}(?=\.? (?:по|до|do) \d\d?\.{month}(?!\d|,\d))"
        text = re.sub(both, lambda m: f"{m[1]} {self.day_of(int(m[2]), int(m[3]), '')}", text)
        months = either(self.language.months)
        last = rf"(?<=[^\W\d])({dash}| (?:по|до|do) )(\d\d?)\.{month}(?!\d|[.,]\d)"

        def end(found: re.Match[str]) -> str:
            if not re.search(rf"\d\.? (?:{months})$", ahead(found.string, found.start())):
                return found[0]
            return f"{found[1]}{self.day_of(int(found[2]), int(found[3]), '')}"

        return re.sub(last, end, text)

    def _weekday(self, found: re.Match[str]) -> str:
        """A day and a month with a weekday beside them, or "dia 19-01" with the word for a day and a leading zero."""
        before = ahead(found.string, found.start())
        if self.weekday_before.search(before) or self.weekday_after.match(found.string, found.end()):
            return self._full(found, int(found[1]), int(found[3]), "")
        if found[2] == "-" and found[3][0] == "0" and self.day_word.search(before):
            return self._full(found, int(found[1]), int(found[3]), "")
        return found[0]

    def _day_pair(self, found: re.Match[str]) -> str:
        """Say both ends of "dal 28/1 al 5/2" as days; "de 1/2 a 3/4" may be two fractions."""
        days = [(int(found[2]), int(found[3])), (int(found[5]), int(found[6]))]
        if not all(1 <= day <= DAYS and 1 <= month <= MONTHS for day, month in days):
            return found[0]
        if all(day < month for day, month in days):
            return found[0]
        one, two = (self.day_of(day, month, "") for day, month in days)
        return f"{found[1]}{one}{found[4]}{two}"

    def _day_one(self, found: re.Match[str]) -> str:
        """Say "dal 6/2" as a day: a fraction is less than one, and "24/7" is no day."""
        day, month = int(found[2]), int(found[3])
        if not month < day <= DAYS or (day, month) == (24, 7):
            return found[0]
        return found[1] + self.day_of(day, month, "")

    def _day(self, found: re.Match[str]) -> str:
        day, month, year = int(found[1]), int(found[3]), found[4]
        if self.language.slash_dates and self.language.code in WESTERN and found[2] == "/" and day <= MONTHS < month:
            # "1/28/2003" has the month first, as there is no month 28.
            day, month = month, day
        if self.language.month_days and (day <= MONTHS or month > MONTHS) and found[2] != ".":
            day, month = month, day
        if len(year) == 2:
            year = ("20" if int(year) <= CENTURY_ENDS else "19") + year
        return self._full(found, day, month, year)

    def _abbr(self, found: re.Match[str]) -> str:
        text = found.string
        if not (
            found[3]
            or found[2].lower() in self.language.month_abbr_alone
            or self.abbr_clear.match(text, found.end())
            or self.abbr_before.search(text[max(0, found.start() - 40) : found.start()])
            or self.abbr_line.search(text[max(0, found.start() - 40) : found.start()])
        ):
            return found[0]
        return self._apart(found, self.day_of(int(found[1]), self.abbr_months[found[2].lower()], found[3] or ""))

    def _slash_day(self, found: re.Match[str]) -> str:
        """Say "le 18/10" and "22/02" are days, "18/10" alone is not."""
        before = ahead(found.string, found.start())
        weekday = self.language.weekdays and (
            self.weekday_before.search(before) or self.weekday_after.match(found.string, found.end())
        )
        if found[2][0] != "0" and not self.slash_word.search(before) and not weekday:
            return found[0]
        return self._full(found, int(found[1]), int(found[2]), "")

    def _full(self, found: re.Match[str], day: int, month: int, year: str) -> str:
        if not (1 <= day <= DAYS and 1 <= month <= MONTHS):
            return found[0]
        if len(found[0]) < len("1.1.2000") + 1 and CODE.search(ahead(found.string, found.start())):
            return found[0]
        return self._apart(found, self.day_of(day, month, year))

    @staticmethod
    def _apart(found: re.Match[str], said: str) -> str:
        """A date right after or before a letter gets a space."""
        text = found.string
        # "24.03.16р." has the word for the year already, and so has Polish "20.05.2017 roku" or "... rok", or
        # Ukrainian "25.06.2023 року", or Russian "25.06.2023 года".
        noun = re.search(r" ([^\W\d_])\.$", said)
        if noun and re.match(rf"\s?{noun[1]}(?:\.|(?:ok(?:u|iem)?|оку|од(?:а|у|ом)?)(?!\w))", text[found.end() :]):
            said = said[: noun.start()]
        left = found.start() > 0 and (text[found.start() - 1].isalpha() or text[found.start() - 1] == ".")
        right = text[found.end() : found.end() + 1].isalpha()
        return " " * left + said + " " * right

    def _day_and_month(self, found: re.Match[str]) -> str:
        """Read "seit 1.7. Pflege" as a day and a month, but not a chapter at the start or "LibreOffice 5.2."."""
        before, after = ahead(found.string, found.start()), found.string[found.end() :]
        line = re.search(r"[^\s|•*(\[-]", before.rsplit("\n", 1)[-1]) is None
        word = re.search(rf"({LETTER}+)[^\w\n]*$", before)
        day, month = int(found[1]), int(found[3])
        if (line and day <= SECTIONS) or (found[2] and not (word or line)) or self._is_number(before):
            return found[0]
        ends = not after.strip() or re.match(r"\s+(?:[^\W\d_a-z]|$)", after)
        capital = after.lstrip()[:1].isupper()
        named = word and word[1][0].isupper() and len(word[1]) > 3 and "," not in before[word.end(1) :]
        if (capital or not after.strip()) and word and named:
            # A name, unless the sentence starts with this word: "Přišel 3.5. Potom odešel".
            first = re.search(r"(?:^|[.!?…]\s+)$", before[: word.start()])
            if not first or not word[1][1:].islower():
                return found[0]
        # German nouns have a capital letter too, so there it does not tell that a sentence starts.
        stop = "." if ends and (not after.strip() or (capital and not self.language.joins_words)) else ""
        return self.day_of(day, month, "") + stop

    @staticmethod
    def _is_number(before: str) -> bool:
        """Whether a chapter, a table or an article is named before the place."""
        return (
            re.search(
                r"(?i)(?:[§№]|(?<!\w)(?:kap|čl|odst|bod|abs|nr|tab|tabulka|obr|art|kapitol\w|verze|version)\.?) ?$",
                before,
            )
            is not None
        )

    def day_of(self, day: int, month: int, year: str) -> str:
        parts = {"MMMM": self.language.months[month - 1], "d": str(day), "y": year}
        shape = self.language.date if year else re.sub(r"(MMMM|d)(?:(?!MMMM|d\b).)*\by\b.*$", r"\1", self.language.date)
        return re.sub(r"\b(?:MMMM|d|y)\b", lambda part: parts[part[0]], shape).strip()

    # Signs.

    def signs(self, text: str) -> str:
        language = self.language
        text = re.sub(rf"(?<=\d){SPACE}?[°º]{SPACE}?([CFСK])(?!\w)", lambda m: "°" + m[1].replace("С", "C"), text)
        # "180oC", with the letter in place of the sign.
        text = re.sub(rf"(?<=\d){SPACE}?[oо][CС](?!\w)", "°C", text)
        if language.per:
            text = self.per_money.sub(lambda m: f"{m[1]} {language.per_money[m[2]]}", text)
            text = self.per.sub(self._per, text)
        if language.per_hundred:
            # "330 kcal/100 g".
            text = self.per_hundred.sub(self._per_hundred, text)
        if language.plus_minus:
            text = re.sub(
                rf"(?<=[\d%])?{SPACE}?(?:±|\+/[-−–]){SPACE}?(?=\d)", f" {language.plus_minus} ", text
            ).lstrip()
        # "Euro 2.400" and "Euro 19,90" are amounts, "Euro 2024" and "Euro 6" are not.
        text = re.sub(
            rf"(?<![\w€])(?<!\d )[Ee]uro{SPACE}(\d{{1,3}}(?:[.]\d{{3}})+(?:,\d\d)?|\d+,\d\d)"
            rf"(?![\w%]|[.,]\d|{SPACE}?[€$])",
            r"\1 €",
            text,
        )
        if not language.between.get("/"):
            text = self.two_of_unit.sub(self._two_of_unit, text)
        if language.number_word:
            text = re.sub(rf"(?<![\w&#])#{SPACE}?(?=\d{{1,8}}(?![\d]))", f"{language.number_word} ", text)
        if language.out_of:
            rating = r"(?<![\w./,:-])(\d{1,3}(?:[.,]\d)?) ?/ ?(5|10|100)(?![\w/%:]|[.,]\d| \d{3}(?!\d))"
            text = re.sub(rating, self._rating, text)
        if language.out_of and language.rated:
            mark = r"(\d{1,2}(?:[.,]\d)?) ?/ ?(\d{1,2})(?![\w/%:]|[.,]\d)"
            rating = rf"(?i)(?<!\w)((?:{language.rated})[^\w\n]{{1,3}}){mark}"
            text = re.sub(rating, self._rated, text)
        if equals := language.between.get("="):
            # "10-3=7" takes away, "10-3" alone is a range.
            text = re.sub(
                rf"(?<![\w.,/-])(\d+(?:[.,]\d+)?) ?[-–−] ?(\d+(?:[.,]\d+)?)(?={SPACE}?={SPACE}?\d)",
                rf"\1 {language.minus} \2",
                text,
            )
            text = re.sub(rf"(?<=[\d)]){SPACE}?={SPACE}?(?=[-−]?\d)", f" {EQUALS} ", text)
            # After units, letters and words too: "1 kg = 1000 g", "x = 27", "1 lusin = 12".
            text = re.sub(r"(?<=[\w)²³%.])[  ]=[  ](?=[-−]?\d)", f" {EQUALS} ", text)
        if language.between:
            text = self._chains(text).replace(EQUALS, equals or "=")
        if not language.between.get("/"):
            # "По 10/30/50 пунктам" is a list.
            text = re.sub(r"(?<![\w./-])(\d+)/(\d+)/(\d+)(?![\w./-])", r"\1, \2, \3", text)
        if plus := language.between.get("+"):
            text = re.sub(rf"(?<=\d){SPACE}?\+(?=\w)", f" {plus} ", text)
            text = re.sub(r"(?<=\d)\+(?!\w)", f" {plus}", text)
            # "4.5 +" and "7 + anos", but not "2 + 2".
            text = re.sub(r"(?<=\d) \+(?=[\"')\]]|[.,;:!?](?:\s|$)|\s*$)", f" {plus}", text)
            text = re.sub(r"(?<=\d) \+ (?=[^\W\d_])", f" {plus} ", text)
            text = re.sub(r"(?<=[^\W\d_])\+(?=\d{1,2}(?!\d))", f" {plus} ", text)
            # "+15 °C" and "+557,5": a plus before a number is "plus", unless it starts a phone number.
            text = re.sub(r"(?<![\w+.,-])\+ ?(?=\d{1,3}(?:[.,]\d+)?(?![\d.,]\d)(?!\s?[-(]?\d))", f"{plus} ", text)
        return text

    def _chains(self, text: str) -> str:
        """Numbers joined by signs have one form each: "130x200 мм", "1+1", "294/20". A unit at the end stays."""
        number = r"\d{1,12}(?:[.,]\d{1,6})?"
        size = rf"{SPACE}?(?:mm|cm|dm|m|мм|см|м|\"|″)(?!\w)\.?"
        signs = {
            "x": rf"(?:{size})?(?:{SPACE}[xXхХ×]{SPACE}|[xXхХ×]{SPACE}?)|\*",
            "+": rf"{SPACE}?\+{SPACE}?",
            "/": rf"{SPACE}?/{SPACE}?",
        }
        after = rf"(?![\w]*[/+:]\d|\d|[.,]\d|{SPACE}\d{{3}}(?!\d))"
        for name, sign in signs.items():
            if word := self.language.between.get(name):
                chain = rf"(?<![\w.,/+-])(?!0[xх]){number}(?:(?:{sign}){number})+{after}"
                text = re.sub(chain, lambda m, sign=sign, word=word: self._chain(m, sign, word), text)
        return text

    def _chain(self, found: re.Match[str], sign: str, word: str) -> str:
        language, out = self.language, []
        case = next((c for name, c in language.between_case.items() if language.between.get(name) == word), "")
        bent = next((n for n, about in language.tables.items() if about[:3] == (False, "masculine", case)), "")
        numbers = re.split(sign, found[0])
        for digits in numbers:
            group = language.groups if language.code in WESTERN else ""
            if group in {".", ","} and re.fullmatch(rf"[1-9]\d{{0,2}}\{group}\d{{3}}", digits):
                # "1.280 x 800" is one thousand two hundred and eighty.
                digits = digits.replace(group, "")  # noqa: PLW2901
            whole, _, decimals = digits.replace(",", ".").partition(".")
            decimals = decimals if decimals.strip("0") else ""
            said = language.say(bent, int(whole), decimals) if case and out else ""
            out.append(said or language.unbent(int(whole), decimals))
        rest = found.string[found.end() :]
        if re.match(rf"{SPACE}?(?:{LETTER}|[%°\"″$€£-])", rest):
            # The last number goes with what follows it.
            out[-1] = numbers[-1]
        said = f" {word} ".join(out)
        before = ahead(found.string, found.start())
        return language.capital(said) if not found.start() or re.search(r"[.!?…]\s+$", before) else said

    def _per(self, found: re.Match[str]) -> str:
        if f"{found[1]}/{found[2]}".replace(" ", "").replace("\u00a0", "") in self.per_known:
            return found[0]
        language = self.language
        money = language.short[found[1].strip(" \xa0.")][0].startswith("x-")
        word = language.per_money[found[2]] if money else language.per.get(found[2], language.per_money[found[2]])
        return f"{found[1]} {word}"

    def _per_hundred(self, found: re.Match[str]) -> str:
        # "17 kWh/100 km" is a unit of its own in some languages.
        whole = re.match(r"100\s?\w+[²³]?", found.string[found.end() :])
        if whole and f"{found[1]}/{whole[0]}".replace(" ", "").replace("\u00a0", "") in self.per_known:
            return found[0]
        return f"{found[1]} {self.language.per_hundred} "

    def _two_of_unit(self, found: re.Match[str]) -> str:
        """Say the first number of "75/35 cm": the second one stays with its unit."""
        if int(found[1]) < 10 and int(found[2]) in {8, 16, 32, 64}:
            # "5/8 in" is a part of an inch.
            return found[0]
        said = self.language.unbent(int(found[1]), "")
        return (said if found.start() else self.language.capital(said)) + " "

    def _rated(self, found: re.Match[str]) -> str:
        """Read "Ocena: 4/6" as four out of six: the word before tells that it is no fraction and no date."""
        language = self.language
        if float(found[2].replace(",", ".")) > int(found[3]) or isinstance(language.out_of, dict):
            return found[0]
        whole, _, decimals = found[2].replace(",", ".").partition(".")
        said = language.say(language.first, int(whole), decimals.strip("0") and decimals) or found[2]
        return f"{found[1]}{said} {language.out_of} {language.say(language.first, int(found[3]))}"

    def _rating(self, found: re.Match[str]) -> str:
        """Read "9/10" as nine out of ten, but "3/5" may be a fraction."""
        got, best = float(found[1].replace(",", ".")), int(found[2])
        if got > best or (best == 5 and got == int(got) and got != best):
            return found[0]
        language, word = self.language, self.language.out_of
        whole, _, decimals = found[1].replace(",", ".").partition(".")
        said = language.say(language.first, int(whole), decimals.strip("0") and decimals) or found[1]
        if not found.start():
            said = language.capital(said)
        if isinstance(word, dict):
            # Czech "ze sta" has a form of the word of its own.
            best_said = word[found[2]]
            return f"{said} {best_said}" if " " in best_said else f"{said} {word['']} {best_said}"
        return f"{said} {word} {language.say(language.first, best)}"
