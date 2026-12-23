"""Chinese, Japanese and Korean: no spaces around numbers, and the word after a number decides how it is said.

A language has a subclass in its rules.py, which says a number and names the units that CLDR lacks.
"""

import re
from typing import TYPE_CHECKING, ClassVar

from . import rules
from .east_everyday import Everyday
from .rules import Found, ahead, quoted
from .written import DEVICE, chapter

if TYPE_CHECKING:
    from collections.abc import Callable

    from .language import Language

    Say = Callable[[re.Match[str]], str]

WIDE = {code: code - 0xFEE0 for code in [*range(0xFF10, 0xFF1A), *range(0xFF21, 0xFF3B), *range(0xFF41, 0xFF5B)]}
SQUARE = {
    "㎞": "km",
    "㎝": "cm",
    "㎜": "mm",
    "㎏": "kg",
    "㎎": "mg",
    "㎡": "m²",
    "㎢": "km²",
    "㎥": "m³",
    "㎠": "cm²",
    "㎤": "cm³",
    "㏄": "cc",
    "℃": "°C",
    "℉": "°F",
    "㎖": "ml",
    "㎛": "μm",
    "㎍": "μg",
    "㎉": "kcal",
    "㏈": "dB",
    "㏊": "ha",
    "㎐": "Hz",
    "㎑": "kHz",
    "㎒": "MHz",
    "㎓": "GHz",
    "㎾": "kW",
    "＄": "$",
    "％": "%",
}
ROMAN = {chr(0x2160 + i): i + 1 for i in range(12)}
# How people write the units of CLDR with Latin letters and signs.
SYMBOLS = {
    "length-kilometer": ("km", "KM", "Km"),
    "length-meter": ("m",),
    "length-centimeter": ("cm", "CM"),
    "length-millimeter": ("mm", "MM"),
    "energy-kilojoule": ("kJ",),
    "speed-mile-per-hour": ("mph",),
    "length-micrometer": ("μm", "µm", "um"),
    "length-nanometer": ("nm",),
    "mass-kilogram": ("kg", "KG", "Kg"),
    "mass-gram": ("g",),
    "mass-milligram": ("mg",),
    "mass-microgram": ("μg", "µg"),
    "mass-tonne": ("t",),
    "volume-liter": ("L", "l", "ℓ"),
    "volume-milliliter": ("ml", "mL", "ML"),
    # "125cc" is said with the letters, as an engine is.
    "x-cc": ("cc",),
    "volume-cubic-meter": ("m³", "m3"),
    "volume-cubic-centimeter": ("cm³", "cm3"),
    "area-square-kilometer": ("km²", "km2"),
    "area-square-meter": ("m²", "m2"),
    "area-square-centimeter": ("cm²", "cm2"),
    "area-hectare": ("ha",),
    "temperature-celsius": ("°C",),
    "temperature-fahrenheit": ("°F",),
    "angle-degree": ("°",),
    "concentr-percent": ("%", "percent"),
    "x-percentage-point": ("pct",),
    "concentr-permille": ("‰",),
    "duration-hour": ("h",),
    "duration-minute": ("min",),
    "duration-second": ("s", "sec"),
    "duration-millisecond": ("ms",),
    "speed-kilometer-per-hour": ("km/h", "Km/h", "KM/H", "kph"),
    "speed-meter-per-second": ("m/s",),
    "frequency-hertz": ("Hz", "HZ", "hz"),
    "frequency-kilohertz": ("kHz", "KHz"),
    "frequency-megahertz": ("MHz", "MHZ", "Mhz"),
    "frequency-gigahertz": ("GHz", "GHZ", "Ghz"),
    "digital-kilobyte": ("KB", "kB"),
    "digital-megabyte": ("MB",),
    "digital-gigabyte": ("GB",),
    "digital-terabyte": ("TB",),
    "power-watt": ("W",),
    "power-kilowatt": ("kW", "KW"),
    "power-megawatt": ("MW",),
    "power-gigawatt": ("GW",),
    "energy-kilowatt-hour": ("kWh", "KWh"),
    "x-gigawatt-hour": ("GWh",),
    "energy-kilocalorie": ("kcal", "Kcal"),
    "energy-calorie": ("cal",),
    "electric-volt": ("V",),
    "electric-milliampere": ("mA",),
    "pressure-hectopascal": ("hPa",),
    "pressure-kilopascal": ("kPa", "KPa", "Kpa"),
    "pressure-megapascal": ("MPa", "Mpa", "MPA"),
    "power-horsepower": ("hp", "HP"),
    "length-mile": ("mi",),
    "x-decibel": ("dB",),
    "x-ohm": ("Ω", "Ω", "ohm"),
    "x-milliampere-hour": ("mAh",),
    "x-pascal": ("Pa", "pa"),
    "length-inch": ("inch",),
    "x-kilobit": ("Kb",),
    "x-floz": ("fl. oz.", "fl oz", "fl.oz."),
    "x-megabit": ("Mbps",),
    "x-gigabit": ("Gbps",),
}
# What stands above in a unit such as "mg/L", and below it.
OVER = {
    "mass-kilogram": ("kg",),
    "mass-gram": ("g",),
    "mass-milligram": ("mg",),
    "mass-microgram": ("μg", "µg"),
    "x-millimole": ("mmol",),
    "volume-milliliter": ("ml", "mL"),
    "volume-liter": ("L", "l", "ℓ"),
    "volume-cubic-meter": ("m³", "m3"),
    "volume-cubic-centimeter": ("cm³", "cm3"),
    "energy-kilojoule": ("kJ",),
    "length-millimeter": ("mm",),
    "length-kilometer": ("km",),
}
UNDER = OVER | {
    "volume-deciliter": ("dL", "dl"),
    "duration-second": ("s",),
    "duration-minute": ("min",),
    "duration-day": ("d",),
    "duration-hour": ("h",),
    "area-hectare": ("hm2", "hm²", "ha"),
}
NUMBER = r"(?:\d{1,3}(?:,\d{3})+(?![\d])|\d+)(?:\.\d+)?"
DATE = (
    r"(?<![\w.])(?P<y>[12]\d{3})(?P<s>[-/.]) ?(?P<m>0?[1-9]|1[0-2])(?P=s) ?(?P<d>0?[1-9]|[12]\d|3[01])"
    r"(?![\d]|[-/]\d(?!\d{3}[-/.]\d)|\.\d)"
)
PHONE = (
    r"(?<![\w.-])(?:\+\d{1,3}[ -]?(?:\(?\d{1,4}\)?[ -]?){1,4}\d{2,4}"
    r"|(?:[(（]0\d{1,3}[)）]|0\d{1,3}) ?-? ?\d{3,4} ?[ -] ?\d{3,4}|0\d{1,3}[(（]\d{2,4}[)）]\d{3,4}"
    r"|0\d{1,3}[)）] ?\d{3,4}-\d{4}"
    r"|0\d{1,3}\.\d{3,4}\.\d{4}|\d{3,4}-\d{3,4}-\d{4}|\d{3} ?- ?\d\d ?- ?\d{5}|1[3-9]\d{9})"
    r"(?:[~～〜]\d{1,4})?(?![\d-]|,\d|\.\d)"
)
FOREIGN_DATE = r"(?<![\w./-])(?P<a>\d\d?)/(?P<b>\d\d?)/(?P<y>[12]\d{3})(?![\w/]|[.-]\d)"
ENGLISH_DATE = (
    r"(?<![A-Za-z])(?P<m>(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?"
    r"|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?))\.? "
    r"(?P<d>[12]\d|3[01]|0?[1-9])(?:st|nd|rd|th)?,? (?P<y>[12]\d{3})(?!\d)"
)
HALF_DAY = r"(?<![\w.:])(?P<h>1[0-2]|0?[1-9])(?::(?P<m>[0-5]\d))? ?(?P<half>[AaPp])\.?[Mm](?:\.|(?![A-Za-z\d]))"
HALF_DAY_FIRST = r"(?<![\w.])(?P<half>[AaPp])\.?[Mm]\.? ?:? ?(?P<h>[01]?\d|2[0-4]):(?P<m>[0-5]\d)(?![\d:]|\.\d)"
WEEKDAY = r"[(（] ?(?:[月火水木金土日一二三四五六월화수목금토일]|Mon|Tue|Wed|Thu|Fri|Sat|Sun)"
# Fractions that people write; "7/24" is more likely a day of July.
FRACTIONS = {(1, b) for b in (*range(2, 11), 12, 16, 20, 24, 25)} | {
    *((2, 3), (3, 4), (2, 5), (3, 5), (4, 5), (3, 8), (5, 8), (7, 8), (5, 6), (3, 10))
}
TILDE, DASH = "~～〜", "–—−－-"
# Signs of a part: "2 ¼ 茶匙".
VULGAR = {"½": (1, 2), "⅓": (1, 3), "⅔": (2, 3), "¼": (1, 4), "¾": (3, 4)}
# A letter of these scripts, but no punctuation.
OTHER = r"[々-〇぀-ヿ㐀-鿿가-힣]"
STOP = r"[，。、；！？,;!?\n]|\. "

SHORT_DATE = (
    r"(?<![\w./-])(?P<q>['‘’])?(?P<y>\d\d)(?P<s>[/.])(?P<m>0?[1-9]|1[0-2])(?P=s)"
    r"(?P<d>0?[1-9]|[12]\d|3[01])(?![\w/]|[.-]\d)"
)
# "마 5:3-7", "루카19,41-42" and "Luke 21:20-28".
VERSES = (
    rf"(?<={OTHER}|[A-Za-z])(?P<s> ?)(?P<a>\d{{1,3}})(?::|,(?=[1-9]\d?(?!\d)))(?P<b>\d{{1,3}})"
    rf"(?: ?[{TILDE}{DASH}] ?(?P<c>\d{{1,3}}))?(?![\d:])"
)
DAYS = (
    rf"(?<![\w./:-])(?P<a>\d\d?)/(?P<b>\d\d?) ?[{TILDE}{DASH}] ?"
    r"(?:(?P<c>\d\d?)/)?(?P<d>\d\d?)(?![\w./-])[日일]?"
)

DOTTED_DAYS = (
    rf"(?<![\w./:$€£¥₩-])(?P<a>0[1-9]|1[0-2])\.(?P<b>0[1-9]|[12]\d|3[01]) ?[{TILDE}{DASH}] ?"
    r"(?P<c>0[1-9]|1[0-2])\.(?P<d>0[1-9]|[12]\d|3[01])(?![\w./%-])"
)


def longest(words: object) -> str:
    return "|".join(map(re.escape, sorted(words, key=len, reverse=True))) or "(?!)"


class Rules(Everyday, rules.Rules):
    alone = True
    # The words between two numbers of a range, of a score and of a product, before a number below zero, and between
    # digits and decimals.
    to = score = times = minus = point = ""
    # 0 in a number said digit by digit, and what stands between the groups of a telephone number.
    zero, pause = "", ""
    # What stands between the numbers of an address: "1-24-7".
    hyphen = ""
    # Big numbers in letters after digits: "3万".
    scales = ""
    # What stands between a number and the name of a unit.
    gap = ""
    # A word like the names of units, for rules that look at the word after a number.
    counted = ""
    units: ClassVar[dict[str, str]] = {}  # CLDR's name -> what CLDR lacks or says in another way
    money: ClassVar[dict[str, str]] = {}  # sign -> name
    # Words before or after two numbers that make "3-1" a score.
    scored = "(?!)"
    # What may follow 1 to 12 with a zero in front: "05月".
    padded = "(?!)"
    # After Latin letters, digits are a number only before these words: "RNG3周年", but "iPhone 15" and "A4纸".
    glued = "(?!)"
    # What stands before the number of a house: "길 75-6".
    street = "(?!)"
    # Words for a part of the day, which may stand between "~" and a number.
    parts_of_day = "(?!)"
    # What stands before the chapter and verse of a book: "마 5:3-7".
    books = "(?!)"
    # Words before a number that is said digit by digit: "电话24226963".
    calls = "(?!)"
    # Words after "2/5" that make it a part and no day, and one before.
    parts, about = "(?!)", "(?!)"
    # Words for a time before "~" and a day: "即日起～6/20".
    since = "(?!)"
    # Words after a number below zero at the beginning of a line. Before others stands a hyphen of a list: "-20代".
    cold = "(?!)"
    # Words that are counted. A space between them and the number is for the eye only: "共 5 个".
    spaced = "(?!)"
    # How "am" and "pm" are said.
    halves = ("", "")
    # Words that no number below zero stands before.
    listed = "[代次人名位年月日号號차명년월일]"
    # The name of "mg/L", from the names of "mg" and "L".
    per = ""
    # Whether a year of two digits is said digit by digit.
    short_years = False
    # Words after "16:9" that is no time.
    ratio = "(?!)"
    # Numbers for calling have a dash behind this word: "ICP备156号-2", and so have aeroplanes: "歼-20".
    numbered = "(?!)"
    # A season of two years: "20/21赛季".
    seasons = "(?!)"
    # The words after a chapter and a verse.
    verse = ("", "")
    # Whether "4/1" is a day of April.
    slash_dates = False
    # Whether seconds may have decimals: "20:18:11.54".
    fractions_of_second = False
    # 0 behind the point, if it is not said as in a telephone number: "56.05" is "五十六点〇五".
    zero_after_point = ""
    # Whether a number before Latin letters is said digit by digit: "365bet".
    names_by_digits = False
    # Whether minutes with a zero in front say it: "10点06分".
    zero_of_minutes = False
    # What stands between a whole number and a part: "2又四分之一".
    whole_and = ""
    # "±" before a number, and "2in1", "3in1" and "4in1".
    plus_minus = ""
    in_one: ClassVar[dict[str, str]] = {}
    # Words after "4-4-2" that make it the places of players, said one by one.
    formation = "(?!)"

    def __init__(self, language: Language) -> None:
        super().__init__(language)
        if language.books:
            # More names of the books from additions.json: "루카", "Luke".
            self.books = rf"{self.books}|(?<![A-Za-z가-힣]){longest(language.books)}"
        names = {name: unit["forms"].get("other|", "") for name, unit in language.units.items()} | self.units
        self.short = {s: names[name] for name, shorts in SYMBOLS.items() if names.get(name) for s in shorts}
        self.short |= self.money
        if self.per:
            # A unit of its own keeps its name: "km/h" is a speed.
            self.short = {
                f"{a}/{b}": self.per.format(names[over], names[under])
                for over, many in OVER.items()
                for under, some in UNDER.items()
                if names.get(over) and names.get(under)
                for a in many
                for b in some
            } | self.short
        signs = longest(self.money)

        def one(name: str) -> str:
            return rf"(?P<{name}>{NUMBER})(?P<big_{name}>[{self.scales}]*)"

        def unit(name: str) -> str:
            return rf"(?: ?(?P<unit_{name}>{longest(self.short)})(?:(?<=%)|(?![A-Za-z0-9²³]|[/-][A-Za-z])))?"

        self.places: list[tuple[re.Pattern[str], Say]] = [
            (re.compile(what, re.ASCII), say)
            for what, say in (
                (
                    DATE,
                    self._date,
                ),
                (SHORT_DATE, self._short_date),
                (FOREIGN_DATE, self._foreign_date),
                (ENGLISH_DATE, self._english_date),
                (rf"(?<![\w./-])(?P<a>\d\d?)\.(?P<b>\d\d?)(?= ?{WEEKDAY}[)）])", self._day_in_year),
                (
                    HALF_DAY,
                    self._half,
                ),
                (HALF_DAY_FIRST, self._half_first),
                (
                    r"(?<![\w./$€£¥₩-])(?P<y>19\d\d|20[0-4]\d)\.(?P<m>0[1-9]|1[0-2])(?![\d.%/]|,\d)",
                    self._month_of_year,
                ),
                (r"(?<![\w./-])(?P<a>0[1-9]|1[0-2])-(?P<b>[0-2]\d|3[01])(?![\w./-])", self._day_in_year),
                (VERSES, self._verses),
                (DAYS, self._days),
                (DOTTED_DAYS, self._dotted_days),
                (
                    r"(?<![\w.])(?<!\d:)(?P<h>[01]?\d|2[0-4]):(?P<m>[0-5]\d)(?::(?P<s>[0-5]\d)(?P<f>\.\d{1,3})?)?(?![\d:]|\.\d)",
                    self._time,
                ),
                (rf"(?<![\w.:])(?P<a>{NUMBER}):(?P<b>{NUMBER})(?![\d:])", self._score),
                (r"(?<![\w.:])\d{1,2}(?::\d{1,2}){2,}(?![\d:]|\.\d)", self._ratio),
                (
                    PHONE,
                    self._phone,
                ),
                (r"(?<![\w.-])\d+(?:-\d+)+(?![\d-]|[.,]\d)", self._chain),
                (r"(?<!\w)(?<!\d\.)\d+(?:\.\d+){2,}(?![\w])", self._version),
                (r"(?<![\w./])(?P<a>\d{1,3})/(?P<b>\d{1,4})(?![\w/]|\.\d)(?P<day>[日일](?![本曜]))?", self._fraction),
                (rf"(?P<roman>[{''.join(ROMAN)}])", self._roman),
                (
                    rf"(?:(?P<sign>{signs}) ?)?(?:(?<![A-Za-z0-9)\]])(?P<minus>[{DASH}]))?"
                    rf"(?:(?<![A-Za-z0-9])(?<![A-Za-z]_)|(?<=[A-Za-z])(?={NUMBER}(?:{self.glued})))(?<!\d\.)"
                    + one("a")
                    + unit("a")
                    + rf"(?: ?(?P<to>[{TILDE}{DASH}]) ?(?P<sign_b>{signs})?"
                    + one("b")
                    + rf"(?![\d]|[{DASH}]\d)"
                    + unit("b")
                    + ")?",
                    self._number,
                ),
            )
        ]

    def count(self, number: int, _digits: str, _before: str, _after: str) -> str:
        """The words for a whole number between these texts."""
        return self.language.say(self.language.first, number) or ""

    def links(self, _word: str, _after: str) -> str:
        """What goes between a number and the text after it."""
        return ""

    def prepare(self, text: str) -> str:
        text = text.translate(WIDE)
        # "1100*2000mm" is a product.
        text = re.sub(r"(?<=\d)\*(?=\d)", "×", text)
        text = re.sub(r"(?<![\d.,])(\d+) ?([½⅓⅔¼¾])", lambda m: self.mixed(m[1], *VULGAR[m[2]]), text)
        text = re.sub(r"(?<!\d)[½⅓⅔¼¾]", lambda m: self.fraction(*VULGAR[m[0]]), text)
        for square, letters in SQUARE.items():
            text = re.sub(square + r"(?=\d)", letters + " ", text).replace(square, letters)
        text = self.everyday(text)
        text = re.sub(r"(?<=\d)([/－−])(?=\d)", lambda m: "/" if m[0] == "/" else "-", text.replace("／", "/"))
        text = re.sub(r"(?<=\d) ?(?:-{2,}|―+|—{2,}) ?(?=\d)", "~", text)
        text = re.sub(r"\$(\d[\d.,]*) ?\\?%\$", r"\1%", text).replace("° C", "°C").replace("ﾟC", "°C").replace("∼", "~")
        text = re.sub(r"(?<=\d[)）])°C", self.short.get("°C", "°C"), text)
        text = re.sub(r"(?<![^\s(（|~<>=-])(?<!\d )\.(?=\d{1,3}(?!\d|\.))", "0.", text)
        text = re.sub(r"(#\d+ ?[~～〜]) ?#(?=\d)", r"\1", text)
        # "4, 000": no number is "000".
        text = re.sub(r"(?<![\d.,])([1-9]\d{0,2},) (?=000(?!\d|[.,]\d))", r"\1", text)
        if self.plus_minus:
            text = re.sub(r"(?:±|\+/-) ?(?=\d)", self.plus_minus, text)
        # 32" is a screen, unless the quote closes one that was opened before.
        text = re.sub(
            r"(?<![\w.,°′″\"“”'])(\d{1,3}(?:\.\d)?) ?(?:[\"”″]|'')(?![\w\"”'])", self._inches, text, flags=re.ASCII
        )
        text = re.sub(
            r"(?<![A-Za-z\d.,/-])([2-4])[ -]?in[ -]?1(?![A-Za-z\d/]|[.,]\d)",
            lambda m: self.in_one.get(m[1], m[0]),
            text,
            flags=re.IGNORECASE,
        )
        text = re.sub(r"(?<![A-Za-z])(tel|fax|ver)[.:]?(?=\d)", r"\1 ", text, flags=re.IGNORECASE)
        text = re.sub(r"(?<=\d)：(?=\d)", ":", text)
        text = re.sub(r"(?<=\d)．(?=\d)", ".", text)
        text = re.sub(r"(?<![\d,，./-])([1-9]\d{0,2})，(?=\d{3}(?!\d))", r"\1,", text)
        text = re.sub(
            r"(?<![\w/=.-])(?!0[xX])\d[\d.]*(?: ?[xX×✕✖] ?\d[\d.]*)+",
            lambda m: re.sub(r" ?[xX×✕✖] ?", self.times, m[0]),
            text,
            flags=re.ASCII,
        )
        text = re.sub(rf"(?<!\d)((?:19|20)\d\d)/(\d\d)(?= ?(?:{self.seasons}))", r"\1-\2", text)
        # A unit in brackets: "4.5[m]".
        text = re.sub(rf"(?<=\d) ?\[({longest(self.short)})\]", r"\1", text)
        # "第III章", but the "제" of "경제I면" is a part of a word.
        text = re.sub(r"(第 ?|(?<![가-힣])제 ?)([IVX]+)(?![A-Za-z\d])", lambda m: m[1] + chapter(m[2]), text)
        return re.sub(r"￥(?=\d)", "¥", text)

    def _inches(self, m: re.Match[str]) -> str:
        line = m.string[: m.start()].rsplit("\n", 1)[-1][-200:]
        if quoted(line) or re.search(r"“[^”]*$|[°′'][^\w]*$", line):
            return m[0]
        return f"{m[1]}inch"

    def digits(self, digits: str) -> str:
        """Digit by digit, as telephone numbers and some years are said."""
        return self.gap.join(self.zero if d == "0" else self.count(int(d), d, "", "") for d in digits)

    def amount(self, written: str, big: str, before: str, after: str) -> str:
        """The words for a number as it is written, with a word such as "万" after it."""
        if re.match(rf" (?:{self.spaced})", after):
            after = after[1:]
        whole, _, decimals = written.replace(",", "").partition(".")
        small = len(whole) == 2 and whole[0] == "0" and re.match(self.padded, after)
        if (
            (whole[0] == "0" and len(whole) > 1 and not small)
            or len(whole) > 15
            or (
                "," not in written
                and len(whole) > (9 if re.match(f" ?{OTHER}", big + after) else 7)
                and whole[-3:] != "000"
            )
            or (len(whole) > 2 and not decimals and self._called(written, before, big + after))
        ):
            said = self.digits(whole)
        else:
            said = self.count(int(whole), written, before, big or ("." if decimals else after))
            # "10点06分": the zero is said before minutes and seconds.
            if small and re.match(r"[分秒]", after) and self.zero_of_minutes:
                said = self.zero + said
        if decimals:
            said += (
                self.gap
                + self.point
                + self.gap
                + self.digits(decimals).replace(self.zero, self.zero_after_point or self.zero)
            )
        return said + big

    def _called(self, written: str, before: str, after: str) -> bool:
        """Numbers that name a thing: of a telephone, in a code "SDNM-234" and with hidden digits "17****485"."""
        if "," in written:
            return False
        code = not written.endswith("00") and re.search(r"[A-Z]{2}[- ]$" if len(written) > 4 else r"[A-Z]{2}-$", before)
        # "INSPIRE-2017" is a name and its year.
        if code and re.search(r"[A-Z]{5}-$", before) and re.fullmatch(r"(?:19|20)\d\d", written):
            code = None
        called = re.search(
            rf"(?:{self.calls})(?:[号號][码碼]|番号|번호|[\s:：.|()（）はㅡ은는是为為“”\"「『]){{0,4}}$", before
        )
        named = called and (len(written) > 4 or not re.match(OTHER, after))
        if len(written) > 4 and re.match(r"_\d", after):
            return True
        file = len(written) > 3 and before.endswith("_") and not re.match(OTHER, after)
        return bool(code or named or file or before.endswith("**") or after.startswith("**"))

    def with_unit(self, said: str, unit: str) -> str:
        if not unit:
            return said
        name = self.short[unit]
        return name.replace("{}", said) if "{}" in name else f"{said}{self.gap}{name}"

    def fixed(self, text: str) -> list[Found]:
        out: list[Found] = []
        taken = bytearray(len(text) + 1)
        for pattern, say in self.places:
            at = 0
            while m := pattern.search(text, at):
                start, end = m.span()
                if any(taken[start:end]) or not (said := say(m)):
                    # The end of this one may be the start of another: "9:00 ~ 10월 24일".
                    at = start + 1
                    continue
                at = max(end, start + 1)
                if said[0] in DASH:
                    # A hyphen, no minus: "1月1日-3日".
                    start, said = start + 1, said[1:]
                if say == self._number and re.match(rf" (?:{self.spaced})", text[end:]):
                    # "共 5 个": spaces around digits are for the eye only.
                    start -= re.search(rf"{OTHER} $", text[max(0, start - 2) : start]) is not None
                    end += 1
                taken[start:end] = b"\1" * (end - start)
                out.append(Found(start, end, None, said))
        return sorted([*out, *self._tildes(text, out)])

    def _tildes(self, text: str, places: list[Found]) -> list[Found]:
        """A range whose first number has a word of its own: "2010年〜2014年"."""
        starts = {place.start for place in places}
        marks = (
            rf"(?<={OTHER}|[)）\dA-Za-z]) ?[{TILDE}{DASH}] ?(?=((?:{self.parts_of_day}|第) ?)?[\d$€£¥₩]|[AaPp]\.?[Mm])"
        )
        marks = re.finditer(marks, text)
        out = []
        for m in marks:
            near = re.search(
                rf"\d:\d\d$|\d{{4}}([-/.])\d\d?\1\d\d?$|\d{{4}}\.(?:0[1-9]|1[0-2])$|(?:{self.since})$|[半数數][年日月天周週]"
                rf"|\d ?{OTHER}{{1,3}}(?: ?[(（]{OTHER}{{1,3}}[)）])?$",
                text[max(0, m.start() - 12) : m.start()],
            )
            # "6B～7A": a number and a letter on both sides.
            lettered = re.search(r"\d[A-Za-z]{1,2}$", text[max(0, m.start() - 4) : m.start()]) and re.match(
                r"\d+[A-Za-z]", text[m.end() :]
            )
            if re.match(r"[A-Za-z]", text[max(0, m.start() - 1) : m.start()]) and not lettered:
                continue
            if (near or lettered) and m.end() + len(m[1] or "") in starts:
                code = m[0] in DASH and re.search(rf"(?:{self.numbered})$", text[max(0, m.start() - 4) : m.start()])
                same = code and re.match(rf"\d+ ?{code[0][-1]}", text[m.end() :])
                out.append(Found(*m.span(), None, self.hyphen if code and not same else self.to))
        return out

    def _date(self, m: re.Match[str]) -> str:
        return self.day(m["y"], int(m["m"]), int(m["d"]))

    def day(self, year: str, month: int, day: int) -> str:
        if len(year) == 2 and (year[0] == "0" or self.short_years):
            return f"{self.digits(year)}年" + self.month_day(month, day)
        parts = ((year, int(year), "年"), (str(month), month, "月"), (str(day), day, "日"))[: 3 if day else 2]
        return "".join(self.count(number, digits, "", sign) + sign for digits, number, sign in parts)

    def _short_date(self, m: re.Match[str]) -> str:
        """As in "16/12/13" and "'04.3.5". A version has no zeros in front: "10.2.1"."""
        year, written = int(m["y"]), len(m["m"]) == len(m["d"]) == 2
        if not m["q"] and not (written and (m["s"] == "/" or 13 <= year <= 40 or year < 10 or year > 90)):
            return ""
        return self.day(m["y"], int(m["m"]), int(m["d"]))

    def _foreign_date(self, m: re.Match[str]) -> str:
        """The year last: "8/14/2020"."""
        a, b = int(m["a"]), int(m["b"])
        month, day = (a, b) if a <= 12 else (b, a)
        return self.day(m["y"], month, day) if 1 <= month <= 12 and 1 <= day <= 31 else ""

    def _english_date(self, m: re.Match[str]) -> str:
        month = "janfebmaraprmayjunjulaugsepoctnovdec".index(m["m"][:3].lower()) // 3 + 1
        return self.day(m["y"], month, int(m["d"]))

    def _half(self, m: re.Match[str]) -> str:
        """As in "11 am" and "9:30 PM"."""
        said = self.time(int(m["h"]), int(m["m"] or 0), None)
        named = re.search(rf"(?:{self.parts_of_day}) ?$", ahead(m.string, m.start()))
        return said if named else self.half_of_day(int(m["h"]) % 12 + 12 * (m["half"] in "Pp")) + self.gap + said

    def _half_first(self, m: re.Match[str]) -> str:
        hour = int(m["h"])
        said = self.time(hour, int(m["m"]), None)
        if hour > 12 or re.search(rf"(?:{self.parts_of_day}) ?$", ahead(m.string, m.start())):
            return said
        return self.half_of_day(hour % 12 + 12 * (m["half"] in "Pp")) + self.gap + said

    def half_of_day(self, hour: int) -> str:
        return self.halves[hour >= 12]

    def _month_of_year(self, m: re.Match[str]) -> str:
        # The end of a range has a word right behind it: "2004.11—2004.12铁道部".
        ends = re.search(rf"[{TILDE}{DASH}] ?$", m.string[max(0, m.start() - 3) : m.start()])
        if not ends and re.match(rf" ?(?:{longest(self.short)}|{OTHER})", m.string[m.end() :]):
            return ""
        return self.day(m["y"], int(m["m"]), 0)

    def _day_in_year(self, m: re.Match[str]) -> str:
        a, b = int(m["a"]), int(m["b"])
        sure = ("." in m[0] or re.match(r" \d\d?:\d\d", m.string[m.end() :])) and 1 <= a <= 12 and b <= 31
        zeros = "0" in (m["a"][0], m["b"][0])
        if not b or not (sure or (zeros and b != a + 1 and not re.match(OTHER, m.string[m.end() :]))):
            return ""
        return self.month_day(a, b)

    def _days(self, m: re.Match[str]) -> str:
        """Two days with a stroke: "11/04~11/26"."""
        a, b, c, d = (int(m[name] or 0) for name in "abcd")
        if not (1 <= a <= 12 and 1 <= b <= 31 and c <= 12 and 1 <= d <= 31) or not (c or (self.slash_dates and d > b)):
            return ""
        if {(a, b), (c, d)} <= FRACTIONS and m[0][-1] not in "日일" and "0" not in (m["a"][0], m["b"][0]):
            return ""
        last = self.month_day(c or a, d)
        return self.month_day(a, b) + self.to + (last if c else last.partition("月")[2])

    def _dotted_days(self, m: re.Match[str]) -> str:
        """Two days with a point, each of two digits: "05.31~06.12"."""
        a, b, c, d = (int(m[name]) for name in "abcd")
        # Two decimals would be as likely without a zero in front.
        if "0" not in (m["a"][0], m["c"][0]) or (a, b) == (c, d):
            return ""
        return self.month_day(a, b) + self.to + self.month_day(c, d)

    def _verses(self, m: re.Match[str]) -> str:
        book = re.search(rf"(?:{self.books})$", ahead(m.string, m.start()))
        # A comma takes a full name: "약 1,2명" are one or two.
        if not book or ("," in m[0] and len(book[0]) < 2):
            return ""
        chapter, verse = self.verse
        a, b, c = (m[name] and self.language.say(self.language.first, int(m[name])) for name in "abc")
        return f"{m['s']}{a}{chapter}{self.gap}{b}{verse}" + (f"{self.to}{c}{verse}" if c else "")

    def _time(self, m: re.Match[str]) -> str:
        if re.search(rf"\n ?(?:{self.ratio})", self._near(m)):
            return ""
        if m["h"] != "0" and len(m["h"]) == 1 and m["m"][0] == "0" and re.search(self.scored, self._near(m)):
            return ""
        if m["f"] and not self.fractions_of_second:
            return ""
        return self.time(int(m["h"]), int(m["m"]), m["s"] and m["s"] + (m["f"] or ""))

    def time(self, hour: int, minute: int, second: str | None) -> str:
        raise NotImplementedError

    @staticmethod
    def _near(m: re.Match[str]) -> str:
        """What stands around a place in the same part of the sentence."""
        before, after = m.string[max(0, m.start() - 12) : m.start()], m.string[m.end() : m.end() + 8]
        return re.split(STOP, before)[-1] + "\n" + re.split(STOP, after)[0]

    def _score(self, m: re.Match[str]) -> str:
        # "30:05" is a length of minutes and seconds: no clock has 30 hours, and no score a zero in front.
        if (
            re.fullmatch(r"[3-5]\d", m["a"])
            and re.fullmatch(r"0\d", m["b"])
            and not re.search(self.scored, self._near(m))
        ):
            return self.duration(int(m["a"]), int(m["b"]))
        # "ISO 14971:2019" has its year behind the colon.
        year = re.fullmatch(r"19\d\d|20[0-4]\d", m["b"]) and len(m["a"]) > 3
        return self.amount(m["a"], "", "", "") + (self.pause if year else self.score) + self.amount(m["b"], "", "", "")

    def duration(self, minute: int, second: int) -> str:
        said = f"{self.count(minute, '', '', '分')}分"
        return said + (f"{self.count(second, '', '', '秒')}秒" if second else "")

    def _ratio(self, m: re.Match[str]) -> str:
        """A ratio such as "4:2:4", but no time: "1:02:03"."""
        parts = m[0].split(":")
        if all(len(part) == 2 for part in parts[1:]):
            return ""
        return self.score.join(self.count(int(part), part, "", "") for part in parts)

    def _phone(self, m: re.Match[str]) -> str:
        number, tilde, last = re.match(rf"([^{TILDE}]*)([{TILDE}]?)(\d*)", m[0]).groups()
        said = self.pause.join(self.digits(part) for part in re.findall(r"\d+", number))
        return said + (self.to + self.digits(last) if tilde else "")

    def _chain(self, m: re.Match[str]) -> str:
        """Numbers with hyphens between them: of an account, of a telephone or of a house."""
        parts = m[0].split("-")
        if any(len(part) > 6 or (part[0] == "0" and len(part) > 2) for part in parts):
            return self._phone(m)
        if len(parts) == 2:
            return ""
        if any(len(part) > 3 or (part[0] == "0" and len(part) > 1) for part in parts):
            return self._phone(m)
        if all(len(part) == 1 for part in parts) and re.match(rf"[の의]? ?(?:{self.formation})", m.string[m.end() :]):
            # The places of players: "4-4-2 포메이션".
            return self.gap.join(self.count(int(part), part, "", "") for part in parts)
        return self.hyphen.join(self.count(int(part), part, "", "") for part in parts)

    def _version(self, m: re.Match[str]) -> str:
        return f"{self.gap}{self.point}{self.gap}".join(
            self.count(int(part), part, "", "")
            if len(part) < 3 and (part[0] != "0" or part == "0")
            else self.digits(part)
            for part in m[0].split(".")
        )

    def _fraction(self, m: re.Match[str]) -> str:
        a, b = int(m["a"]), int(m["b"])
        before, after = m.string[max(0, m.start() - 12) : m.start()], m.string[m.end() : m.end() + 12]
        if re.match(rf" ?(?:{self.seasons})", after) and b == (a + 1) % 100:
            return self.season(m["a"], m["b"])
        if 1 <= a <= 12 and 1 <= b <= 31 and not re.match(rf" ?(?:{self.parts})", after):
            sure = m["day"] or "0" in (m["a"][0], m["b"][0]) or re.match(rf" ?(?:{WEEKDAY}|\d\d?:\d\d)", after)
            days = [(int(c), int(d)) for c, d in re.findall(r"(?<![\d/])(\d\d?)/(\d\d?)(?![\d/])", f"{before} {after}")]
            listed = any(0 < c <= 12 and 0 < d <= 31 and c != d and (c, d) not in FRACTIONS for c, d in days)
            likely = (a != b or self.slash_dates) and ((a, b) not in FRACTIONS or listed)
            if sure or (likely and not re.search(rf"[A-Za-z] ?$|(?:{self.about}) ?$", before)):
                return self.month_day(a, b)
        return self.fraction(a, b) + (m["day"] or "") if 0 < a < b and not 1900 <= b < 2100 else ""

    def mixed(self, whole: str, a: int, b: int) -> str:
        """A whole number and a part: "2 ¼"."""
        return f"{self.count(int(whole), whole, '', '')}{self.whole_and}{self.fraction(a, b)}"

    def season(self, a: str, b: str) -> str:
        return f"{self.count(int(a), '', '', '')}{self.gap}{self.count(int(b), '', '', '')}"

    def month_day(self, month: int, day: int) -> str:
        return f"{self.count(month, '', '', '月')}月{self.count(day, '', '', '日')}日"

    def fraction(self, a: int, b: int) -> str:
        return f"{self.count(b, '', '', '')}分の{self.count(a, '', '', '')}"

    def _roman(self, m: re.Match[str]) -> str:
        return self.count(ROMAN[m["roman"]], "", "第", "")

    def below_zero(self, said: str, _unit: str) -> str:
        return self.minus + said

    def _number(self, m: re.Match[str]) -> str:
        text, before = m.string, m.string[max(0, m.start() - 12) : m.start()]
        after = text[m.end() : m.end() + 12]
        unit_a, unit_b = m["sign"] or m["unit_a"] or "", m["sign_b"] or m["unit_b"] or ""
        # "北京-3月" has a hyphen, "气温-5°C" a minus.
        minus = m["minus"] and (
            (not before.strip(" ") and not re.match(rf" ?{OTHER}", after))
            or (before.strip(" ") and before[-1] in " \n(（:：,，、/" and not re.match(rf" ?(?:{self.listed})", after))
            or unit_a in {"°C", "°", "%", "°F"}
            or (unit_b in {"°C", "°", "%", "°F"} and m["to"] in TILDE)
            or (
                re.match(rf" ?(?:{self.cold})", after)
                and not re.search(rf"\d ?{OTHER}{{1,3}}$" + (f"|{OTHER}$" if self.gap else ""), before)
            )
        )
        if (
            not unit_a
            and not unit_b
            and not m["b"]
            and self.names_by_digits
            and len(m["a"]) >= 2
            and before[-1:] not in {"=", "＝"}
            and not before.endswith(self.sums.get("=", "="))
        ):
            # "365bet" and "2823AM" are a name: digit by digit, but "3Dmax" and "25th" stay. Other lowercase letters
            # are a quantity: "816jia" (pinyin), "25mm2".
            rest = re.match(
                r"(?!(?i:[kmgt]b|[kmg]?hz|fps|rpm|min|pcs|bit|bpm|ppm|view|px|dpi|mah|mm|cm|kg|ml)(?![A-Za-z]))"
                r"(?:(?:bet|vip|app|game|live|com|net|org|cc|tv|x{2,})(?![a-z])|(?=[A-Za-z]{2})[a-z]*[A-Z][A-Za-z]*)|[A-Z]{2,3}(?![a-z])",
                after,
            )
            if rest and not re.match(r"(?:st|nd|rd|th|TH)(?![A-Za-z])|x[\da-fA-F]", after) and not m["minus"]:
                return self.digits(m["a"].replace(",", "")) if "." not in m["a"] else m[0]
        if (
            not unit_a
            and not unit_b
            and re.match(
                r"(?:st|nd|rd|th|TH|ST|ND|RD)(?![A-Za-z])|(?!fps|rpm|min|pcs|bit|bpm|ppm|view)[a-z]{3}|x[\da-fA-F]"
                r"|[A-Za-z]{1,2}\d|\.(?:com|cn|net|org|co|jp|kr|tw|cc|tv|info)(?![a-z])",
                after,
            )
        ):
            # A name such as "3Dmax" and "25th".
            return m[0]
        if not m["b"]:
            if unit_a == "s" and DEVICE.search(ahead(text, m.start())):
                return self.amount(m["a"], "", before, "") + m[0][-1]
            said = self.amount(m["a"], m["big_a"], before, self._counted(unit_a) if unit_a else after)
            said = self.with_unit(said, unit_a)
            said = self.below_zero(said, unit_a) if minus else said
            return (m["minus"] if m["minus"] and not minus else "") + said + ("" if unit_a else self.links(said, after))
        unit = m["sign"] and m["sign_b"] == m["sign"] and not m["unit_b"] and m["sign"]
        last = unit or unit_b or (m["sign"] or "")
        if (
            re.match(rf" ?(?:{self.seasons})", after)
            and len(m["a"]) == len(m["b"]) == 2
            and int(m["b"]) == (int(m["a"]) + 1) % 100
        ):
            return self.season(m["a"], m["b"])
        first = "" if unit_a in {"", last} and not m["sign_b"] else unit_a
        says = self._range(m, before, after, first, last)
        if minus:
            says = self.below_zero(says, unit_a or last)
        return (m["minus"] if m["minus"] and not minus else "") + says

    def _range(self, m: re.Match[str], before: str, after: str, first: str, last: str) -> str:
        low, high = (float(re.sub(r",", "", m[name])) for name in ("a", "b"))
        word = self.to
        # "2021-22" is a season.
        season = 1900 <= low < 2100 and len(m["b"]) == 2 and (low + 1) % 100 == high
        years = 1900 <= low < 2100 and len(m["a"]) == 4 and len(m["b"]) == 2 and low % 100 + 1 < high
        if m["to"] in DASH and not last and not season and not years:
            if re.search(rf"(?:{self.street}) ?$", before) or self.address(low, high, before):
                word = self.hyphen
            elif re.search(r"[A-Z]{2}(?:/[A-Z]+)?[ -]?$", before) and low < 1900 <= high < 2100:
                # A standard and its year: "GB/T 79-2011".
                word = self.hyphen
            elif re.match(r"[A-Z]{1,3}(?:形|型|系|号|號)", after):
                # A model: "10-300R形".
                word = self.hyphen
            elif not m.string[m.string.rfind("\n", 0, m.start()) + 1 : m.start()].strip() and re.match(r"[.)]", after):
                # A part of a list at the start of a line: "1-1. ".
                word = self.hyphen
            elif low < 200 > high and (low >= high or self._scored(m, after)):
                word = self.score
            elif low >= high:
                word = " "
        follows = self._counted(last) if last else after
        a = self.amount(m["a"], m["big_a"], before, (first and " ") or (follows if word == self.to else ""))
        b = (
            self.digits(m["b"])
            if season or (years and self.short_years)
            else self.amount(
                m["b"], m["big_b"], "", {" ": after, self.score: "" if not last else follows}.get(word, follows)
            )
        )
        if not first and "{}" in self.short.get(last, ""):
            return self.with_unit(self.joined(a, word, b, ""), last)
        return self.joined(self.with_unit(a, first), word, self.with_unit(b, last), follows)

    def _scored(self, m: re.Match[str], _after: str) -> bool:
        """Whether a word near two numbers makes them a score."""
        return re.search(self.scored, self._near(m)) is not None

    def address(self, _low: float, _high: float, _before: str) -> bool:
        """Whether two numbers with a hyphen are the number of a house: "字惣慶1830-8"."""
        return False

    def _counted(self, unit: str) -> str:
        return "" if "{}" in self.short[unit] else self.counted

    def joined(self, a: str, word: str, b: str, after: str) -> str:
        """Two numbers of a range or a score."""
        return f"{a}{word}{b}{self.links(b, after)}"
