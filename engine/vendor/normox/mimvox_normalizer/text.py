"""Text with digits -> text in words. Code reads the numbers, tables give the options, the model picks."""

import re
import unicodedata
from typing import TYPE_CHECKING, NamedTuple, Protocol

import numpy as np

from .everyday import Everyday
from .joints import Joints
from .rules import LETTER, SPACE, Found, ahead, either, load
from .shapes import Shapes
from .written import DEVICE, SIGNS, from_roman, glued, roman

if TYPE_CHECKING:
    from collections.abc import Iterable

    from .language import Key, Language
    from .pack import Letters

ROMAN = re.compile(r"(?<![\w-])(?P<digits>[XVI]+)(?![\w-])")
HOURS = re.compile(r"\d\d:[0-5]\d(?!\d)")
# Chinese, Japanese and Korean go on right after a link, without a space.
# Words in -a that are masculine or both: "1/2 mapa" is "un medio mapa", not "media".
MASCULINE_A = {
    *(
        "dia",
        "día",
        "mapa",
        "planeta",
        "cometa",
        "poeta",
        "atleta",
        "pirata",
        "problema",
        "programa",
        "sistema",
        "tema",
    ),
    *(
        "idioma",
        "clima",
        "drama",
        "diploma",
        "poema",
        "lema",
        "esquema",
        "síntoma",
        "diagrama",
        "grama",
        "telegrama",
        "panorama",
    ),
    *("sofá", "monarca", "patriarca", "colega", "nómada", "psicópata", "cineasta", "pediatra"),
}
# Stand for a closing quote while the inch patterns run; each comes back as the quote it was.
CLOSED = {'"': "\ue000", "”": "\ue001"}
OPENED = {'"': re.compile(r"(?:^|[^\w\"])\"(?=\S)[^\"]*$"), "”": re.compile(r"“[^”]*$")}
# The languages whose patterns read 17" as inches.
INCH_LANGUAGES = {"de", "en", "es", "it", "pt"}
QUOTE_OPENED = re.compile(r"(?:^|[^\w\"“«„])[\"“«„]$")
LINK = re.compile(r"(?:https?://|www\.)[^\s\u3000-\u9fff\uac00-\ud7a3\uff00-\uffef]+|[\w.+-]+@[\w-]+(?:\.[\w-]+)+")
# Links keep theirs, and so do "&nbsp;", "&#8230;" and "a=1&b=2", and what is left of such codes in broken web pages.
# "&amp;" is a plain "&".
AMPERSAND = re.compile(
    rf"{LINK.pattern}|(?<![&＆])(?P<sign>&amp;|[&＆](?![A-Za-z][a-z]+\d*;|\w+="
    r"|\s?(?:nbsp|quot|hellip|[mn]dash|[lr][ads]quo)))"
    r"(?=(?P<gap>\s*)[\"'(\[«„“‘$€£¥₴₹]*(?P<next>\w{1,3}))"
)
FRACTIONS = {"½": "1/2", "⅓": "1/3", "⅔": "2/3", "¼": "1/4", "¾": "3/4"}
# The training sentences are not longer than this, and the time grows with the square of the length.
LONGEST = 320
# Nobody says these, and Python refuses to read more than 4,300 digits.
GIANT = re.compile(r"\d{1000,}|\d{1,3}(?:[., \u00a0\u202f]\d{3}){300,}")
# "3:1", and "31:17", which is no time of the day. No score follows ";" ("2013;75:1-7" is a citation).
SCORE = re.compile(r"(?<![\d:.,;])(?:\d{1,3}:\d|(?:2[5-9]|[3-9]\d|1\d\d):\d\d)(?![\d:])")
MODEL_LETTER = re.compile(r"[sScCaAtTxXrReEiI](?!\w)")
# "Класс 9В" and "§ 2a" have a letter after the number, not volts and not a year.
LABEL = re.compile(
    r"(?i)(?:[§№]|(?<!\w)(?:art|ust|odst|abs|nr|no|kl|ст|кв|кл|буд|д)\."
    r"|(?<!\w)(?:клас|klas|class|tříd|дом|будин)\w*) ?\d+$"
)
# The start of a line, after a bullet if there is one: "- 1.13 Merencanakan", "3.1 Materiały".
LINE_START = re.compile(r"(?:^|[\n|])[ \t]*[-–—•*·]?[ \t]*$")
# "+380 67 123 45 67", "+1 (555) 123-4567" and "+380671234567".
PHONE = re.compile(r"(?<!\w)\+ ?(?:\d{9,14}|\d{1,3}(?:[ -]?\(?\d{2,4}\)?){3,5}|\d{1,3} \d{2,4} \d{5,8})(?![\w])")
# What a version belongs to: "Android 4.4.2", "версия 2.0.1".
VERSION_OF = re.compile(r"(?<![\w.])(?:(?![\d_])[A-Z]\w{2,}|(?i:верс|wersj|verz|vers|онов|обнов|sürüm)\w*) $")
# A number of so many digits without a space is a telephone or a code.
PHONE_DIGITS = 9
# These stand before a number, so their full stop ends no sentence: "ст. 10", "art. 5", "Abs. 2".
NUMBERED = re.compile(
    r"(?i)(?<![\w.])(?:ст|п|пп|ч|гл|розд|разд|с|стр|рис|табл|кв|godz|буд|вип|вып|[Aa]rt|ust|pkt|poz|str|rys|tab|ul|odst|čl|písm|obr|kap"
    r"|Abs|Nr|Abb|Kap|Bd|[Ff]ig|vol|cap|[Pp]ágs?|núm|pp|pag|chap|ca|рр?|гг?|r)\. $"
)
# Right after the digits a lone letter is hardly ever one of these: "5G", "4K", "iPhone 5c", "10b".
NEVER_GLUED = {
    "acceleration-g-force",
    "digital-bit",
    "duration-century",
    "electric-coulomb",
    "electric-farad",
    "electric-henry",
    "electric-siemens",
    "length-point",
    "magnetic-tesla",
    "speed-beaufort",
    "temperature-kelvin",
    "volume-cup",
}


# Nouns of a part of a whole and of an event: "Koniec części 1", "Чемпіонату Світу 2006" (the model gives the case).
PARTS = re.compile(
    r"(?i:\b(?:część|części|częścią|częściach|část|části|částí|частина|частини|частині|частину|часть|части)) ?$"
)
EVENTS = re.compile(
    r"(?i:\b(?:чемпіонат|чемпионат|олімпіад|олимпиад|мундіал|кубок|кубка|турнір|турнир|mistrzostw|igrzysk|mistrovství)\w*)"
    r"[^\n.!?]{0,30}$"
)


def _capital(text: str, lead: str) -> bool:
    """Whether the first letter after `lead` is a capital: "Ł" is, "ł" is not."""
    letter = re.match(rf"{lead}([^\W\d_])", text)
    return bool(letter) and letter[1].isupper()


def _set_scores(text: str, at: int) -> bool:
    """Whether the slash before `at` joins the points of a set in a list of sets: "25/19, 25/20 e 25/23"."""
    pair = r"\d{1,2}/\d{1,2}"
    for run in re.finditer(rf"{pair}(?:\s*(?:,|;|\be\b|\by\b)\s*{pair})+", text):
        if run.start() <= at < run.end():
            return all(int(n) <= 50 for n in re.findall(r"\d+", run[0]))
    return False


def in_word(letter: str) -> bool:
    """Also for the vowel signs of Devanagari, which are marks and no letters."""
    return letter.isalnum() or unicodedata.category(letter)[0] == "M"


def amount(digits: str) -> float:
    """What a number is worth, whichever signs the language puts between its digits."""
    if re.fullmatch(r"0[.,]\d+|\d+[.,]\d\d?", digits):
        return float(digits.replace(",", "."))
    return float(re.sub(r"\D", "", digits))


def parts(text: str, whole: Iterable[tuple[int, int]] = ()) -> list[tuple[int, int]]:
    """A long text in parts of whole sentences, each about as long as the training sentences.

    No part ends inside a stretch of `whole`: "5 min. 20 s" may be one number, though its full stop looks like the last.
    """
    if len(text) <= LONGEST:
        return [(0, len(text))]
    out, held = [(0, 0)], {i for start, end in whole for i in range(start + 1, end)}
    for stop in [*(m.end() for m in re.finditer(r"[.!?…][\"»”')]*\s+(?=[^\W\d_a-z])|\n+", text)), len(text)]:
        if stop in held:
            continue
        start, end = out[-1]
        if stop - start <= LONGEST or start == end:
            out[-1] = (start, stop)
        else:
            out.append((end, stop))
    return out


class Finder:
    def __init__(self, language: Language) -> None:
        self.language, self.rules, self.shapes = language, load(language), Shapes(language)
        self.joints, self.everyday = Joints(language, self.shapes), Everyday(language)
        signs = either([*(s for s in language.short if s[-1] in SIGNS), *language.signs])
        comma = language.groups == ","
        group = "," if comma else "[  .]" if "." in language.groups else SPACE
        # "14. - 16. května" has two ordinals.
        range_dot = rf"|{SPACE}?[-–—]{SPACE}?\d{{1,2}}\.{SPACE}+{LETTER}" if language.range_word else ""
        dot = rf"|(?P<dot>\.)(?={SPACE}+{LETTER}{range_dot})" if language.mark else ""
        # A number starts where no word, decimal or code goes on: not in "CO2" or "3,5", but after "cat.", "9k," and
        # "per_".
        self.number = re.compile(
            rf"(?:(?P<sign>{signs}){SPACE}?)?(?:(?<![\w.,])|(?<=\.\.\.)|(?<=[^\W\d_][.,])|(?<=[^\W_]_))(?P<digits>\d{{1,3}}(?:{group}\d{{3}})+(?!\d)"
            rf"|\d{{1,3}}(?:(?:,\d{{3}}){{2,}}|(?:\.\d{{3}}){{2,}})(?![.,]?\d)|\d+)"
            rf"(?:(?P<mark>{r'\.' if comma else '[.,]'})(?P<decimals>\d+)(?![.,]?\d))?"
            rf"(?:(?P<glued>{glued(language)})|-(?P<ending>{LETTER}{{1,3}})(?![\w-]|{SPACE}?\d)|(?P<joined>-)(?={LETTER}{{4}}){dot})?",
        )
        of = either([language.million_join.get("", "").strip()])
        after = f"{signs}|{either(language.signs_after)}"
        self.big = re.compile(
            rf"{SPACE}(?P<big>(?i:{either(language.big_words)}))(?:(?:{SPACE}(?:{of}))?{SPACE}?(?P<sign>{after}))?(?!\w)"
        )
        self.scale = re.compile(rf"{SPACE}?(?P<scale>{either([*language.scales])})\.?(?!\w)")
        self.money_scale = re.compile(rf"{SPACE}?(?P<scale>{either([*language.money_scales])})\b")
        # "7 500 ₴Немає": a sign that is no letter may stand right before the next word.
        self.unit = re.compile(
            rf"{SPACE}?(?P<unit>{either([*language.short])})(?P<stop>\.?)(?:(?![\w²³/])|(?<=[$€£¥₴₽₹%‰°])(?![²³/]))"
        )
        self.roman = re.compile(
            rf"(?<![\w-])(?P<digits>[XVI]+)(?:(?P<suffix>{either([*language.endings])})(?!\w)|(?![\w-]))"
            if language.roman_suffix
            else ROMAN.pattern
        )
        before = either(sorted(language.clock_before))
        hours = either(["h", "hs", "hrs", "min", "mn", *language.clock_after])
        self.clock = re.compile(
            rf"(?<![\w.,:])(?P<hour>\d{{1,2}})(?::|{SPACE}?h{SPACE}?)(?P<minute>[0-5]\d)(?!\d|:\d)"
            rf"(?:{SPACE}?(?:{hours})(?!\w)|(?P<half>{SPACE}?(?:[ap]m\b|[ap]\.m\b\.?)))?"
            rf"|(?<!\w)(?:{before}){SPACE}?(?P<dotted>\d{{1,2}})\.(?P<after>[0-5]\d)(?![\d%€$]|[.,]\d)",
            re.IGNORECASE,
        )
        self.ordinals = re.compile(
            rf"(?<!\w){re.escape(language.ordinal_prefix)}(?:(?P<digits>\d{{1,3}}(?:\.\d{{3}})+|\d+)|(?P<roman>[XVI]+))(?![\w-])",
            re.IGNORECASE,
        )
        # By side: "с." is a village before a name and a page before a number.
        self.named = {
            side: {
                s.rstrip("."): n for n, word in language.words.items() if word["where"] == side for s in word["short"]
            }
            for side in ("before", "after", "number")
        }
        sides = {side: [*shorts] for side, shorts in self.named.items()}
        # "Пр-т" needs no full stop.
        whole = either([short for short in sides["before"] if "-" in short])
        self.before = re.compile(
            rf"(?<![\w.])(?:(?P<word>{either(sides['before'])})\.|(?P<whole>{whole})(?={SPACE})){SPACE}?(?={LETTER})"
        )
        # "Рис. 23" is a picture only before a number.
        self.before_number = re.compile(
            rf"(?<![\w.])(?<![XVIХІ] )(?P<word>(?i:{either(sides['number'])}))\.(?P<whole>){SPACE}?(?=\d)"
        )
        # "ul.3-go Maja" has no space between the word and its number.
        self.glued_before = re.compile(rf"(?<![\w.])(?i:{either(sides['before'])})\.(?=\d)")
        # "§ 7 pkt 3" is a paragraph and a point: its sign is a word by now.
        listed = either([*dict.fromkeys(language.number_short.values())])
        self.listed = re.compile(rf"(?<!\w)(?i:(?:{either(sides['number'])})\.|{listed}){SPACE}?\d+$")
        # Their full stop ends no sentence either: "z kl. 1" is "z klasy pierwszej".
        self.names_number = re.compile(rf"(?<![\w.])(?i:{either(sides['number'])})\.{SPACE}$")
        self.after = re.compile(rf"(?<={LETTER}{{2}} )(?P<word>{either(sides['after'])})(?P<whole>)(?P<stop>\.?)(?!\w)")
        self.before_names = {name.lower() for name, word in language.words.items() if word["where"] == "before"}
        # "1/2 Lib." is "media libra" and "3/4 kg" is "tres cuartos de kilogramo", where the language has words for it.
        self.fraction_unit = None
        if "of" in language.fractions:
            shorts = either([s for s in language.short if s[:1].isalpha() and s not in language.short_if])
            self.fraction_unit = re.compile(
                rf"(?<![\w./,-])(\d+{SPACE})?([123]/[234]){SPACE}?(?P<unit>{shorts})(?P<stop>\.?)(?!\w)"
            )

    def prepare(self, text: str) -> str:
        return self.everyday.stops(text, self._prepare(text))

    def _prepare(self, text: str) -> str:
        if "&" in text or "＆" in text:
            text = AMPERSAND.sub(self._ampersand, text)
        text = self.rules.prepare(text)
        if self.rules.alone:
            if plus := self.language.between.get("+"):
                # "体艺2+1项目" and "「20+」": a plus after digits that the rules of the language left.
                text = re.sub(r"(?<=\d)\+(?=\d)|(?<=\d)\+(?![\w+])", plus, text)
            return text
        text = re.sub(r"[’ʼ‘`´]", "'", text)
        text = re.sub(r"[   ]", " ", text)
        text = self.language.cases.said(text)
        text = re.sub(rf"(?<=\d)({SPACE}?[kcdmксдм]?[mм])([23])(?!\w)", lambda m: m[1] + "²³"[int(m[2]) - 2], text)
        text = self.before_number.sub(lambda m: f"{m[0].rstrip()} ", text)
        text = self.glued_before.sub(lambda m: f"{m[0]} ", text)
        text = self.everyday.prepare(PHONE.sub(self._phone, self.everyday.shorts(text)))
        text = self.shapes.dates(self.joints.prepare(text))
        text = self.joints.dates(text)
        # A quote that closes one opened before is no inch mark: 'el "club de los 28".'
        if self.language.code in INCH_LANGUAGES:
            text = re.sub(r"(?<=\d)[\"”](?=\W|$)", self._closing, text)
        for what, by in self.language.patterns:
            text = what.sub(by, text)
        for quote, mark in CLOSED.items():
            text = text.replace(mark, quote)
        if self.language.not_second:
            text = re.sub(rf"(^|[.!?…»]{SPACE})II(?={SPACE}[^\W\d_A-Z])", rf"\1{self.language.not_second}", text)
        for short, long in self.language.phrases.items():
            if short[-1] == ".":
                # "Nr.5" has no space.
                text = re.sub(rf"(?<!\w){re.escape(short)}(?=\d)", f"{long} ", text)
            text = re.sub(
                (r"(?<!\w)" if short[0].isalnum() else "")
                + re.escape(short)
                + (r"\s?" if short[-1] in "º°" or (not short[-1].isalnum() and short[-1] != ".") else ""),
                long + (" " if short[-1] in "№º°" else ""),
                text,
            )
        if self.language.fractions:
            text = re.sub(rf"(?<=\d){SPACE}?([½⅓⅔¼¾])", lambda m: f" {FRACTIONS[m[1]]}", text)
            text = re.sub(r"[½⅓⅔¼¾]", lambda m: FRACTIONS[m[0]], text)
            if self.fraction_unit:
                text = self.fraction_unit.sub(self._fraction_of_unit, text)
            text = re.sub(rf"(?<![\w./,-])(\d+{SPACE})?([123]/[234])(?![\w/]|[.,]\d)", self._fraction, text)
        numbered = ((self.language.roman_short, r"[XVI]+(?![\w-])"), (self.language.number_short, r"\d"))
        for shorts, number in numbered:
            for short, long in shorts.items():
                text = re.sub(rf"(?<!\w){re.escape(short)}{SPACE}?(?={number})", long + " ", text)
        text = self.shapes.signs(text)
        if self.language.times:
            # Before "2x8" is split: the "8x" of a code such as "9884x-2x8x" is no "eight times".
            text = re.sub(r"(?<![\w.,/-])(\d{1,6})[xXхХ×](?!\w)", self._often, text)
            # "3 x denně" and "3 х на день", but not "30 x 40 x 2 cm".
            spaced = rf"(?<![\w.,/-])(?<![\dxXхХ×] )(\d{{1,3}}) [xх×](?= {LETTER}{{2}}| в )"
            text = re.sub(spaced, self._often, text)
        text = re.sub(r"(?<=\d)[xх×](?=\d)", " x ", text)
        text = self.everyday.codes(text)
        # A version such as 3.5.1 is read number by number.
        return re.sub(r"(?<![\d.])(?:\b[vV])?\d{1,3}(?:\.\d{1,3}){2,}(?!\.?\d)", self._version, text)

    def _is_code(self, found: re.Match[str], digits: str, decimals: str) -> bool:
        """Whether a long number is a telephone or a code: people write "89 123 456" when they count."""
        if int(digits) >= 10**12 or self.language.own_phones:
            return int(digits) >= 10**12
        long = len(digits) >= PHONE_DIGITS and found["digits"] == digits and not digits.endswith("000")
        return long and not decimals and not found["sign"] and not self.unit.match(found.string, found.end("digits"))

    def _full_hour(self, text: str, end: int) -> str:
        """Say the ":00" of "20:00", unless a word such as "hours" follows."""
        full = self.language.full_hour
        return full["said"] if full and not re.compile(full["not_before"]).match(text, end) else ""

    def _numbered(self, text: str, start: int, after_slash: re.Match[str] | None) -> bool:
        """The second part of a number of a law: "70/2016", "nº 39/93". "2016/17" and "24/7" are no such numbers."""
        language = self.language
        if not after_slash or not language.slash:
            return False
        first = re.search(r"(\d+)/$", ahead(text, start))
        if not first or not language.number_word:
            return False
        year = re.match(r"(?:19|20)\d\d(?!\d)", text[start:])
        # "03/2002" is a month and a year, "20/20" and "50/50" are no numbers at all.
        if year and (len(first[1]) > 2 or int(first[1]) > 12) and not re.fullmatch(r"(?:19|20)\d\d", first[1]):
            return True
        if not re.match(r"\d{2}", text[start:]):
            return False
        word = re.escape(language.number_word)
        return bool(re.search(rf"(?i)(?:{word}|n[º°o]\.?) ?{first[1]}/$", ahead(text, start)))

    @staticmethod
    def _closing(found: re.Match[str]) -> str:
        before = found.string[max(0, found.start() - 200) : found.start()]
        return CLOSED[found[0]] if OPENED[found[0]].search(before) else found[0]

    def _often(self, found: re.Match[str]) -> str:
        """Say "3x" as "tres veces", "1x" as "una vez" and German "1x" as "einmal"."""
        language, number = self.language, int(found[1])
        before = re.search(r"([^\W\d_]+) $", found.string[: found.start()])
        if before and before[1][0].isupper() and (found[0][-1] == "X" or before.start() > 0):
            # "Alcatel 1X" is a name.
            return found[0]
        times = language.times
        if len(found[1]) > times.get("digits", 3):
            return found[0]
        word = times["one"] if number == 1 and "one" in times else times.get(language.plural(number), times["other"])
        said = language.say(times.get("table", language.clock_table), number) or found[1]
        said = f"{said}{times.get('join', ' ')}{word}"
        return said if found.start() else language.capital(said)

    def _ampersand(self, found: re.Match[str]) -> str:
        word = next((word for what, word in self.language.ampersand if what.match(found["next"] or "")), "")
        if not found["sign"] or not word:
            return found[0]
        if self.rules.alone:
            return word
        before = found.string[found.start() - 1 : found.start()] if found.start() else ""
        return " " * bool(re.match(r"[^\s(\[\"'«„“‘]", before)) + word + " " * (not found["gap"])

    def _fraction(self, found: re.Match[str]) -> str:
        fractions = self.language.fractions
        # "1/4 финала" has the case of the sentence.
        if found[2] not in fractions or (not found[1] and self.joints.rounds.match(found.string, found.start())):
            return found[0]
        numbered = self.language.numbered
        before = ahead(found.string, found.start())
        if not found[1] and numbered and re.search(rf"(?<!\w)(?:{numbered}){SPACE}$", before):
            # "Temat 1/2" is a topic of a list, no half.
            return found[0]
        if not found[1]:
            said = fractions[found[2]]
            after = found.string[found.end() :]
            # "1/2 xícara" is "meia", but "1/2 dia" is "meio".
            word = re.match(rf"{SPACE}({LETTER}*a)(?!\w)", after)
            noun = re.match(rf"{SPACE}({LETTER}+)(?!\w)", after)
            low, high = (int(n) for n in found[2].split("/"))
            plural = "or" in fractions and noun and re.fullmatch(fractions["plural"], noun[1].lower())
            if (
                found[2] == "1/2"
                and "feminine" in fractions
                and word
                and word[1].lower() not in MASCULINE_A
                and not word[1].lower().endswith("ista")
            ):
                said = fractions["feminine"]
            elif found[2] == "1/2" and "masculine" in fractions and noun and re.fullmatch(fractions["noun"], noun[1]):
                # Italian "1/2 bicchiere" is "mezzo bicchiere"; "un mezzo" stands alone.
                said = fractions["masculine"]
            elif plural and 1 < low == high - 1:
                # "2/3 persone" are two or three people, "i 2/3 della popolazione" a part of them.
                said = f"{self.language.unbent(low)} {fractions['or']} {self.language.unbent(high)}"
            return said if found.start() else self.language.capital(said)
        # "3 3/4" is "tres y tres cuartos" where the language joins them with a word.
        mixed = fractions.get("mixed", " ")
        return found[1].rstrip() + (fractions["more"] if found[2] == "1/2" else f"{mixed}{fractions[found[2]]}")

    def _fraction_of_unit(self, found: re.Match[str]) -> str:
        """A part of a unit: "media libra", "tres cuartos de kilogramo", "un kilogramo y medio"."""
        language, fractions = self.language, self.language.fractions
        if found[2] not in fractions:
            return found[0]
        unit = language.unit_of(found["unit"], 1)
        feminine = language.units[unit]["gender"] == "feminine"
        # The full stop of "Lib." stays where it may end the sentence.
        stop = found["stop"] if re.match(r"\s*$|\s+[^\W\d_a-z]", found.string[found.end() :]) else ""
        if found[1]:
            whole = language.choices((int(found[1]), "", unit, ""))
            if not whole:
                return found[0]
            more = fractions["more"] if found[2] == "1/2" else f"{fractions['mixed']}{fractions[found[2]]}"
            if found[2] == "1/2" and feminine:
                more = more.removesuffix(fractions["half"]["masculine"]) + fractions["half"]["feminine"]
            return f"{whole[0]}{more}{stop}"
        one = language.unit(unit, "one", "")
        if found[2] == "1/2":
            said = f"{fractions['half']['feminine' if feminine else 'masculine']} {one}"
        else:
            said = f"{fractions[found[2]]} {fractions['of']} {one}"
        return (said if found.start() else language.capital(said)) + stop

    def _phone(self, found: re.Match[str]) -> str:
        """The groups of a number with "+", and the commas keep "44 123" apart. Long groups are said digit by digit."""
        groups = re.findall(r"\d+", found[0])
        if self.language.own_phones:
            return "+" + ", ".join(groups)
        plus = self.language.phone_plus or self.language.between.get("+")
        return (f"{plus} " if plus else "+") + ", ".join(map(self.everyday.group, groups))

    def _version(self, found: re.Match[str]) -> str:
        if re.fullmatch(r"\d{1,3}(?:\.\d{3})+", found[0]):
            return found[0]
        language, version = self.language, found[0][0] in "vV"
        parts = found[0].lstrip("vV").split(".")
        pairs = all(len(part) == 2 for part in parts)
        # "01.64.98.73.93" and "02 36.58.00.10" are telephone numbers: a version has few and short parts.
        if not version and (len(parts) > 4 or (len(parts) > 3 and pairs) or (parts[0][0] == "0" and pairs)):
            return found[0].replace(".", " ")
        if language.dot:
            # "1.5.0" is "uno punto cinco punto cero", and an address is said digit by digit.
            address = len(parts) == 4 and not version and all(int(part) < 256 for part in parts)
            say = language.say
            words = (
                [" ".join(say(language.first, int(d)) or d for d in part) for part in parts]
                if address
                # "12.04.2" keeps the zero of "04".
                else [
                    " ".join(say(language.first, int(d)) or d for d in part)
                    if part[0] == "0" and len(part) > 1
                    else say(language.first, int(part)) or part
                    for part in parts
                ]
            )
            return ("v " if version else "") + f" {language.dot} ".join(words)
        text = re.sub(r"\.(?=\d{3})", ", ", found[0]).replace(".", " ")
        if VERSION_OF.search(ahead(found.string, found.start())) and found.string[found.end() :][:1] not in {
            "/",
            "-",
            "'",
        }:
            # In words, because a model may bend digits: "версія 2.0.1" is no "друга нуль першого".
            text = re.sub(r"\d+", lambda part: language.say(language.first, int(part[0])) or part[0], text)
        return f"{text[0]} {text[1:]}" if version else text

    def _unit_at(self, text: str, at: int, number: int, *, roman: bool = False) -> tuple[str, int, bool]:
        found = self.unit.match(text, at)
        short = found and found["unit"].replace(" ", " ")
        if not found or short not in self.language.short:
            return "", at, False
        if (rule := self.language.short_if.get(short)) and not rule.match(text, found.end("unit")):
            return "", at, False
        if self.listed.search(ahead(text, at)) and re.match(rf"\.?{SPACE}?\d", text[found.end("unit") :]):
            # "П. 8 ч. 4 ст. 42" is a point, a part and an article, "2 ч. 30 мин" is a time.
            return "", at, False
        unit = self.language.unit_of(short, number, roman=roman, is_round_range=self._is_round_range(text, at, number))
        if text[at - 1] == "." and len(short) == 1 and short.isupper() and unit != "duration-year":
            # Polish "pkt 3. W latach" has the word "in", not watts.
            return "", at, False
        if not roman and len(short) == 1 and short.isalpha() and self._no_unit(text, found, unit, number):
            return "", at, False
        if found["stop"] and found["unit"] in self.language.units[unit]["forms"].values():
            # "1990 roku." ends a sentence: this word is no abbreviation, and the pairs have no full stop there.
            return unit, found.end("unit"), False
        # "руб." has its full stop in the list of short forms.
        return unit, found.end(), bool(found["stop"]) or found["unit"].endswith(".")

    def _is_round_range(self, text: str, at: int, number: int) -> bool:
        """Whether "1500-2000 г." weighs: both ends are round hundreds and no word before them asks for years."""
        low = re.search(rf"(?<![\d.,])(\d+){SPACE}?[-–—]{SPACE}?\d+$", ahead(text, at))
        if not low or number % 100 or int(low[1]) % 100:
            return False
        # "В 1900-2000 г." and "в начале 1900-2000 г." are years.
        word = re.search(rf"(\w+){SPACE}$", text[: at - len(low[0])])
        language = self.language
        # A range that starts the text has nothing to tell, so it stays years as before.
        return bool(word) and word[1].lower() not in {*language.years_before, *language.before_year}

    @staticmethod
    def _no_unit(text: str, found: re.Match[str], unit: str, number: int) -> bool:
        """Whether a lone letter after a number is only a letter: "5G", "класс 9В", "2015 V. Klaus", "2017 В Москве"."""
        rest = text[found.end("unit") :]
        if found.start() == found.start("unit"):
            labelled = LABEL.search(ahead(text, found.start())) or re.match(r" (?:клас|klas|class|tříd)", rest)
            return unit in NEVER_GLUED or (found["unit"] in "abcdABCDабвгАБВГ" and labelled is not None)
        year = 1900 <= number < 2100 and number % 50
        return bool(year) and found["unit"].isupper() and re.match(r"\.? [^\W\d_a-zа-яґєії]", rest) is not None

    def find(self, text: str) -> list[Found]:
        if self.rules.alone:
            links = [m.span() for m in LINK.finditer(text)]
            return [p for p in self.rules.fixed(text) if not any(a <= p.start < b for a, b in links)]
        text = GIANT.sub(lambda m: "\0" * len(m[0]), text)
        found = [*self._numbers(text), *self._romans(text)]
        for shape, side in ((self.before, "before"), (self.before_number, "number"), (self.after, "after")):
            for m in shape.finditer(text):
                short, named = m["word"] or m["whole"], self.named[side]
                key = ("w", named.get(short) or named[short.lower()])
                before = side != "after"
                found.append(Found(m.start(), m.end(), key, stop=not before and bool(m["stop"]), space=before))
        for shape, named in self.language.cases.places:
            found += [
                Found(m.start(), m.end(), ("w", named[m["short"]]), space=bool(m["next"])) for m in shape.finditer(text)
            ]
        links = [m.span() for m in LINK.finditer(text)]
        out: list[Found] = []
        for place in sorted(found):
            if any(a <= place.start < b for a, b in links):
                continue
            if not out or place.start >= out[-1].end:
                if place.key and place.key[0] != "w" and out and out[-1].end == place.start and self._names(out[-1]):
                    # "Рис. 5" is named by its number, which has one form.
                    number, decimals, unit, ending = place.key
                    if not (unit or decimals or ending):
                        said = self.language.say(self.language.first, number) or ""
                        agrees = (out[-1].key[1], number) if "ordinal" in self.language.words[out[-1].key[1]] else ()
                        place = place._replace(key=None, said=said, agrees=agrees)  # noqa: PLW2901
                out.append(self.rules.finish(text, place))
        return out

    def _names(self, place: Found) -> bool:
        key = place.key
        return bool(key and key[0] == "w" and self.language.words[key[1]]["where"] == "number")

    def _fixed(self, text: str) -> list[Found]:
        """Places that have one reading by the words around them."""
        language, out = self.language, []
        if language.clock_form:
            out += self._times(text)
        if language.ordinal_prefix:
            for m in self.ordinals.finditer(text):
                number = from_roman(m["roman"].upper()) if m["roman"] else int(m["digits"].replace(".", ""))
                out.append(Found(m.start(), m.end(), None, language.ordinal(number, "", "")))
        if language.day_named:
            for m in language.day_named.finditer(text):
                if said := language.ordinal(int(m["day"]), "neuter", ""):
                    out.append(Found(*m.span("day"), None, said))
        if language.year_lists:
            out += self._year_lists(text)
        out += self.rules.fixed(text)
        if language.rounds:
            for m in self.joints.rounds.finditer(text):
                if forms := language.part_forms(1, int(m[1])):
                    out.append(Found(*m.span(), language.offer(forms)))
        kept: list[Found] = []
        for place in sorted(out):
            if not kept or place.start >= kept[-1].end:
                kept.append(place)
        return kept

    def _year_lists(self, text: str) -> list[Found]:
        """Each year of "1976, 1980 и 1984 годов" is said like a single one, in the case of the word after them."""
        language, out = self.language, []
        year, words = r"(?:1[89]|20)\d\d", either(sorted(language.year_lists))
        joins = "|".join(sorted(language.joins))
        for m in re.finditer(
            rf"(?<![\w.,-]){year}(?:, {year})*,? (?:{joins}) {year}(?= (?P<word>{words})(?!\w))",
            text,
        ):
            years = list(re.finditer(r"\d{4}", m[0]))
            if all(y[0].endswith("00") for y in years):
                continue
            case = language.year_lists[m["word"]]
            out += [
                Found(m.start() + y.start(), m.start() + y.end(), None, said)
                for y in years
                if (said := language.ordinal(int(y[0]), "masculine", case))
            ]
        return out

    def _untaken(self, text: str, found: re.Match[str], out: list[Found], times: list[Found]) -> re.Match[str] | None:
        """The number of `found` that no place before has taken: "380 € 5 %" has the five after the euros."""
        while True:
            start = found.start()
            if times and times[0].end <= start:
                out.append(times.pop(0))
            taken = max(
                out[-1].end if out and start < out[-1].end else 0,
                times[0].end if times and times[0].start <= start else 0,
            )
            if not taken:
                return found
            if found["sign"] and out and start < out[-1].end <= found.start("digits"):
                touches = out[-1].end == found.start("digits")
                out[-1] = out[-1]._replace(space=out[-1].space or touches)
            again = self.number.search(text, taken)
            if not again or again.end() > found.end() or again.start() <= start:
                return None
            found = again

    def _numbers(self, text: str) -> list[Found]:
        out: list[Found] = []
        language = self.language
        scores = [m.span() for m in SCORE.finditer(text)]
        times = self._fixed(text)
        for found in self.number.finditer(text):
            m = self._untaken(text, found, out, times)
            if not m:
                continue
            start, end = m.span()
            digits, decimals = re.sub(r"\D", "", m["digits"]), m["decimals"] or ""
            ending = m["glued"] or m["ending"] or ("." if m.groupdict().get("dot") else "")
            number = int(digits)
            if (
                m.groupdict().get("dot")
                and (self._cardinal(text, m) or self._last(text, m))
                and not self._ends_no_sentence(text, m, ending)
            ):
                # "24/7. Dzwoń" and "o 6:47. Autobus": the stop is the sentence's.
                end, ending = m.start("dot"), ""
            if MODEL_LETTER.match(text, m.end("digits")) and DEVICE.search(ahead(text, start)):
                said = language.say(language.first, number) or digits
                letter = re.match(rf"{LETTER}(?![\w-])", text[m.end("digits") : m.end("digits") + 2])
                if letter and letter[0] in language.letter_names:
                    # "Redmi 10C" is "dziesięć ce".
                    out.append(Found(start, m.end("digits") + 1, None, f"{said} {language.letter_names[letter[0]]}"))
                    continue
                out.append(Found(start, m.end("digits"), None, said + " "))
                continue
            # "1.500" where decimals have a comma is one thousand five hundred.
            grouped = m["mark"] != language.decimal and len(decimals) == 3 and len(digits) < 4 and digits[0] != "0"
            if grouped or self._comma_groups(text, m, digits, decimals):
                number, decimals = number * 1000 + int(decimals), ""
            if (
                start
                and text[start - 1] in "-−–"
                and (start < 2 or (not in_word(text[start - 2]) and text[start - 2] not in ')»"%°'))
            ):
                out.append(Found(start - 1, start, None, language.minus + " "))
            before = ahead(text, start)
            # "HTML 4.0", "3.1 Materiały" at the start of a line and the second of "1.32, 1.33" have no decimals where
            # decimals have a comma.
            listed = out and language.point in out[-1].said.split() and re.search(rf"\d,{SPACE}?$", before)
            named = (
                language.point_after is None
                or language.point_after.search(before)
                or not decimals.strip("0")
                or (LINE_START.search(before) and self._titled(text, end))
                or listed
            )
            plain = len(decimals) in {1, 2} and decimals != "00" and (len(digits) == 1 or digits[0] != "0")
            # "R$222.51" is money, never a version.
            pointed = language.point and named and m["mark"] == "." and plain and not m["sign"]
            if pointed and (said := self._point(text, end, number, decimals)):
                out.append(Found(start, m.end("decimals"), None, said))
                continue
            # "3,0" is three, but "Android 5.0" keeps its zero.
            exact = language.whole_decimals and not (language.point and m["mark"] == "." and text[end : end + 1] == "'")
            if (exact or (language.cents and m["sign"])) and not decimals.strip("0"):
                decimals = ""
            if any(a <= start < b for a, b in scores):
                second = text[start - 1 : start] == ":"
                # "8:1" is "acht zu eins".
                said = (f" {language.ratio} " if language.ratio else " ") * second + (
                    language.say(language.first, number) or digits
                )
                out.append(Found(start - second, m.end("digits"), None, said))
                continue
            after_slash = re.search(r"(?<![\w/])\d+/$", ahead(text, start))
            if after_slash or re.match(r"/\d+(?![\w/])", text[end:]):
                # "0001/2023" keeps its zeros, and "70/2016" says the slash where the language has a word for it.
                said = language.say(language.first, number) or digits
                if digits[0] == "0" and len(digits) > 2 and not after_slash:
                    said = " ".join(language.say(language.first, int(d)) or d for d in digits)
                # Portuguese and Spanish say "barra" between any two numbers: "106/8", "Rua X, 15/17".
                slashed = after_slash and language.slash and language.slash_numbers and not _set_scores(text, start)
                join = f" {language.slash} " if slashed or self._numbered(text, start, after_slash) else " "
                out.append(Found(start - 1, end, None, join + said) if after_slash else Found(start, end, None, said))
                continue
            hours = out[-1] if out else None
            if (
                hours
                and hours.end == start - 1
                and text[start - 1] == ":"
                and len(digits) == 2
                and (hours.key or hours.minutes)
            ):
                full = "" if number else self._full_hour(text, end)
                out.append(Found(start - 1, end, None if full else (number, "", "", ""), full, minutes=True))
                # Czech and German say the hour in one form only: "v devět třicet", "um sieben Uhr fünfzehn".
                if language.clock == "cardinal":
                    word = re.search(rf"({LETTER}+){SPACE}$", ahead(text, hours.start))
                    if hours.key and not (word and not number and word[1].lower() in language.clock_cases):
                        table = language.clock_table if hours.key[0] else language.first
                        out[-2] = hours._replace(key=None, said=language.say(table, hours.key[0]) or "")
                    zero = f"{language.say(language.first, 0)} " if 0 < number < 10 else ""
                    minutes = f" {zero}{language.unbent(number)}" if number else full
                    minutes += " " * text[end : end + 1].isalpha()
                    out[-1] = Found(start - 1, end, None, minutes, minutes=True)
            elif m["joined"]:
                # "3,5-дюймовый" has no form that grows together with the word.
                half = decimals == "5" and language.half_joined and language.fractions.get("more")
                # The stem is a genitive: "3,5-дюймового" is "трёх с половиной дюймового".
                stem = next((n for n, a in language.tables.items() if a[:3] == (False, "masculine", "genitive")), "")
                if half:
                    said = ((language.say(stem, number) if stem else "") or language.unbent(number)) + half
                elif decimals:
                    said = language.unbent(number, decimals)
                else:
                    said = self._joined(number)
                # "Ein 2,5-Liter-Motor"
                word = re.match(f"{LETTER}+", text[end:])
                # "30-Jährige" grows together, "30-Tage" does not.
                apart = language.joined_words and word and not language.joined_words.fullmatch(word[0].lower())
                kept = language.keeps_hyphen or (text[end : end + 1].isupper() and bool(decimals or apart))
                said += " " * bool(decimals and not kept)
                end -= kept
                out.append(Found(start, end, None, said) if said else Found(start, end, (number, "", "", "")))
            elif (
                digits[0] == "0"
                and len(digits) > 1
                and not HOURS.match(text, start)
                and not re.match(r"[hH](?!\w)", text[end:])
            ) or self._is_code(m, digits, decimals):
                said = " ".join(language.say(language.first, int(d)) or d for d in digits + decimals)
                out.append(Found(start, end, None, said))
            else:
                big = self.big.match(text, end) if language.big_words else None
                if big and (sign := m["sign"] or big["sign"]):
                    # "$5 Million" in a headline.
                    word = big["big"] if big["big"] in language.big_words else big["big"].lower()
                    noun = self.rules.money_case(text, start, big.end())
                    decimals = decimals if decimals.strip("0") else ""
                    out.append(Found(start, big.end(), None, self._big_money(number, decimals, word, sign, noun)))
                    continue
                if m["sign"] and (scale := self.money_scale.match(text, end)):
                    word, noun = language.money_scales[scale["scale"]], self.rules.money_case(text, start, scale.end())
                    out.append(
                        Found(start, scale.end(), None, self._big_money(number, decimals, word, m["sign"], noun))
                    )
                    continue
                if not ending and (scale := self._scale_at(text, end)):
                    word = language.scale_words.get(scale["scale"])
                    # "2,5 Mio. m²" has a unit that is no money: the number is read as on master, as a count.
                    unit, after, stop = self._unit_at(text, scale.end(), number) if word else ("", 0, False)
                    count, case = language.scale_noun
                    # Where the noun after the scale has a case of its own, every unit goes with it: "36,6 млн лет".
                    measured = not unit or unit.startswith("x-") or bool(case)
                    if word and decimals.strip("0") and not m["sign"] and measured:
                        # "4,2 Mrd. €" goes on: "... Milliarden Euro", Polish "... miliona złotych".
                        noun = bool(unit) and language.unit(unit, count, case)
                        noun = noun and language.after_million(noun)
                        if case:
                            # "Около 1,5 млн. человек": the number takes the case of the sentence, the model gives it;
                            # what follows has one form, "миллиона", whatever the case.
                            out.append(Found(start, m.end("decimals"), (number, decimals, "", "")))
                            rest = f"{word} {noun}" if noun else word
                            last = stop if noun else self._scale_ends(text, scale.end())
                            out.append(
                                Found(scale.start("scale"), after if noun else scale.end(), None, rest, stop=last)
                            )
                            continue
                        # "1,3 Mio" is "eins Komma drei Millionen".
                        said = f"{language.say(language.first, number, decimals) or digits} {word}"
                        if noun:
                            said = f"{said} {noun}"
                        last = stop if noun else self._scale_ends(text, scale.end())
                        out.append(Found(start, after if noun else scale.end(), None, said, stop=last))
                        continue
                    value = int(str(number) + decimals) * language.scales[scale["scale"]]
                    if value % 10 ** len(decimals) == 0:
                        number, decimals, end = value // 10 ** len(decimals), "", scale.end()
                if m["ending"] in language.own_endings:
                    out.append(Found(start, end, None, f"{language.say(language.first, number)}{m['ending']}"))
                    continue
                unit, stop = language.short[m["sign"]][0] if m["sign"] else "", False
                if not unit:
                    scaled, (unit, end, stop) = end > m.end(), self._unit_at(text, end, number)
                    stop = stop or (scaled and not unit and self._scale_ends(text, end))
                if (unit.startswith("x-") or unit.endswith("percent") or (unit and len(decimals) == 2)) and not (
                    decimals.strip("0")
                ):
                    # "50,00 €", "0,00 %" and "1664.00 m²" have nothing after the comma.
                    decimals = ""
                said = self._year(text, start, m.end("digits"), "") if language.plain_years and not decimals else ""
                if said and ending == ".":
                    # "V roce 2017. V nadcházející": the stop ends the sentence.
                    out.append(Found(start, m.end("digits"), None, said))
                    continue
                if said := "" if decimals or ending else self._year(text, start, end, unit):
                    out.append(Found(start, end, None, said, stop=stop))
                    continue
                if said := self._cents(number, decimals, unit) or (
                    "" if unit else self._before_noun(text, end, number)
                ):
                    joined = said.endswith("'")
                    out.append(Found(start, end + joined, None, said, stop=stop))
                    continue
                if said := self.rules.said(m, number, decimals, unit, ending, end):
                    out.append(Found(start, end, None, said, stop=stop))
                    continue
                if self._ends_no_sentence(text, m, ending) or (
                    not (unit or decimals or ending) and self._before_singular(text, end, number)
                ):
                    ending = "o"
                if language.headings and decimals and m["mark"] == "." and not unit + ending and end == m.end():
                    line = text[text.rfind("\n", 0, start) + 1 : start]
                    if not line.strip(" \t#") and _capital(text[end : end + 4], rf"{SPACE}+"):
                        out.append(Found(start, end, None, language.section(number, decimals)))
                        continue
                dotted = language.sections and decimals and m["mark"] == "." and not unit + ending and end == m.end()
                key = (number, decimals, unit, "§" if dotted else ending)
                if self._is_quoted_one(text, start, key):
                    key = (1, "", "", "#")
                if (
                    language.counts_next
                    and key == (number, "", "", "")
                    and number > 1000
                    and number % 1000
                    and not 1800 <= number < 2100
                    and language.counts_next.search(f"{ahead(text, start)}#{text[end : end + 30]}")
                ):
                    # "1222 спортсмени" are a thousand two hundred and twenty-two, not the last one of them.
                    key = (number, "", "", "#")
                # "25 enne" is written apart at times.
                drops = language.drops_vowel
                apart = re.match(rf"{SPACE}(?={drops}[ei](?!\w))", text[end:]) if drops else None
                if drops and end == m.end() and (text.startswith(drops, end) or apart):
                    said = language.say(language.first, number) or digits
                    # "Ventitreenne" and "ventiseienne" keep it.
                    said = said.removesuffix("é") + "e" * said.endswith("é")
                    end += len(apart[0]) if apart else 0
                    out.append(Found(start, end, None, said if said.endswith(("tre", "sei")) else said[:-1]))
                    continue
                if not ending and end == m.end() and self._stands_before(text, end):
                    # "3D" and "5G".
                    said = self._year(text, start, end, "") or language.say(language.first, number, decimals) or digits
                    letter = re.compile(rf"{LETTER}(?![\w-]|{LETTER})").match(text, end)
                    if letter and not decimals and letter[0] in language.letter_names:
                        # "3D" is "три дэ".
                        out.append(Found(start, letter.end(), None, f"{said} {language.letter_names[letter[0]]}"))
                        continue
                    out.append(Found(start, end, None, said + " "))
                    continue
                # "255-ФЗ" and "10-A": letters that are no ending stay as they are, and so does the stop in "5,5. Dann".
                if ending and not language.choices(key):
                    letter = m["ending"] if m["ending"] in language.letter_names and not decimals + unit else ""
                    if letter:
                        # "WASP 39-b" is "trzydzieści dziewięć be".
                        said = language.say(language.first, number) or digits
                        out.append(Found(start, end, None, f"{said} {language.letter_names[letter]}"))
                        continue
                    if ending == "." and unit and language.choices((number, decimals, unit, "")):
                        key, stop = (number, decimals, unit, ""), stop or bool(m["sign"])
                    else:
                        end = m.start("ending") - 1 if m["ending"] else m.start("glued") if m["glued"] else m.end() - 1
                        key = (number, decimals, "", "")
                if said := self._plain(text, start, end, key):
                    out.append(Found(start, end, None, said, stop=stop))
                    continue
                # "7 500 ₴Немає" needs a space after the unit.
                space = key[2] != "" and not text[end - 1].isalnum() and text[end : end + 1].isalpha()
                out.append(Found(start, end, key, stop=stop, space=space))
        return sorted([*out, *times])

    def _comma_groups(self, text: str, found: re.Match[str], digits: str, decimals: str) -> bool:
        """Whether "20,000" and "6,947 voluntarios" group thousands with a comma, as in Mexico and Puerto Rico.

        Nobody writes a decimal as ",000", nor money with three decimals. Where `comma_groups` is "all", three decimals
        are thousands too, unless a unit or a scale word follows: "1,500 kg" and "1,500 millones" keep the comma.
        """
        language = self.language
        groups = language.comma_groups
        if not groups or found["mark"] != "," or len(decimals) != 3 or len(digits) > 3 or digits[0] == "0":
            return False
        if decimals == "000":
            return True
        end = found.end()
        if groups != "all" or found["glued"] or self._scale_at(text, end):
            return False
        if found["sign"]:
            return True
        unit = self._unit_at(text, end, int(digits))[0]
        money = unit.startswith("x-") and any(
            s in SIGNS or re.fullmatch(r"[A-Z]{3}", s) for s in language.units[unit]["short"]
        )
        return (money or not unit) and not (language.big_words and self.big.match(text, end))

    def _is_quoted_one(self, text: str, start: int, key: Key) -> bool:
        return (
            key == (1, "", "", "")
            and self.language.bare_ordinals == "one"
            and QUOTE_OPENED.search(ahead(text, start)) is not None
        )

    def _before_singular(self, text: str, end: int, number: int) -> bool:
        """Whether a number above one stands before a noun in the singular, so that it is an ordinal: "4 jornada"."""
        nouns = self.language.ordinal_nouns
        return bool(nouns) and 1 < number < 100 and nouns.match(text, end) is not None

    def _last(self, text: str, found: re.Match[str]) -> bool:
        """Whether a number ends its sentence: "w sali 207. Potem", but not the heading "1. W Polsce"."""
        starts = self.everyday.begins and self.everyday.begins_at(text, found.end())
        return bool(starts) and bool(re.search(rf"[^\W\d_]{{2,}}[,)]?{SPACE}$", ahead(text, found.start())))

    @staticmethod
    def _cardinal(text: str, found: re.Match[str]) -> bool:
        """Whether a number is no ordinal: the second of "24/7", the minutes of "6:47" and "0034"."""
        digits = found["digits"]
        return re.search(r"(?<![\w/:.])\d+[/:]$", ahead(text, found.start())) is not None or (
            digits[0] == "0" and len(digits) > 2
        )

    @staticmethod
    def _ends_no_sentence(text: str, found: re.Match[str], ending: str) -> bool:
        letter = re.match(rf"{SPACE}+({LETTER})", text[found.end() :])
        goes_on = letter[1].islower() if letter else re.match(rf"{SPACE}?[-–—]{SPACE}?\d", text[found.end() :])
        return ending == "." and bool(found.groupdict().get("dot")) and bool(goes_on)

    def _plain(self, text: str, start: int, end: int, key: Key) -> str:
        """The plain reading of a number that nothing governs: "Boże Ciało 2021", "Квартал 95", "Opinie (0)".

        A name before it, a bracket round it, the start of a line or the end of a short one leave the model no case to
        find, so it gets none. "w 2021 roku", "з 95 років" and "do 100 g" have a word that governs.
        """
        language = self.language
        number, decimals, unit, ending = key
        if not language.plain_alone or decimals or ending not in {"", "."} or (ending and unit):
            return ""
        before, after = ahead(text, start), text[end : end + 60]
        word = re.search(rf"({LETTER}+)[.:]?{SPACE}$", before)
        # Governing words, and nouns that are numbered by a number of their own: "ст. 41", "ул. Мира 5".
        numbered = language.numbered and re.search(rf"(?:{language.numbered}|{language.streets}){SPACE}?$", before)
        # "Koniec części 1" is "pierwszej": a part of a whole has its own case and kind.
        if numbered or PARTS.search(before) or re.search(r"[\d,]\s?$", before) or re.match(r"\s?[\d%°/]", after):
            return ""
        segment = re.split(r"[\n|•;:!?(\[,]|\.\s|\s[-–—]\s", before)[-1]
        words = [w.lower() for w in re.findall(rf"{LETTER}+", segment)]
        # A date has its own case: "8 sierpnia 2007", "Травень 2017", "20 серпня 2017 року".
        dated = {*language.months, *language.year_after, *language.plain_years, language.date_noun, "rok", "roku"}
        nearby = re.match(rf"\s?({LETTER}+)", after)
        # A short word before it is mostly a preposition: "w 2021", "у 2008", "na 5".
        short = word and (len(word[1]) < 3 or (len(word[1]) == 3 and word[1].islower()))
        if (
            (word and word[1].lower() in {*language.case_after, *language.joins, *dated})
            or short
            or (nearby and nearby[1].lower() in dated)
        ):
            return ""
        if word and re.search(rf"\d\.?{SPACE}{LETTER}+\.?{SPACE}$", before):
            return ""
        # What follows: nothing, a closing sign, a capital letter, or a dash and a word of its own.
        # A capital is tested by the letter, not by a class of characters: "ł", "ś" and "č" are lower case.
        closed = re.match(r"[\s”»\"')\]]*(?:[.!?…:;,]*\s*$|\s[-–—]\s|[,;:]\s+[^\W\d])", after) or _capital(
            after, r"[\s”»\"')\]]*[.!?…:;,]*\s*[-–—]?\s*"
        )
        opened = re.search(r"(?:^|[\n|•])\s*[-–—•*·]?\s*$", before)
        year = not unit and 1000 <= number <= 2100
        if before.endswith("(") and after.startswith(")"):
            # "(1945)" after a film is a year with a case of its own.
            ok = not unit and not year
        elif year and (opened or EVENTS.search(before)):
            # "- 1986: Joan" is a year of its own, and so is "Чемпіонату Світу 2006,": the model gives it a case.
            ok = False
        elif opened:
            # A number that starts a line is a list number: "3. Akceptacja", "1) Диета", "- 8 Beata".
            # But not "2. Bundesligi." (one word and a full stop is a sentence).
            bullet = bool(re.search(r"[-–—•*·]\s*$", before)) or after.startswith(")")
            rest = after if ending != "." else " " + after.lstrip()
            ok = (
                not unit
                # Czech "8. HK" is "osmý": with a dot, the model chooses the ordinal or the count.
                and not (ending == "." and language.list_ordinals)
                and _capital(rest, r"\)?\s?\)?[.:]?\s*")
                and not re.match(rf"\)?\s?\)?[.:]?\s*{LETTER}+[.!?]", rest)
                and bool(ending or bullet)
            )
        elif not closed or not word:
            ok = False
        else:
            ok = bool(self._named(text, end, before, after, word, words, unit)) and not ending
            # A year after a label is a year, not a count: "Рік випуску: 1999", "Видано: 2008".
            ok = ok and not (
                year and (word[0].rstrip().endswith(":") or (word[1][0].islower() and after.lstrip().startswith(".")))
            )
            # A verb before a unit is no name: "коштує 250 грн".
            ok = ok and not (unit and word[1][0].islower())
        if not ok:
            return ""
        if unit:
            plain = {
                said
                for said, tables in language.options(number, "", unit, "").items()
                if any(not language.tables[t][0] and not language.tables[t][2] for t in tables)
            }
            return plain.pop() if len(plain) == 1 and number % 10 not in {1, 2, 3, 4} else ""
        said = language.unbent(number)
        return said + "." * bool(ending and said)

    def _named(
        self, text: str, end: int, before: str, after: str, word: re.Match[str], words: list[str], unit: str = ""
    ) -> bool:
        """A name or a title before the number: "Boże Ciało 2021", "Mavic 2 Enterprise", "Cena: 130 zł"."""
        language = self.language
        line = re.split(r"[\n|•]", before)[-1]
        first = len(words) == 1
        # Another word of the line in front, lowercase and short or governing, takes the capital away: "w Barwach 20".
        back = re.findall(rf"{LETTER}+", re.split(r"[\n|•;:!?(\[,]|\.\s|\s[-–—]\s", before)[-1])
        gov = len(back) > 1 and back[-2][0].islower() and (len(back[-2]) < 3 or back[-2].lower() in language.case_after)
        if word[0].rstrip().endswith(":") and first:
            return True  # a label: "Cena: 130 zł"
        if first and unit:
            return False  # "Oslavy 650 let": a unit makes the word before it no name
        if first:
            # A first word is a name only with capitalised words after it and nothing else: "Mavic 2 Enterprise".
            tail = re.split(r"[\n|•]", text[end:])[0].split()
            return (
                word[1][0].isupper()
                and bool(tail)
                and tail[-1][-1] not in ".!?"
                and all(w[0].isupper() or w[0].isdigit() for w in tail)
            )
        if word[1][0].isupper():
            return not gov
        # A plain word before it only in a short line (the whole line, not a clause of it).
        alone = re.match(r"[\s”»\"')\]]*[.!?…:;,]*\s*(?:$|\|)", after)
        lone = [w.lower() for w in re.findall(rf"{LETTER}+", line)]
        return bool(alone and len(lone) <= 5 and not any(w in language.case_after for w in lone))

    def _point(self, text: str, end: int, number: int, decimals: str) -> str:
        """Say the full stop of "LibreOffice 5.2" where decimals have a comma, unless a unit makes it a number."""
        language = self.language
        word = re.match(rf"{SPACE}({LETTER}+)", text[end:])
        if word and word[1].lower() in language.unit_words:
            # "Віха Survpoint 3.6 метра" and "6.99 euro" measure, "Avast 12.3 гарантирует" is a version.
            return ""
        if self._unit_at(text, end, number)[0] or self._scale_at(text, end) or re.match(r"'?[^\W\d_]", text[end:]):
            return ""
        zeros = len(decimals) - len(decimals.lstrip("0"))
        zero, rest = language.say(language.first, 0), language.say(language.first, int(decimals))
        after = [zero] * zeros + [rest] * (zeros < len(decimals))
        return " ".join(word or "" for word in [language.say(language.first, number), language.point, *after])

    @staticmethod
    def _titled(text: str, at: int) -> bool:
        """Whether a word with a capital and then small letters follows: "3.1 Materiały", not "27.5 BİN"."""
        word = re.match(rf"{SPACE}({LETTER}{{2}})", text[at:])
        return bool(word) and word[1][0].isupper() and word[1][1].islower()

    def _stands_before(self, text: str, at: int) -> bool:
        """Whether letters that follow the digits at once are a word of their own: "3D", "5c", French "21ans"."""
        letters = re.compile(rf"{LETTER}+").match(text, at)
        if not letters:
            return False
        latin = letters[0][0].isascii()
        if len(letters[0]) == 1 or (latin and (letters[0][0].isupper() or self.language.cyrillic)):
            return True
        joined = self.language.joined_words
        return len(letters[0]) > 1 and not (self.language.joins_words and (not joined or joined.fullmatch(letters[0])))

    def _scale_ends(self, text: str, at: int) -> bool:
        """Whether the full stop of "20 тыс." also ends the sentence."""
        return text[at - 1] == "." and (not text[at:].strip() or self.everyday.begins_at(text, at, amount=True))

    def _scale_at(self, text: str, at: int) -> re.Match[str] | None:
        scale = self.scale.match(text, at)
        rule = scale and self.language.short_if.get(scale["scale"])
        return scale if not rule or rule.match(text, scale.end("scale")) else None

    def _big_money(self, number: int, decimals: str, big: str, sign: str, case: str = "") -> str:
        """Money before a big word: "R$ 3 milhões" is said "três milhões de reais"."""
        language = self.language
        noun = language.unit(language.short[sign][0], "other", case) or ""
        return f"{language.say(language.counting, number, decimals)} {big} {language.after_million(noun)}"

    def _year(self, text: str, start: int, end: int, unit: str) -> str:
        """A year after a month or a season is a genitive: "5 мая 1985 г.", "летом 1986"."""
        language, digits = self.language, re.match(r"(?:1[89]|20)\d\d(?!\d)", text[start:end])
        word = re.search(rf"({LETTER}+)\.?{SPACE}$", ahead(text, start))
        if digits and word and not unit and word[1].lower() in language.plain_years:
            return language.unbent(int(digits[0]))
        if not digits or not word or word[1].lower() not in language.before_year or unit not in {"", "duration-year"}:
            return ""
        # "В мае 2000 рублей" counts them.
        if digits[0].endswith("00") and not unit and not text[end:].startswith(f" {language.date_noun}"):
            return ""
        said = language.ordinal(int(digits[0]), "masculine", "genitive")
        return f"{said} {language.date_noun}" if said and unit else said

    def _cents(self, number: int, decimals: str, unit: str) -> str:
        """Money with two decimals: "3,50 €" is "trois euros cinquante"."""
        language = self.language
        if not language.cents or not unit.startswith("x-") or len(decimals) != 2:
            return ""
        if unit in language.cents.get("no_cents", ()):
            # "0,15 cent" is a part of a cent, not euros and cents.
            return ""
        named = [name for name in language.cents if name.startswith("x-")]
        if named and unit not in named and "other" not in language.cents:
            # Czech names the cents of a few kinds of money only; "2,50 dB" and "5,50 £" stay decimals.
            return ""
        cents, names = int(decimals), language.cents.get(unit, language.cents)
        if not number and cents and (alone := language.cents.get("alone")):
            return f"{language.say(language.first, cents)} {alone[cents != 1]}"
        count = "one" if decimals == "01" else language.plural(cents) if "few" in names else "other"
        name = names.get(count, names.get("other", ""))
        if language.before_nouns:
            small = f"{language.say(language.first, cents)}{name}"
            count = language.unit(unit, language.plural(number), "")
            return f"{language.say(language.first, number)} {count}{language.cents['join']}{small}" if number else small
        options = language.options(number, "", unit, "")
        # The nominative where the language bends the money: the first in order may be any case.
        plain = [
            o
            for o, tables in options.items()
            if any(not language.tables[t][0] and not language.tables[t][2] for t in tables)
        ]
        whole = plain or language.choices((number, "", unit, ""))
        said = language.say(language.counting if name else language.first, cents)
        # Czech "padesát jedna haléřů".
        said = language.compound(said, cents, count, "") if said and name else said
        return f"{whole[0]}{language.cents['join']}{said}{name}"

    def _before_noun(self, text: str, end: int, number: int) -> str:
        """A round million before a noun: "1 000 000 habitants" is "un million d'habitants"."""
        language = self.language
        if "noun" not in language.million_join or not number or number % 10**6:
            return ""
        noun = re.match(rf"{SPACE}(?=(?:{language.million_join['noun']}))({LETTER}+)", text[end:])
        said = noun and f"{language.say(language.counting, number)} {language.after_million(noun[1])}"
        return said[: -len(noun[1])].rstrip() if noun and said else ""

    def _times(self, text: str) -> list[Found]:
        """Times that have one form only: "9h30" is "neuf heures trente", "alle 9.30" is "alle nove e trenta"."""
        out, language = [], self.language
        join, named, zero = (language.clock_form.get(name) for name in ("join", "hour", "zero"))
        for m in self.clock.finditer(text):
            start = m.start("hour") if m["hour"] else m.start("dotted")
            hour, minute = int(m["hour"] or m["dotted"]), int(m["minute"] or m["after"])
            # "48h00" is a time of two days, where the hours are named: "quarante-huit heures".
            if hour > 24 and not (named is True and m["hour"] and text[m.end("hour")] != ":"):
                continue
            said = language.say(language.clock_table, hour) or str(hour)
            if named is True or (named and not minute):
                said += f" {language.unit('duration-hour', language.plural(hour), '')}"
            half = re.sub(r"[^apm]", "", (m["half"] or "").lower())
            if not minute and not half:
                said += language.clock_form.get("whole", "")
            if minute:
                less = f"{zero if isinstance(zero, str) else language.say(language.first, 0)} "
                less = less if zero and minute < 10 else ""
                said += f"{join}{less}{language.say(language.clock_form.get('minutes', language.first), minute)}"
            # The same in every spelling: "5pm", "5 PM" and "5 p.m." are "five p.m".
            said += f" {'.'.join(half)}" if half else ""
            out.append(Found(start, m.end(), None, said, stop=(m["half"] or "").endswith(".")))
        return out

    def _joined(self, number: int) -> str:
        """The first part of a word such as "10-річний"."""
        if number in self.language.joined or number > max(self.language.joined, default=number):
            return self.language.joined.get(number, "")
        if self.language.joined:
            said = ""
            for part, word in sorted(self.language.joined.items(), reverse=True):
                if part <= number:
                    said, number = said + word, number - part
            return said if not number else ""
        said = self.language._write(self.language.prefix, number) if self.language.prefix else None  # noqa: SLF001
        return self.language.tidy(said) if said else ""

    def _romans(self, text: str) -> list[Found]:
        out: list[Found] = []
        kind = ""
        for m in self.roman.finditer(text):
            number = from_roman(m["digits"])
            unit, end, stop = self._unit_at(text, m.end(), number, roman=True)
            dot = int(bool(self.language.mark) and re.match(rf"\.{SPACE}{LETTER}", text[m.end() :]) is not None)
            noun = re.match(rf"{SPACE}({LETTER}+)", text[m.end() + dot :])
            if (
                unit
                and m["digits"] not in self.language.no_unit
                and any(
                    len(short) > 1
                    for short in self.language.units[unit]["short"]
                    if short.rstrip(".") in text[m.end() : end]
                )
            ):
                # "W XIX w. Łódź była": a sentence of nothing but a century does not end there.
                begins = re.search(rf"(?:^|[.!?]{SPACE}){LETTER}{{1,2}}{SPACE}$", ahead(text, m.start()))
                out.append(Found(m.start(), end, (number, "", unit, "o"), stop=stop and not begins))
            elif (own := self.rules.roman(m, noun[1] if noun else "", dot)) is not None:
                out += own
            elif self.language.roman_ordinals_to:
                before = re.search(rf"({LETTER}+)\.?{SPACE}$", ahead(text, m.start()))
                linked = bool(out) and text[out[-1].end : m.start()].strip() in self.language.joins | {",", "-", "–"}
                kind = self._roman_kind(m, before[1] if before else "", noun[1] if noun else "", kind if linked else "")
                if kind == "o":
                    suffix = m.groupdict().get("suffix") or ""
                    key = (number, "", "", suffix)
                    out.append(
                        Found(m.start(), m.end(), key if suffix and self.language.choices(key) else (*key[:3], "o"))
                    )
                elif kind and (said := self._after_noun(number, kind)):
                    out.append(Found(m.start(), m.end(), None, said))
            elif (noun and noun[1].lower() in self.language.roman_before) or (
                (len(m["digits"]) > 1 and re.search(LETTER + r"{3,} $", ahead(text, m.start())))
                or (self.language.roman_alone and self._alone(m))
            ):
                out.append(Found(m.start(), m.end() + dot, (number, "", "", "o")))
        return out

    def ranges(self, text: str, place: Found) -> bool:
        """Whether a dash before this place means "to"."""
        hour = rf"(?:\d{{1,2}}:[0-5]\d(?:{SPACE}?[AaPp]\.?[Mm]\b\.?)?|\d{{1,2}}{SPACE}?[AaPp]\.?[Mm]\b\.?)"
        clock = re.search(rf"(?<![\d:.]){hour}(?:{SPACE}[A-Z]{{3,4}})?{SPACE}?[-–—]{SPACE}?$", ahead(text, place.start))
        if clock:
            if re.match(hour, text[place.start :]):
                return True
            # "Matthew 11:28-29" and "10:30-45": a second end below an hour that is more than the minutes.
            minutes = re.search(r":(\d\d)", clock[0])
            two = re.match(r"\d{1,2}(?![\d:]|[.,]\d)", text[place.start :])
            return bool(minutes and two and int(minutes[1]) < int(two[0]))
        # "Ps. 48:2-4" and "Helaman 10:1-2": a verse after the colon starts a range too.
        one = re.search(
            rf"(?:({LETTER}+)\W{{1,2}})?(?<![\d.,/-])(\d[\d.,]*){SPACE}?(?:%|{LETTER}{{1,3}}|°[CF]?)?{SPACE}?[-–—]{SPACE}?$",
            ahead(text, place.start),
        )
        sign = either(self.language.signs)
        # "a 10-15-minute walk" has a hyphen after the second end too.
        two = re.match(
            rf"(?:{sign})?\W{{0,2}}(\d[\d.,]*)(?![–—\d]|-(?!{LETTER}))(?:{SPACE}({LETTER}+))?", text[place.start :]
        )
        if not one or not two:
            return False
        # "Lancet 2013;75:1-7": the pages of a volume of a year.
        if re.search(rf";{SPACE}?\d+:{SPACE}?\d[\d.,]*{SPACE}?[-–—]{SPACE}?$", ahead(text, place.start)):
            return False
        # "03–10 years" and "06-07" have ends of one width; "03-125" is a code.
        padded = re.fullmatch(r"\d\d", one[2]) and re.fullmatch(r"\d\d", two[1])
        if not padded and (re.match(r"0\d", one[2]) or re.match(r"0\d", two[1])):
            return False
        low, high = (amount(n.rstrip(".,")) for n in (one[2], two[1]))
        # "555-1234" is a telephone, "900-1000" a range.
        if re.match(r"\d{3}-\d{4}(?!\d)", f"{one[2]}-{two[1]}") and (low % 50 or high % 50):
            return False
        after = place.start + two.end(1)
        # "35-315 Rzeszów" is a postal code, "semaine 4-2017" a week of a year, "ATR 72-600" a model.
        tight = re.search(r"\d-$", one[0])
        if tight and re.match(r"\d\d-\d{3}(?!\d)", f"{one[2]}-{two[1]}") and _capital(text[after:], SPACE):
            return False
        if low < 100 and 1900 <= high < 2100 and high % 100 and not re.search(r"[.,]", one[2] + two[1]):
            return False
        # "KONTAN WEEKLY, 18-24 Januari" has a comma between: the capitals name no model there.
        named = one[1] and re.search(rf"{re.escape(one[1])}(?:{SPACE}|-)?{re.escape(one[2])}", one[0])
        if named and len(one[1]) > 1 and one[1].isupper() and not self.unit.match(text, after) and high < 1900:
            return False
        # Polish "281 zł - 358 zł": two amounts, each with its unit, keep their own case.
        if self.language.range_case and re.search(rf"\d{SPACE}?{LETTER}+\.?{SPACE}?[-–—]{SPACE}?$", one[0]):
            return False
        # "2017-2018" is one season where the language says so.
        if self.language.seasons and high == low + 1 and 1900 <= low < 2100:
            return False
        score = {(one[1] or "").lower()} & self.language.scores or {(two[2] or "").lower()} & self.language.scored
        # "Showing 1-1 of 1" and "12-1 PT": the ends of a span of pages or of hours may be equal or fall.
        span = self.language.spans and re.match(
            rf"{SPACE}?(?:{self.language.spans})(?!\w)", text[place.start + len(two[1]) :]
        )
        # "0-2" is mostly a score.
        return (low < high or bool(span)) and not (score and high < 200) and not (one[2] == "0" and high < 6)

    def is_score(self, text: str, place: Found) -> bool:
        """Whether two numbers with a hyphen are points of a match: "empate de 1-1"."""
        near = self.language.score_word.get("near")
        one = re.search(r"(?<![\w.,/-])(\d{1,2})-$", ahead(text, place.start))
        two = re.match(r"(\d{1,2})(?![\w/-]|[.,]\d)", text[place.start :])
        if not near or not one or not two:
            return False
        beside = ahead(text, place.start)[-40 : -len(one[0])] + "|" + text[place.start + two.end() :][:25]
        return re.search(rf"(?i)(?<!\w)(?:{near})(?!\w)", beside) is not None

    @staticmethod
    def _alone(found: re.Match[str]) -> bool:
        """A Roman number by its letters alone, in an alphabet without them: "Петр I", but not "iPhone X" or "I am"."""
        text = found.string
        beside = text[max(0, found.start() - 2) : found.start()] + text[found.end() : found.end() + 2]
        return (
            found["digits"] != "X"
            and roman(from_roman(found["digits"])) == found["digits"]
            and beside.strip() != ""
            and not re.search(r"[A-Za-z]", beside)
        )

    def _roman_kind(self, found: re.Match[str], before: str, noun: str, last: str) -> str:
        """How to say it: "o" is an ordinal before its noun ("XXI secolo"), the rest stands after one ("Luis XIV")."""
        language, digits = self.language, found["digits"]
        if roman(from_roman(digits)) != digits:
            return ""
        if suffix := found.groupdict().get("suffix"):
            return "o" if language.ends_roman(from_roman(digits), suffix) else ""
        # "Francisco I. Madero" has an initial.
        if len(digits) == 1 and re.match(rf"\.{SPACE}[^\W\d_a-z]", found.string[found.end() :]):
            return ""
        after = re.compile(rf"(?:'|{SPACE})({LETTER}+)").match(found.string, found.end())
        if digits == "I" and after and after[1].lower() in language.not_after_one:
            return ""
        if language.ruler_article and before and before[0].islower() and len(digits) == 1:
            return ""
        if known := language.roman_after.get(before.lower()) or language.rulers.get(before) or last:
            return known
        if noun.lower() in language.roman_before:
            return "o"
        if len(digits) < 2 or (language.ruler_article and digits in language.not_roman):
            return ""
        return "o" if noun and (not before or before.lower() in language.roman_articles) else "count"

    def _after_noun(self, number: int, kind: str) -> str | None:
        language = self.language
        if kind == "ruler" and number <= language.roman_ordinals_to:
            return language.ruler_article + language.ordinal(number, "", "")
        if kind != "count" and number <= language.roman_ordinals_to:
            for table, (ordinal, gender, case, _) in language.tables.items():
                if ordinal and gender == kind and not case and "plural" not in table:
                    return language.say(table, number)
        return language.say(language.first, number)


class Model(Protocol):
    """What a reader needs from the model, with PyTorch or without."""

    def read_options(self, letters: np.ndarray) -> np.ndarray: ...

    def read_places(self, letters: np.ndarray, spans: np.ndarray) -> np.ndarray: ...


class Picked(NamedTuple):
    options: list[str]
    vectors: np.ndarray


class Piece(NamedTuple):
    """A part of the text as it is said. `written` is what stood there, "" for text that stays as it was."""

    said: str
    written: str = ""
    # Every option of the model and its share, the best one first.
    options: tuple[tuple[str, float], ...] = ()


class Reader:
    def __init__(self, language: Language, model: Model | None = None, letters: Letters | None = None) -> None:
        self.language, self.model, self.letters = language, model, letters
        self.finder = Finder(language)
        self.known: dict[Key, Picked | None] = {}

    def _options(self, key: Key) -> Picked | None:
        if key not in self.known:
            options = self.language.choices(key)
            self.known[key] = None
            if options:
                letters = np.zeros((len(options), max(5, *map(len, options))), np.int64)
                for i, option in enumerate(options):
                    letters[i, : len(option)] = self.letters.encode(option)
                self.known[key] = Picked(options, self.model.read_options(letters))
        return self.known[key]

    def _pick(self, text: str, places: list[tuple[int, int, Key]]) -> list[list[tuple[str, float]]]:
        """The options for each place with their shares, the best one first."""
        if not self.model or not self.letters:
            return [[(said, 1.0) for said in self.language.choices(key)[:1]] for _, _, key in places]
        out = []
        for first, last in parts(text, ((start, end) for start, end, _ in places)):
            inside = [(start - first, end - first, key) for start, end, key in places if first <= start < last]
            if inside:
                out += self._pick_in(text[first:last], inside)
        return out

    def _pick_in(self, text: str, places: list[tuple[int, int, Key]]) -> list[list[tuple[str, float]]]:
        letters = self.letters.encode(text).astype(np.int64)[None]
        spans = np.array([(0, start, end - 1) for start, end, _ in places])
        out = []
        for vector, (_, _, key) in zip(self.model.read_places(letters, spans), places, strict=True):
            if not (offered := self._options(key)):
                out.append([])
                continue
            scores = offered.vectors @ vector / len(vector) ** 0.5
            shares = np.exp(scores - scores.max())
            order = np.argsort(-scores, kind="stable")
            out.append([(offered.options[i], float(shares[i] / shares.sum())) for i in order])
        return out

    def read(self, text: str) -> str:
        return "".join(piece.said for piece in self.pieces(text))

    def pieces(self, text: str) -> list[Piece]:
        text = self.finder.prepare(text)
        found = self.finder.find(text)
        asked = [(p.start + p.minutes, p.end, p.key) for p in found if p.key]
        picked = iter(self._pick(text, asked) if asked else [])
        lists = [next(picked) if place.key else [] for place in found]
        cases = self.language.cases
        lists = [
            cases.choose(
                place.key[1],
                text[: place.start],
                text[place.end :],
                options if place.key[1] in self.language.both else [],
            )
            if place.key and place.key[0] == "w" and place.key[1] in cases.words
            else options
            for place, options in zip(found, lists, strict=True)
        ]
        if self.language.one_case:
            lists = [self._one_case(text, found, n, options) for n, options in enumerate(lists)]
        ranged, froms = self._agree(text, found, lists)
        if self.language.zero_noun:
            lists = [
                [(self.language.settled(place.key, said), share) for said, share in options]
                if place.key and place.key[0] != "w"
                else options
                for place, options in zip(found, lists, strict=True)
            ]
        out, position, word = [], 0, ("", "")
        for n, (place, options) in enumerate(zip(found, lists, strict=True)):
            out.append(Piece(text[position : place.start]))
            touches = position == place.start and len(out) > 1 and out[-2].said[-1:].isalpha()
            position, written = place.end, text[place.start : place.end]
            # A place with both has one reading here; its key is there for the training.
            said = place.said or (options[0][0] if options else written) if place.key else place.said
            if place.key and place.key[0] == "w":
                word = (place.key[1], said)
                if written[:1].isupper() and written[1:2].islower():
                    said = self.language.capital(said)
            elif place.agrees and place.agrees[0] == word[0]:
                said = self.language.ordinal_of_word(*word, place.agrees[1]) or said
            if place.minutes and place.key:
                # Minutes are never ordinals: "09:30" is not "девять тридцатого".
                said = next((o for o, _ in options if not self._ordinal_only(place.key, o)), said)
                said = self._minutes(place.key[0], said)
            elif place.space:
                said += " "
            elif place.stop and re.match(r"\s*$|\s+[^\W\d_a-z]", text[place.end :]) and self._ends(text, place.end):
                said += "."
            if n in froms:
                said = f"{self.language.range_from[0]} {said}"
            # Russian says "от" and "до" only where the ends agree in their case.
            agreed = not self.language.range_from or n in ranged
            if self.language.range_word and agreed and self.finder.ranges(text, place):
                out[-1] = Piece(out[-1].said.rstrip(" \u00a0-–—") + f" {self._range_word(text, place.start)} ")
            elif not self.finder.rules.alone and re.search(r"\d(?:%|°[CF]?)?[–—-]$", ahead(text, place.start)):
                score = f" {self.language.score_word['word']} " if self.finder.is_score(text, place) else " "
                out[-1] = Piece(out[-1].said[:-1] + score)
            before = ahead(text, place.start)
            shortened = n and found[n - 1].end == place.start and found[n - 1].key and found[n - 1].key[0] == "w"
            if not place.start or (
                re.search(r"[.!?…]\s+$", before)
                and not shortened
                and not NUMBERED.search(before)
                and not self.finder.names_number.search(before)
            ):
                said = self.language.capital(said)
            spaced = not self.finder.rules.alone
            if spaced and said[:1].isalpha() and (touches or (place.start and text[place.start - 1].isalpha())):
                # "CapuccinoR$ 810,41R$ 491,83": the words of the money stand apart from the letters beside them.
                said = " " + said
            following = text[place.end : place.end + 1]
            # "41CrossRef" and "11:42Citação": a word glued to the digits starts a word of its own.
            glued = written[-1:].isdigit() and following.isupper()
            if (
                spaced
                and said[-1:].isalpha()
                and (any(sign in written for sign in SIGNS) or glued)
                and following.isalpha()
            ):
                said += " "
            out.append(Piece(said, written, tuple(options)))
        return [piece for piece in [*out, Piece(text[position:])] if piece.said or piece.written]

    def _one_case(
        self, text: str, found: list[Found], n: int, options: list[tuple[str, float]]
    ) -> list[tuple[str, float]]:
        """The options that the word before the number allows: "при 20 °C" is never "при двадцать градусов"."""
        place, following = found[n], found[n + 1] if n + 1 < len(found) else None
        # People say "к девятнадцать тридцать", and half of a time never bends alone.
        timed = place.minutes or (following and following.minutes and following.start == place.end)
        if not options or timed or place.key[0] == "w" or place.key[3] == "§":
            return options
        word = re.search(rf"(?<!\w)({LETTER}+){SPACE}([-–−+]?)$", ahead(text, place.start))
        case = self.language.one_case.get(word[1][0].lower() + word[1][1:]) if word else None
        if word and word[1][0].isupper() and re.search(rf"[\w,]{SPACE}?$", ahead(text, place.start)[: word.start()]):
            # "Калий К 770" and "корпус 1, К 404": a letter and no word.
            return options
        if case == "accusative" and self._dated(text, place):
            # "Прошёл 17 октября" is a day, and nothing that somebody passed.
            return options
        if case is None:
            return self._free(ahead(text, place.start), place.key, options)
        # "При первом градусе" is no reading of "при 1 °C", but years and hours may be ordinals. What is bought or left
        # is counted.
        unit = place.key[2]
        counted = (
            not place.key[0]
            or word[2]
            or (unit and not unit.startswith("duration"))
            or (case in {"", "accusative"} and not place.key[3])
        )
        fitting = {
            said
            for said, tables in self.language.options(*place.key).items()
            for ordinal, _, own, _ in (self.language.tables[table] for table in tables)
            if own == case and not (ordinal and counted)
        }
        return [option for option in options if option[0] in fitting] or options

    def _dated(self, text: str, place: Found) -> bool:
        month = re.match(rf"{SPACE}({LETTER}+)", text[place.end :])
        return bool(month) and month[1].lower() in self.language.months

    def _free(self, before: str, key: Key, options: list[tuple[str, float]]) -> list[tuple[str, float]]:
        """A price or a way after a finished phrase stands alone: "для дорослих 160 грн", "do jeziora 400 m"."""
        language, unit = self.language, key[2]
        if not language.phrase or not (unit or key[1]) or unit.startswith(("duration-year", "duration-century")):
            return options
        if not key[0] or not language.phrase.search(before):
            return options
        free = {
            said
            for said, tables in language.options(*key).items()
            for ordinal, _, case, _ in (language.tables[table] for table in tables)
            if (not case or (unit and case == "accusative")) and not ordinal
        }
        return [option for option in options if option[0] in free] or options

    def _agree(self, text: str, found: list[Found], lists: list[list[tuple[str, float]]]) -> tuple[set[int], set[int]]:
        """The two ends of a range are one choice: "6-12 м/мин" is never "шесть двенадцати".

        The model picks for each end; here the pair is picked by the form both ends can have together, the one with the
        best shares of the two. The best option of each end that has that form goes first. Where the end after the
        range word has a case of its own (Polish "dwanaście do piętnastu lat"), the pair has that case there; where the
        first end has a word of its own (Russian "от двенадцати до двадцати четырёх"), both have it.

        Returns the second ends whose range word may be said, and the first ends that get the word before them.
        """
        language, said, froms = self.language, set(), set()
        for i in range(1, len(found)):
            two, k = found[i], i - 1
            # "11:00-19:00" pairs the hours: the minutes stand between them.
            if found[k].minutes and k and found[k - 1].end == found[k].start:
                k -= 1
            one = found[k]
            if not (one.key and two.key and "w" not in {one.key[0], two.key[0]} and lists[k] and lists[i]):
                continue
            if not re.fullmatch(rf"{SPACE}?[-–—]{SPACE}?", text[found[i - 1].end : two.start]):
                continue
            if one.minutes or two.minutes or not self.finder.ranges(text, two):
                continue
            case, start = language.range_case, ""
            word = re.search(rf"({LETTER}+){SPACE}?$", ahead(text, one.start))
            word = word[1].lower() if word else ""
            if word in language.range_by:
                # Polish "między dwunastą a piętnastą": both ends have the case of the word before them.
                case = ""
            elif language.range_from:
                # "около 5-10 км" and "в 1941-1945 годах" have a word that governs both ends: no "от", no "до".
                if word in language.case_after and word not in language.range_from:
                    case = ""
                else:
                    start = "" if word in language.range_from else language.range_from[0]
            # Polish has a case for the second end: "przy dziesięciu do piętnastu stopni".
            only = None if case else language.one_case.get(word)
            tables = [language.options(*place.key) for place in (one, two)]
            # The best option of each end in each table.
            best_of: list[dict[str, tuple[str, float]]] = [{}, {}]
            for side, j in enumerate((k, i)):
                for option, share in lists[j]:
                    for table in tables[side].get(option, ()):
                        if table not in best_of[side] or best_of[side][table][1] < share:
                            best_of[side][table] = (option, share)
            # "1992-2000 рр." are years, said with ordinals: never "одної тисячі дев'ятисот дев'яноста двох".
            years = (one.key[2], two.key[2]) in {("", "duration-year"), ("", "duration-years")} and all(
                1000 <= place.key[0] <= 2100 for place in (one, two)
            )
            best: tuple[float, str, str] | None = None
            for first, low in best_of[0].items():
                if years and not language.tables[first][0]:
                    continue
                for second, high in best_of[1].items():
                    if only and language.tables[second][2] != only:
                        # "При 15-20 °C": "пятнадцати" is also a genitive, "градусов" is not what "при" takes.
                        continue
                    if not self._pairs(first, second, case, both=bool(language.range_from)):
                        continue
                    if not best or low[1] * high[1] > best[0]:
                        best = (low[1] * high[1], low[0], high[0])
            if best:
                for j, option in ((k, best[1]), (i, best[2])):
                    lists[j].sort(key=lambda o, option=option: o[0] != option)
            if not language.range_from or (best and case):
                said.add(i)
                if start:
                    froms.add(k)
        return said, froms

    def _pairs(self, first: str, second: str, case: str, *, both: bool) -> bool:
        """Whether two tables may say the ends of one range."""
        if not case:
            return first == second
        one, two = self.language.tables[first], self.language.tables[second]
        return (
            one[0] == two[0]
            and one[1] == two[1]
            and one[3] == two[3]
            and two[2] == case
            and (not both or one[2] == case)
        )

    def _range_word(self, text: str, at: int) -> str:
        """The word between the ends of a range.

        "entre 15-20" is "entre quince y veinte", and "del 3-7" is "del tres al siete".
        """
        language = self.language
        before = re.search(rf"({LETTER}+){SPACE}[^\s\d]{{0,3}}\d[\d.,:]*{SPACE}?[-–—]{SPACE}?$", ahead(text, at))
        return (before and language.range_by.get(before[1].lower())) or language.range_word

    @staticmethod
    def _ends(text: str, at: int) -> bool:
        rest = text[at:].lstrip()
        return not rest or rest[0].isupper()

    def _ordinal_only(self, key: Key, said: str) -> bool:
        tables = self.language.options(*key).get(said, ())
        return bool(tables) and all(self.language.tables[name][0] for name in tables)

    def _minutes(self, minutes: int, said: str) -> str:
        if not minutes:
            return ""
        zero = self.language.say(self.language.first, 0)
        return f" {zero} {said}" if minutes < 10 else f" {said}"
