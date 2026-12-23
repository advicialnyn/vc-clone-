"""German: a Roman number after a name is a count ("Kapitel III"), a letter after the number of a law a letter.

Also postal codes, dates written the short way, signs before a number and numbers glued to the next word.
"""

import re

from mimvox_normalizer import rules
from mimvox_normalizer.rules import LETTER, SPACE, Found, ahead
from mimvox_normalizer.shapes import CODE
from mimvox_normalizer.written import from_roman, roman

RULERS = (
    r"Friedrich|Wilhelm|Karl|Ludwig|Heinrich|Otto|Konrad|Lothar|Rudolf|Albrecht|Maximilian|Ferdinand|Leopold|Joseph"
    r"|Josef|Franz|Philipp|Georg|Johann|Johannes|Paul|Pius|Benedikt|Leo|Gregor|Innozenz|Clemens|Urban|Bonifatius"
    r"|Sixtus|Julius|Alexander|Nikolaus|Peter|Iwan|Katharina|Elisabeth|Elizabeth|Maria|Viktoria|Victoria|Christian"
    r"|Gustav|Eduard|Edward|Richard|Jakob|James|Charles|Henry|George|William|Louis|Napoleon|Ramses|Amenophis"
    r"|Thutmosis|Kleopatra|Ptolemaios|Sigismund|Wenzel|Ottokar|August|Kasimir|Stanislaus|Harald|Olav|Haakon|Carl"
    r"|Felipe|Carlos|Mehmed|Selim|Süleyman|Adolf|Ernst|Ulrich|Eberhard|Berthold|Hermann|Bernhard|Johanna|Anna"
    r"|Antiochos|Seleukos|Ptolemäus|Darius|Xerxes|Artaxerxes|Ramses|Sethos|Tutanchamun|Mithridates|Tigranes"
)
# At the start of a sentence and before a verb.
RULER = re.compile(
    rf"(?P<name>(?:^|(?<=[.!?]\s))(?:(?:Kaiser|König|Papst|Zar|Kurfürst|Herzog)(?:in)? )?(?:{RULERS}))"
    r" (?P<digits>[IVX]+)\.(?= [a-zäöü])",
    re.MULTILINE,
)
QUEEN = re.compile(r"in (?=[A-Z])|(?:Katharina|Elisabeth|Elizabeth|Maria|Viktoria|Victoria|Kleopatra|Johanna|Anna)$")
NUMBERED = (
    r"kapitel|teil|band|buch|artikel|absatz|abschnitt|akt|szene|typ|stufe|klasse|kategorie|phase|folge|staffel"
    r"|anhang|anlage|titel|liga|gruppe|welle|serie|serien|version|episode|stadium|abteilung|division|level"
)
NOT_NAMES = (
    r"der|die|das|dem|den|des|ein|eine|einer|einem|einen|eines|im|am|zum|zur|beim|vom|ins|in|an|auf|bis|seit|nach"
    r"|vor|von|mit|für|um|ab|ca|und|oder|sowie|bzw|als|wie"
)

# Swiss "12'400" groups its thousands with an apostrophe, German ones with a full stop. Feet and minutes ("5'11",
# "7'46") have fewer digits after it.
SWISS = re.compile(r"(?<![\w.,:'’`´])([1-9]\d{0,2}(?:['’`´]\d{3})+)(?![\d'’`´]|[.,]\d)")
# The hyphens that do not break a line stand for a dash between numbers: "1804‑1857".
HYPHEN = re.compile(r"(?<=\d)[‐‑‒](?=\d)")
# "3rd Level Support" and "1st Class" are English loan words.
ENGLISH = {"1st": "First", "2nd": "Second", "3rd": "Third", "4th": "Fourth", "5th": "Fifth"}
ENGLISH_ORDINAL = re.compile(r"(?<![\w.,])([1-5](?:st|nd|rd|th))(?=[ -][A-Z])")
# "(7'46'')" is a length of time in minutes and seconds.
MINUTES_SECONDS = re.compile(r"(?<![\w.,'’])(\d{1,3})['’′]([0-5]\d)(?:''|’’|″|\"|”)(?![\w'’″\"”])")
# "45:00 min" and "3:20 Min." are minutes and seconds, never a score or a time of the day.
MINUTES = re.compile(rf"(?<![\d:.,])(\d{{1,3}}):([0-5]\d)(?!:\d){SPACE}?(?:min|Min)(?:\.(?={SPACE}+[a-zäöüß]))?(?!\w)")
# "in >30 Stunden" and "(<5 %)": after a word that asks for an amount or in brackets. A ">" at the start of a line
# quotes an e-mail, "a > b" compares, "Filme > 2007" is a path, and "<3" is a heart.
SIGNS = {">": "mehr als", "<": "weniger als", "≥": "mindestens", "≤": "höchstens"}
SIGN = re.compile(r"([<>≥≤]) ?(?=\d)(?!3(?!\d|[.,]\d))")
AMOUNT = re.compile(
    rf"(?:[(\[]|(?<!\w)(?i:in|im|von|vom|bei|beim|mit|auf|ab|bis|um|nach|seit|zu|zum|zur|über|unter|noch|nur|ca\.|sind"
    rf"|ist|dauert|kostet|wiegt){SPACE})$"
)
# "1xvorhanden" is "einmal vorhanden"; a short word after it ("1xbet") is a name.
TIMES_GLUED = re.compile(r"(?<![\w.,/-])(\d{1,3})[xX×](?=[a-zäöüß]{4,})")
# "1/2 - 2 Tabletten" is half a tablet to two.
FRACTION_RANGE = re.compile(rf"(?<![\w./,-])([123]/[234]){SPACE}?[-–]{SPACE}?(?=\d)")
# Words that tell that "22.05" and "8.11.20" are dates.
DATE_WORDS = r"(?:am|vom|zum|seit|bis zum|bis|ab|Stand|Datum|den|dem)"
DAY = r"(0?[1-9]|[12]\d|3[01])"
MONTH = r"(0?[1-9]|1[0-2])"
YEAR = r"((?:19|20)\d\d)"
# A date after letters and a slash, as at the end of a news text: "(ldi/vla/05.06.2013)".
SLASH_DATE = re.compile(rf"(?<=[^\W\d_]/){DAY}\.{MONTH}\.{YEAR}(?![\d.]\d)")
# "bis zum 8.11.20": a year of two digits, after a word that asks for a date.
SHORT_YEAR = re.compile(rf"(?<!\w)(?P<word>{DATE_WORDS}){SPACE}{DAY}\.(\d\d)\.(\d\d)(?![\d%]|[.,:/-]\w)")
# "12.2017": a month and a year; nobody writes a decimal with a full stop and four digits after it.
MONTH_YEAR = re.compile(rf"(?<![\w.,/:-]){MONTH}\.{YEAR}(?![\d.,]\d|\w|{SPACE}?[%€$])")
# "am 22.05 und 23.05": a day and a month without the last full stop.
DAY_MONTH = re.compile(
    rf"(?<!\w)(?P<word>am|vom|zum|seit|bis zum|und|bis|[-–]){SPACE}?{DAY}\.(\d\d)"
    rf"(?![\d%€$]|[.,:]\d|{SPACE}?(?:Uhr|h)(?!\w))"
)
# "14/05-2019", "1/28/2003": a slash date with a dash before the year, and one with the month first.
DASH_YEAR = re.compile(rf"(?<![\w./-])(0[1-9]|[12]\d|3[01])/(0[1-9]|1[0-2])-{YEAR}(?![\w/-]|[.,]\d)")
MONTH_FIRST = re.compile(rf"(?<![\w./-])(0?[1-9]|1[0-2])/(1[3-9]|2\d|3[01])/{YEAR}(?![\w/-]|[.,]\d)")
# "01/2020-12/2020": from one month to another.
MONTHS = re.compile(rf"(?<![\w./-]){MONTH}/{YEAR}{SPACE}?[-–]{SPACE}?{MONTH}/{YEAR}(?![\w/-]|[.,]\d)")
# "Nachtrag 27.8.16": no version goes so high, unless the name of a program stands before it.
SHORT_DATE = re.compile(r"(?<![\w.,/:-])(1[3-9]|2\d|3[01])\.([1-9]|1[0-2])\.([01]\d|2\d|[5-9]\d)(?![\w%]|[.,:/-]\w)")
SOFTWARE = re.compile(
    rf"(?i)(?<!\w)(?:version|ver\.|v\.?|release|update|build|firmware|kernel|treiber|patch|ios|ipados|macos|android|windows"
    rf"|linux|ubuntu|firefox|chrome|safari|opera|java|python|php|abschnitt|kapitel|punkt|ziffer|nr\.|nummer){SPACE}?$"
)
# "am 01. und 02.Juni": the first of two days before one month.
ZERO_DAY = re.compile(
    rf"(?<![\w.,:/-])0([1-9])\.(?={SPACE}(?:und|oder|bis){SPACE}(?:0?[1-9]|[12]\d|3[01])\.{SPACE}?[A-ZÄÖÜ])"
)
# "38.25,379": minutes, seconds and their parts in a race. A number has three digits between a full stop and a comma.
RACE = re.compile(
    rf"(?<![\w.,:/-])(\d{{1,2}})([.:])([0-5]\d),(\d{{1,3}})(?:{SPACE}?(?:Minuten|min|Min\.?))?(?![\w%]|[.,:]\d)"
)
# "0.17" is no version.
ZERO_POINT = re.compile(r"(?<![\w.,:/-])0\.(\d+)(?![\w./-]|,\d)")
# "2.1-Update", but "2.5-Liter-Motor" measures.
POINTED = re.compile(rf"(?<![\w.,:/-])([1-9]\d?)\.(\d)(?=-(?P<word>[A-ZÄÖÜ]{LETTER}+))")
# "(1)", "Schlafzimmer: 1" and "(1-9)": nothing follows that the number counts.
ONE = re.compile(
    r"(?m)(?<![\w.,:/'+€$£-])(?<![\d€$£] )(?<!\b[au]m )1"
    r"(?=[ \t]*(?:$|[)\]|]|:(?!\d))|(?<=[(\[]1)[ ]?[-–][ ]?\d{1,3}[)\]])"
)
# "• 10.8. Talib": a bullet stands before a list of days. A section after one ("• 3.2. Grundlagen") has a small number.
BULLET_DATE = re.compile(rf"(?m)^([ \t]*•{SPACE}*)(1\d|2\d|3[01])\.{MONTH}\.(?={SPACE}+[A-ZÄÖÜ])")
# Postal codes are said digit by digit: "60308 Frankfurt", "Goethestr. 7, 80336 München", "CH-6313 Menzingen".
COUNT_WORDS = (
    r"(?i:über|rund|ca\.|circa|zirka|etwa|knapp|fast|als|bis zu|insgesamt|nur|mindestens|maximal|gut|zwischen|und|oder"
    r"|bis|je|sind|waren|hat|haben|hatte|hatten|mehr|weniger|alle|exakt|genau|stolze|bereits|schon|noch|erst|von|mit|auf"
    r"|zu|aktuell|derzeit|jetzt|heute|gesamt|weitere|neue|Nr\.|Nummer|No\.|ID|HRB|HRA|ISO|DIN|EN|IEC|Art\.|Artikel"
    r"|Code|Kundennummer|Abs\.|§§?)"
)
PLACE = rf"{SPACE}(?P<place>[A-ZÄÖÜ][^\W\d_]*(?:-[^\W\d_]+)*)(?![\w-])"
POSTAL = re.compile(
    rf"(?<![\w.,/:+#§=-])(?:(?P<land>D|DE|A|AT|CH)-|(?P<swiss>CH){SPACE})?(?P<code>\d{{5}}|(?<=-|{SPACE})\d{{4}})"
    rf"(?![\d']|[.,]\d){PLACE}(?!{SPACE}(?:und|oder|bis){SPACE}\d)"
)
HOUSE = re.compile(rf"(?<![\d.,])\d{{1,3}}{SPACE}?[a-zA-Z]?,{SPACE}$")
VIENNA = re.compile(r"Wiens?|Vienna")
# "1870/71" and "1914/18": a year and the next ones.
YEARS = re.compile(r"(?<![\w.,/:-])(1[1-9]\d\d)/(\d\d)(?![\d/]|[.,]\d)")
YEARS_CODE = re.compile(r"(?i)(?<!\w)(?:Nr|Nummer|Az|Aktenzeichen|Drucksache|Drs|BGBl|Bl|Ziff|Abs|Art|S)\.?:?\s?$")
# The number of a court case: "Az. 81 C 1403/10", "5 Sa 1607/11".
CASE = re.compile(rf"(?:(?<!\w)(?i:Az|Aktenzeichen)\b.{{0,20}}|\d{{1,3}}{SPACE}[A-Z][A-Za-z]{{0,3}}\.?{SPACE})$")


class Rules(rules.Rules):
    def __init__(self, language: rules.Language) -> None:
        super().__init__(language)
        self.name = re.compile(rf"(?:^|[^\w-])(?P<word>{LETTER}[\w-]*){SPACE}$")
        self.ruler = re.compile(rf"(?:{RULERS})s?")
        self.numbered = re.compile(rf"(?i:[\w-]*(?:{NUMBERED}))")
        self.not_name = re.compile(rf"(?i:{NOT_NAMES})")
        self.linked = re.compile(rf"(?<![\w-])(?P<digits>[XVI]+)(?:,|{SPACE}(?:und|oder|bis|sowie|[-–]))?{SPACE}$")
        self.law = re.compile(rf"(?<!\w)(?:Paragraf|Paragrafen|Artikel|Absatz|Nummer|Ziffer|Satz){SPACE}$")
        self.letter = re.compile(rf"{SPACE}?[a-z]")
        months = language.months

        def date(day: str, month: str, year: str = "") -> str:
            return f"{int(day)}. {months[int(month) - 1]}" + (f" {year}" if year else "")

        self.date = date

    def prepare(self, text: str) -> str:
        text = RACE.sub(self._race, text)
        text = RULER.sub(self._ruler, text)
        text = ZERO_POINT.sub(lambda m: m[0] if SOFTWARE.search(ahead(m.string, m.start())) else f"0,{m[1]}", text)
        text = SWISS.sub(lambda m: re.sub(r"\D", ".", m[1]), text)
        text = HYPHEN.sub("-", text)
        text = ENGLISH_ORDINAL.sub(lambda m: ENGLISH.get(m[1], m[1]), text)
        text = MINUTES_SECONDS.sub(lambda m: f"{self._counted(m[1], 'Minute')} {self._counted(m[2], 'Sekunde')}", text)
        text = MINUTES.sub(
            lambda m: self._counted(m[1], "Minute") + (f" {self._counted(m[2], 'Sekunde')}" if int(m[2]) else ""), text
        )
        text = SIGN.sub(lambda m: f"{SIGNS[m[1]]} " if AMOUNT.search(ahead(m.string, m.start())) else m[0], text)
        text = TIMES_GLUED.sub(r"\1x ", text)
        text = FRACTION_RANGE.sub(lambda m: f"{m[1]} {self.language.range_word} ", text)
        return self._dates(text)

    def _ruler(self, found: re.Match[str]) -> str:
        """The one who does something: "Kaiser Wilhelm II. dankte ab" is "Wilhelm der Zweite"."""
        number = self.language.say("%spellout-ordinal", from_roman(found["digits"]))
        if not number:
            return found[0]
        article = "die" if QUEEN.search(found["name"]) else "der"
        return f"{found['name']} {article} {number[0].upper()}{number[1:]}"

    def _race(self, found: re.Match[str]) -> str:
        language = self.language
        seconds = language.say(language.first, int(found[3]), found[4])
        return f"{self._counted(found[1], 'Minute')} {seconds} Sekunden"

    def _counted(self, digits: str, noun: str) -> str:
        """Minutes and seconds are feminine: "eine Minute", "zwei Minuten"."""
        number = int(digits)
        if number == 1:
            return f"eine {noun}"
        return f"{self.language.say(self.language.first, number) or digits} {noun}n"

    def _dates(self, text: str) -> str:
        """Dates that the shapes of all languages leave: they are written here as "5. Juni 2013"."""
        date = self.date
        text = SLASH_DATE.sub(lambda m: date(m[1], m[2], m[3]), text)
        text = DASH_YEAR.sub(lambda m: date(m[1], m[2], m[3]), text)
        text = MONTH_FIRST.sub(lambda m: date(m[2], m[1], m[3]), text)
        text = ZERO_DAY.sub(r"\1.", text)
        text = re.sub(rf"(?<![\w.,:/-])0([1-9])\.(?=(?:{'|'.join(self.language.months)})(?!\w))", r"\1. ", text)
        text = SHORT_DATE.sub(self._short_date, text)
        names = self.language.months
        to = self.language.range_word
        text = MONTHS.sub(lambda m: f"{names[int(m[1]) - 1]} {m[2]} {to} {names[int(m[3]) - 1]} {m[4]}", text)

        def short_year(m: re.Match[str]) -> str:
            day, month, year = m.group(2, 3, 4)
            if not 1 <= int(month) <= 12:
                return m[0]
            return f"{m['word']} {date(day, month, '20' + year if int(year) <= 35 else '19' + year)}"

        text = SHORT_YEAR.sub(short_year, text)
        months = self.language.months
        text = MONTH_YEAR.sub(
            lambda m: m[0] if CODE.search(ahead(m.string, m.start())) else f"{months[int(m[1]) - 1]} {m[2]}", text
        )

        def day_month(m: re.Match[str]) -> str:
            # After "und", "bis" and a dash only when a date stands before: "am 22. Mai und 23.05".
            if m["word"] in {"und", "bis", "-", "–"} and not re.search(
                rf"\d\. (?:{'|'.join(months)}){SPACE}?$", ahead(m.string, m.start())
            ):
                return m[0]
            if not 1 <= int(m[3]) <= 12:
                return m[0]
            gap = m[0][len(m["word"]) : m.start(2) - m.start()]
            return f"{m['word']}{gap}{date(m[2], m[3])}"

        for _ in range(3):
            text = DAY_MONTH.sub(day_month, text)
            # "7.07.–18.07.2025": the full stop of the month is no part of its name.
            text = re.sub(rf"((?:{'|'.join(months)}))\.(?={SPACE}?[-–]{SPACE}?\d)", r"\1", text)
        return BULLET_DATE.sub(lambda m: f"{m[1]}{date(m[2], m[3])}", text)

    def _short_date(self, found: re.Match[str]) -> str:
        if SOFTWARE.search(ahead(found.string, found.start())):
            return found[0]
        return self.date(found[1], found[2], ("20" if int(found[3]) < 50 else "19") + found[3])

    def fixed(self, text: str) -> list[Found]:
        return self._postal(text) + self._years(text) + self._pointed(text) + self._ones(text)

    def _pointed(self, text: str) -> list[Found]:
        """Say "2.1-Update" as "zwei Punkt eins-Update"."""
        language = self.language
        return [
            Found(m.start(), m.end(), None, language.say(language.first, int(m[1])) + f" {language.point} {part}")
            for m in POINTED.finditer(text)
            if m["word"].lower() not in language.unit_words and (part := language.say(language.first, int(m[2])))
        ]

    def _ones(self, text: str) -> list[Found]:
        one = self.language.say(self.language.first, 1)
        return [Found(m.start(), m.end(), None, one) for m in ONE.finditer(text)]

    def _postal(self, text: str) -> list[Found]:
        language, out = self.language, []
        for m in POSTAL.finditer(text):
            code, before = m["code"], ahead(text, m.start())
            place = m["place"]
            if place in language.short or place in language.months or place.rstrip("s") in language.months:
                continue
            if len(code) == 4:
                # Four digits are mostly a count or a year: only with the sign of a country, after a house number
                # or before Vienna, whose codes run from 1010 to 1230.
                vienna = VIENNA.fullmatch(place) and 1010 <= int(code) <= 1239
                if not (m["land"] or m["swiss"] or vienna or HOUSE.search(before)):
                    continue
                if 1900 <= int(code) < 2100 and not m["land"]:
                    continue
            elif not (m["land"] or m["swiss"]) and (
                not int(code) % 1000 or re.search(rf"(?<!\w){COUNT_WORDS}{SPACE}$", before)
            ):
                continue
            said = " ".join(language.say(language.first, int(digit)) or digit for digit in code)
            out.append(Found(m.start("code"), m.end("code"), None, said))
        return out

    def _years(self, text: str) -> list[Found]:
        """Say "1870/71" as a year and the end of the next one; "Nr. 1870/71" is a number."""
        language, out = self.language, []
        for m in YEARS.finditer(text):
            first, last = int(m[1]), int(m[2])
            before = ahead(text, m.start())
            # "Um 1520/30": from one round year to another.
            tens = not first % 10 and not last % 10 and re.search(r"(?i)(?<!\w)(?:um|ca\.|circa|gegen) $", before)
            if not 0 < last - first % 100 < (30 if tens else 10):
                continue
            if YEARS_CODE.search(before) or CODE.search(before) or CASE.search(before):
                continue
            year = language.say(language.year_table, first)
            if year and (rest := language.say(language.first, last)):
                out.append(Found(m.start(), m.end(), None, f"{year} {rest}"))
        return out

    def finish(self, text: str, place: Found) -> Found:
        """Keep the words of "2018/19Bei", which lost its space, apart from the next word."""
        glued = place.end < len(text) and text[place.end].isupper() and text[place.end - 1].isdigit()
        if glued and not place.space and not place.minutes and not place.said.endswith(" "):
            return place._replace(space=True)
        return place

    def roman(self, found: re.Match[str], noun: str, dot: int) -> list[Found] | None:
        """A count after a name or what is numbered. Rulers and an ordinal before its noun go the way of the others."""
        text, (start, end), digits = found.string, found.span(), found["digits"]
        if noun.lower() in self.language.roman_before or not self.counted(ahead(text, start), digits):
            return None
        if dot and text[end + 2 : end + 3].islower():
            return None
        return [Found(start, end, None, self.language.say(self.language.first, from_roman(digits)) or digits)]

    def counted(self, before: str, digits: str) -> bool:
        if roman(from_roman(digits)) != digits:
            return False
        if (linked := self.linked.search(before)) and linked.group(0).strip() != linked["digits"]:
            return self.counted(before[: linked.start()], linked["digits"])
        name = self.name.search(before)
        if not name or not name["word"][0].isupper() or self.not_name.fullmatch(name["word"]):
            return False
        word = name["word"]
        if self.ruler.fullmatch(word):
            return False
        return len(digits) > 1 or (not word.isupper() and self.numbered.fullmatch(word) is not None)

    def said(self, found: re.Match[str], number: int, decimals: str, unit: str, ending: str, end: int) -> str:
        """The letter of "§ 42 d" and "Absatz 1d" is no unit."""
        text = found.string
        letter = text[found.end() : end]
        if not unit or decimals or ending or not self.letter.fullmatch(letter):
            return ""
        if not self.law.search(ahead(text, found.start())):
            return ""
        return f"{self.language.say(self.language.first, number)} {letter.strip()}"
