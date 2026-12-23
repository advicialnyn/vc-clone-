"""Czech rules.

"StarCraft II" may be "StarCraft dva", the letter of "§ 81a" is said by its name, and a few shapes of dates, times,
ratios and inches are written so that the common code reads them.
"""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules
from mimvox_normalizer.rules import LETTER, SPACE, Found, ahead, either
from mimvox_normalizer.written import from_roman, roman

if TYPE_CHECKING:
    from mimvox_normalizer.language import Key, Language

LETTER_NAMES = {
    "a": "á",
    "b": "bé",
    "c": "cé",
    "d": "dé",
    "e": "é",
    "f": "ef",
    "g": "gé",
    "h": "há",
    "i": "í",
    "j": "jé",
    "k": "ká",
    "l": "el",
    "m": "em",
    "n": "en",
    "o": "ó",
    "p": "pé",
    "q": "kvé",
    "r": "er",
    "s": "es",
    "t": "té",
    "u": "ú",
    "v": "vé",
    "w": "dvojité vé",
    "x": "iks",
    "y": "ypsilon",
    "z": "zet",
}
ONE_LETTER_WORDS = "aikosuvz"
SECTION_LETTER = re.compile(
    rf"(§{SPACE}?\d+)(?:(?P<glued>[a-z])|{SPACE}(?P<apart>[^\W\d_{ONE_LETTER_WORDS}A-Z]))(?![\w.])"
)
# "§ 75 až 78c", "§§ 5a, 6b": the letters of the numbers after the first one.
SECTION_CHAIN = re.compile(
    rf"§§?{SPACE}?\d+[a-z]?(?:(?:{SPACE}?[,–-]{SPACE}?|{SPACE}(?:až|a|nebo){SPACE})\d+[a-z]?)+(?![\w.])"
)
NAME = re.compile(rf"({LETTER}+)\.?{SPACE}$")
DAYS = r"(?:(?i:pondělí|úterý|středa|středu|čtvrtek|pátek|sobota|sobotu|neděle|neděli)|Po|Út|St|Čt|Pá|So|Ne)"
# "Středa 06. 09.": after the name of a day, the numbers are a day and a month.
DAY_AND_MONTH = re.compile(
    rf"(?<!\w)({DAYS}\.?,?{SPACE}+)(0?[1-9]|[12]\d|3[01])\.{SPACE}?(0?[1-9]|1[0-2])\.(?!{SPACE}?\d)"
)
# "6.-17. července" is "šestého až sedmnáctého července".
DAY_RANGE = re.compile(
    r"(?<![\w.,])([1-9]|[12]\d|3[01])\.[  ]?[-–][  ]?(?=(?:[1-9]|[12]\d|3[01])\.[  ]?(?:ledna|února|března|dubna"
    r"|května|června|července|srpna|září|října|listopadu|prosince)(?!\w))"
)
# "1. - 3. místo" and "14. - 16. století": two ordinals before a word in small letters.
ORDINAL_RANGE = re.compile(
    rf"(?<![\w.,/-])(\d{{1,2}})\.{SPACE}?[-–]{SPACE}?(?=\d{{1,2}}\.{SPACE}?[a-záčďéěíňóřšťúůýž]{{3}})"
)
# "29.11 2018" and "dnes 29.11": a day and a month without the last full stop.
DAY_MONTH_YEAR = re.compile(
    rf"(?<![\w.,:/-])(0?[1-9]|[12]\d|3[01])\.(0?[1-9]|1[0-2]){SPACE}((?:19|20)\d\d)(?![\w:]|[.,]\d)"
)
NAMED_DAY = re.compile(
    rf"(?<!\w)((?i:dnes|zítra|včera|dne|dnem|dni){SPACE})(0?[1-9]|[12]\d|3[01])\.(0[1-9]|1[0-2])"
    rf"(?![\w:%]|[.,]\d|\.(?=\w)|{SPACE}?(?:hod|h(?!\w)|Kč|km|kg|m(?!\w)))"
)
# "18.4.NIGHT RUN" and "Press. 20. 3. Sdílet": from the 13th on, no chapter.
DAY_BEFORE_NAME = re.compile(
    rf"(?:(?<![\w.,:/-])|(?<=[.!?]{SPACE}))(1[3-9]|2\d|3[01])\.({SPACE}?)(0?[1-9]|1[0-2])\.({SPACE}?)(?=[^\W\d_a-z]{LETTER})"
)
# "V letech 1879-80", "sezona 2003-04": the second year has two digits.
SHORT_YEARS = re.compile(r"(?<![\w.,/-])((?:1[89]|20)\d)(\d)[-–](\d\d)(?![\w/-]|[.,]\d)")
# "Po – Pá: 8,30 – 18,00": opening hours may have a comma between the hour and the minutes.
COMMA_HOURS = re.compile(
    rf"(?<!\w)((?:{DAYS}|(?i:otevřeno|otevírací{SPACE}doba|provozní{SPACE}doba))[^\d\n]{{0,15}}?)"
    rf"(?<![\d.,])([01]?\d|2[0-4]),([0-5]\d){SPACE}?([-–—]){SPACE}?([01]?\d|2[0-4]),([0-5]\d)"
    rf"(?![\d.,]|{SPACE}?(?:Kč|€|\$|EUR|CZK|%))"
)
# "02/2008" in brackets or after a word is a month and a year; "č. 02/2008" and "12/2008 Sb." are numbers of a law.
MONTH_YEAR = re.compile(
    rf"(?<![\w./-])(?<!§{SPACE})(?<!§)(?<!č\.{SPACE})(?<!č\.)(0[1-9]|1[0-2])/((?:19|20)\d\d)(?![\w/]|[.,]\d|{SPACE}?Sb)"
)
LAW = re.compile(r"č|čís|čísl[oaeu]|číslem|zákon\w*|vyhlášk\w*|vyhlášce|nařízení\w*|směrnic\w*|usnesení\w*|sp|zn")
MONTHS = [
    "leden",
    "únor",
    "březen",
    "duben",
    "květen",
    "červen",
    "červenec",
    "srpen",
    "září",
    "říjen",
    "listopad",
    "prosinec",
]
MONTHS_IN = [
    "lednu",
    "únoru",
    "březnu",
    "dubnu",
    "květnu",
    "červnu",
    "červenci",
    "srpnu",
    "září",
    "říjnu",
    "listopadu",
    "prosinci",
]
# "Šance ... je 1:12" and "v poměru 3:1" are ratios, not times.
RATIO = re.compile(
    rf"(?i)(?<!\w)((?:šanc|poměr|pravděpodobnost|měřítk)\w*:?(?:{SPACE}+{LETTER}+){{0,4}}?{SPACE}+)"
    rf"(\d{{1,3}}):(\d{{1,3}}(?:{SPACE}\d{{3}})*)(?![\d:])"
)
# "op. 1" and "mod.56" name a work and a model: the number is a name and keeps its plain form.
NAMED_BY = re.compile(rf"(?<![\w.])(op|mod)\.{SPACE}?(\d{{1,4}})(?![\d.,]\d|[\w/-])")
NAMES = {"op": "opus", "mod": "model"}
# 9.5" is nine and a half inches, unless the quote closes one opened before it.
INCH = re.compile(r'(?<![\w"“„])(\d{1,3}(?:[.,]\d)?)["”](?![\w"”“])')
# "09,00-16,00": no other number starts with a zero.
ZERO_HOURS = re.compile(
    rf"(?<![\w.,/-])(0\d),([0-5]\d)({SPACE}?[-–—]{SPACE}?)([01]\d|2[0-4]),([0-5]\d)(?![\w]|[.,]\d|{SPACE}?(?:Kč|€|\$|%))"
)
# The words before a number or a paragraph that ask for one case.
GENITIVE = "od|do|z|ze|bez|kolem|okolo|dle|podle|kromě|během|u"
DATIVE = "k|ke|kvůli|díky|proti|vůči"
OF_SECTION = re.compile(
    rf"(?<!\w)((?i:{GENITIVE}|{DATIVE}|v|ve|o|při|ustanovení|znění|smyslu|porušení){SPACE})§{SPACE}?(?=\d)"
)
BY_SECTION = re.compile(rf"(?<!\w)((?i:s|se|před|nad|pod|mezi){SPACE})§{SPACE}?(?=\d)")
OF_ARTICLE = re.compile(
    rf"(?<!\w)((?i:{GENITIVE}|{DATIVE}|v|ve|o|při|ustanovení|znění|smyslu|porušení){SPACE})čl\.{SPACE}?(?=\d|[IVX]+(?!\w))"
)
OF_PART = re.compile(rf"(?<!\w)((?i:{GENITIVE}){SPACE})odst\.{SPACE}?(?=\d)")
IN_PART = re.compile(rf"(?<!\w)((?i:{DATIVE}|v|ve){SPACE})odst\.{SPACE}?(?=\d)")
# "Měření do 400 A" is a current where the line speaks of electricity; "Praha 5 A" is not.
CURRENT = re.compile(
    rf"(?<![\w.,/-])(?!(?:19|20)\d\d{SPACE})(\d{{1,4}}(?:[.,]\d+)?){SPACE}?A(?=[),;.!?]|{SPACE}+[a-záčďéěíňóřšťúůýž(/]|{SPACE}*(?:$|\n))"
)
ELECTRIC = re.compile(
    r"(?i)(?<!\w)(?:elektr|proud|jisti[čt]|ampér|pojist|rozvad|rozvod|zásuv|napět"
    r"|nabíj|svář|svař|baterk|akumul)|\d ?V(?!\w)"
)
# "Do 5ti dnů" is a genitive, "5-ti chodové menu" one word.
WITH_TI = re.compile(rf"(?<![\w.,/-])(\d{{1,2}})(?:{SPACE}?-{SPACE}?)?ti(?!\w)")
GROWS = re.compile(
    rf"{WITH_TI.pattern}{SPACE}?(?=(?:let(?:[ýáé]|ým|ou)|chodov|denn|hodinov|minutov|týdenn|měsíčn|členn|místn|dveřov|pokojov|patrov"
    r"|stupňov|bodov|hvězdičkov|rychlostn|litrov|metrov|kilov|kilometrov|procentn|palcov|díln|dílov|násobn)\w*)"
)
# "Desítka" of the 10 and "šestka" of the 486: the names of numbers are nouns.
NUMBER_NOUN = re.compile(r"(?<![\w.,/-])([1-9]\d{0,2})-?t?(ka|ky|ce|ku|kou|ek)(?!\w)")
NOUN_ONES = ["", "jednič", "dvoj", "troj", "čtyř", "pět", "šest", "sedmič", "osmič", "devít"]
NOUN_TEENS = [
    "desít",
    "jedenáct",
    "dvanáct",
    "třináct",
    "čtrnáct",
    "patnáct",
    "šestnáct",
    "sedmnáct",
    "osmnáct",
    "devatenáct",
]
NOUN_TENS = ["", "", "dvacít", "třicít", "čtyřicít", "padesát", "šedesát", "sedmdesát", "osmdesát", "devadesát"]
INVERTED = ["", "jedna", "dvaa", "třia", "čtyřia", "pěta", "šesta", "sedma", "osma", "devěta"]
# "Mám 3x operovaný nos": the first word of a sentence is no name of a model.
OFTEN = re.compile(rf"((?:^|[\n.!?„“\"(:]{SPACE}?){LETTER}+{SPACE})(\d{{1,3}})[x×](?={SPACE}[a-záčďéěíňóřšťúůýž])")
# "> 99,9 %" is more than that, "Domů > 2 díly" a path on a web page.
MORE_THAN = re.compile(rf"(?<![\w<>/\"'=-])([<>]){SPACE}?(?=\d+(?:[.,]\d+)?{SPACE}?(?:%|°|[a-zA-Zµ]{{1,3}}(?!\w)))")
# Czech writes the adjective without a space, "100% bavlna", and the count with one, "100 % bavlny".
# "100% bezpečná" is "stoprocentně bezpečná", but "100% celé částky" and "100% dotázaných" count a part.
WHOLLY = re.compile(
    rf"(?<![\w.,/-])100%{SPACE}(?={LETTER}{{2,}}(?:ý|(?<!m)á|é|přírodní)(?!\w)(?P<next>{SPACE}{LETTER}+)?|přírodní(?!\w))"
)
AMOUNTS = re.compile(rf"{LETTER}+{SPACE}(?:mzd|částk|cen|hodnot|sum|výš|kapacit|dávk|ploch|dob)")
# A noun that is no genitive takes an adjective: "100% výsledek", "67% čokoláda", "50% slevu".
PER_CENT_NOUN = re.compile(
    rf"(?<![\w.,/–-])(\d{{1,3}})%{SPACE}(?=(?:{LETTER}+(?:ý|á|ou|ým){SPACE})?(?:"
    r"(?:čokolád|bavln|záruk|jistot|slev|kvalit|šanc|vln|náhrad|shod|kontrol|sazb)(?:a|u|ou)|šanc[ei]"
    r"|(?:účinnost|spolehlivost|transparentnost|úspěšnost|spokojenost|přesnost|pravděpodobnost|bezpečnost|čistot)(?:í|a|u|ou)?"
    r"|(?:výsledek|výkon|alkohol|polyester|roztok|podíl|nárok|zájem|efekt|kašmír|akryl|nylon|úspěch|nárůst|pokles"
    r"|originál|recyklát|len)(?!\w)|(?:výsledk|výkon|roztok|podíl|úspěch|originál)em)(?!\w))"
)
# "1/4 kg" is "čtvrt kilogramu", "1/2 hodiny" "půl hodiny", and "o 1/3" "o jednu třetinu".
SIGNS = {"½": "1/2", "⅓": "1/3", "⅔": "2/3", "¼": "1/4", "¾": "3/4"}
PARTS = {"1/2": "půl", "1/4": "čtvrt", "1/3": "třetina", "2/3": "dvě třetiny", "3/4": "tři čtvrtiny"}
WHOLES = "hodiny|roku|dne|měsíce|minuty|století|kila|litru|metru|kilogramu|kilometru|lžičky|lžíce|hrnku|šálku"
PART_OF_WHOLE = re.compile(rf"(?<![\w./,-])(1/[24]|[½¼]){SPACE}?(?=(?:{WHOLES})(?!\w))")
CASES = {
    "genitive": {
        "1/2": "jedné poloviny",
        "1/3": "jedné třetiny",
        "2/3": "dvou třetin",
        "1/4": "jedné čtvrtiny",
        "3/4": "tří čtvrtin",
    },
    "accusative": {
        "1/2": "jednu polovinu",
        "1/3": "jednu třetinu",
        "2/3": "dvě třetiny",
        "1/4": "jednu čtvrtinu",
        "3/4": "tři čtvrtiny",
    },
    "locative": {
        "1/2": "jedné polovině",
        "1/3": "jedné třetině",
        "2/3": "dvou třetinách",
        "1/4": "jedné čtvrtině",
        "3/4": "třech čtvrtinách",
    },
}
CASE_OF_PART = {
    **dict.fromkeys(("od", "do", "z", "ze", "bez", "kolem", "okolo"), "genitive"),
    **dict.fromkeys(("o", "na", "za", "přes"), "accusative"),
    **dict.fromkeys(("v", "ve"), "locative"),
}
PART_IN_CASE = re.compile(
    rf"(?<!\w)((?i:{'|'.join(CASE_OF_PART)})){SPACE}(1/[234]|2/3|3/4|[½⅓⅔¼¾])(?![\w/.,-]*\d|\w|/)"
)
# Times on the clock: "od devíti dvaceti", "do šestnácti hodin", "po osmnácté hodině", "mezi osmou a devatenáctou".
TIME = r"(\d{1,2}):([0-5]\d)(?![\d:]|[.,]\d)"
HOURS_WORD = rf"(?:{SPACE}?(?:hodin(?:ou|y|ě|ami)?|hod|h)(?!\w)(?P<stop>\.?))?"
FROM_TIME = re.compile(
    rf"(?<!\w)(?i:od|do|kolem|okolo){SPACE}(?P<at>{TIME}(?:{SPACE}?[-–—]{SPACE}?{TIME})?{HOURS_WORD})"
)
AT_TIME = re.compile(
    rf"(?<![\w-])(?P<word>po|před|Před){SPACE}(?P<at>(\d{{1,2}}):00(?![\d:]|[.,]\d){HOURS_WORD})(?!{SPACE}?[-–—]{SPACE}?\d)"
)
BETWEEN = re.compile(
    rf"(?<!\w)(?i:mezi){SPACE}(?P<at>(\d{{1,2}})(:00|{SPACE}?h(?:od)?\.?)(?:{SPACE}?[-–—]{SPACE}?|{SPACE}(?:a|až){SPACE})(\d{{1,2}})"
    rf"(?:(:00)(?![\d:]|[.,]\d){HOURS_WORD}|{SPACE}?h(?:od(?:inou)?)?(?!\w)))"
)
LAST_HOUR = 24
# "Od 6,90 Kč" is "od šesti korun devadesáti haléřů".
FROM_PRICE = re.compile(
    rf"(?<!\w)(?i:{GENITIVE}){SPACE}(?P<at>(\d{{1,3}}),(\d\d){SPACE}?(?:Kč|CZK))(?!\w|{SPACE}?[-–—/])"
)
# After "od" and "k" a number from five on has one form, unless an ordinal is meant: "od 6 minuty", "do 20 v měsíci".
ONE_CASE = re.compile(rf"(?<!\w)(?i:(?P<genitive>{GENITIVE})|(?P<dative>{DATIVE})){SPACE}$")
ORDINAL_AFTER = re.compile(
    rf"{SPACE}?(?:[-–—/]|(?:minuty|hodiny|roku|měsíce|třídy|ročníku|místa|kola|dne|týdne|století|strany|kapitoly|patra"
    r"|stupně|lekce|série|dílu|v měsíci|t\. ?m)(?!\w))"
)


class Rules(rules.Rules):
    def __init__(self, language: Language) -> None:
        super().__init__(language)
        shorts = either([s for s in language.short if s[:1].isalpha() and s not in language.short_if and s != "m"])
        self.part_of_unit = re.compile(
            rf"(?<![\w./,-])(?:(\d+){SPACE}?)?((?<!\d)[123]/[234]|[½⅓⅔¼¾]){SPACE}?(?P<unit>{shorts})(?![\w²³/])(?:\.(?={SPACE}[a-zá-ž]))?"
        )
        self.next_month = re.compile(rf"{SPACE}(?:{either(language.months)})(?!\w)")

    def prepare(self, text: str) -> str:
        text = self._numbers(self._dates(text))
        text = SECTION_CHAIN.sub(self._section_chain, text)
        text = SECTION_LETTER.sub(self._section_letter, text)
        text = OF_SECTION.sub(r"\1paragrafu ", text)
        text = BY_SECTION.sub(r"\1paragrafem ", text)
        text = OF_ARTICLE.sub(r"\1článku ", text)
        text = OF_PART.sub(r"\1odstavce ", text)
        text = IN_PART.sub(r"\1odstavci ", text)
        text = DAY_AND_MONTH.sub(self._day_and_month, text)
        text = DAY_RANGE.sub(r"\1. až ", text)
        text = COMMA_HOURS.sub(r"\1\2:\3 \4 \5:\6", text)
        text = MONTH_YEAR.sub(self._month_year, text)
        text = RATIO.sub(self._ratio, text)
        text = NAMED_BY.sub(lambda found: f"{NAMES[found[1]]} {self.language.unbent(int(found[2]))}", text)
        return INCH.sub(self._inch, text)

    def _dates(self, text: str) -> str:
        """Days and years that the shapes of the other languages do not have."""
        months = self.language.months
        text = ORDINAL_RANGE.sub(r"\1. až ", text)
        text = DAY_MONTH_YEAR.sub(lambda m: f"{int(m[1])}. {months[int(m[2]) - 1]} {m[3]}", text)
        text = NAMED_DAY.sub(lambda m: f"{m[1]}{int(m[2])}. {months[int(m[3]) - 1]}", text)
        text = DAY_BEFORE_NAME.sub(self._day_before_name, text)
        text = SHORT_YEARS.sub(self._short_years, text)
        return ZERO_HOURS.sub(r"\1:\2\3\4:\5", text)

    def _day_before_name(self, found: re.Match[str]) -> str:
        before = ahead(found.string, found.start())
        # "Verze 18.4. Nová" and "Kap. 20. 3. Úvod" are no days: only a line or a sentence starts so.
        if (found[4] and not (found[2] and re.search(r"\w{4,}[.!?]\s$", before))) or re.search(r"\w\s?$", before):
            return found[0]
        return f"{found[1]}. {self.language.months[int(found[3]) - 1]}{'.' if found[4] else ''} "

    def _short_years(self, found: re.Match[str]) -> str:
        first, second = int(found[1][-1] + found[2]), int(found[3])
        # "2003-11" may be a month.
        if second != first + 1 and not (second > first and second > len(MONTHS)):
            return found[0]
        return f"{found[1]}{found[2]} až {self.language.unbent(second)}"

    def _numbers(self, text: str) -> str:
        """Numbers whose words the letters and signs beside them tell."""
        text = WITH_TI.sub(self._with_ti, GROWS.sub(r"\1-", text))
        text = NUMBER_NOUN.sub(self._number_noun, text)
        text = OFTEN.sub(self._often, text)
        text = MORE_THAN.sub(lambda m: self._start(m, "více než " if m[1] == ">" else "méně než "), text)
        text = WHOLLY.sub(self._wholly, text)
        text = PER_CENT_NOUN.sub(r"\1-procentní ", text)
        text = PART_OF_WHOLE.sub(lambda m: self._start(m, f"{PARTS[SIGNS.get(m[1], m[1])]} "), text)
        text = self.part_of_unit.sub(self._part_of_unit, text)
        text = PART_IN_CASE.sub(
            lambda m: f"{m[1]} {CASES[CASE_OF_PART[m[1].lower()]][SIGNS.get(m[2], m[2])]}",
            text,
        )
        return CURRENT.sub(self._current, text) if ELECTRIC.search(text) else text

    def _start(self, found: re.Match[str], said: str) -> str:
        """The words with a capital where a line starts."""
        return said if found.string[: found.start()].strip() else self.language.capital(said)

    def _with_ti(self, found: re.Match[str]) -> str:
        number = int(found[1])
        return self._start(found, self._of(number)) if number > 4 else found[0]

    def _number_noun(self, found: re.Match[str]) -> str:
        number, ending = int(found[1]), found[2]
        hundreds, rest = number // 100, number % 100
        if not rest:
            stem = ("" if hundreds == 1 else self.language.joined[hundreds]) + "stov"
        elif rest < 10:
            stem = NOUN_ONES[rest]
        elif rest < 20:
            stem = NOUN_TEENS[rest - 10]
        elif rest % 10 and not hundreds:
            stem = INVERTED[rest % 10] + NOUN_TENS[rest // 10]
        elif rest % 10:
            stem = f"{self.language.unbent(rest - rest % 10)} {NOUN_ONES[rest % 10]}"
        else:
            stem = NOUN_TENS[rest // 10]
        head = f"{self.language.unbent(hundreds * 100)} " if hundreds and rest else ""
        return self._start(found, f"{head}{stem}{ending}")

    def _often(self, found: re.Match[str]) -> str:
        return f"{found[1]}{self.language.say('%spellout-cardinal-masculine', int(found[2]))}krát"

    @staticmethod
    def _wholly(found: re.Match[str]) -> str:
        return found[0] if AMOUNTS.match(found.string, found.end()) else "100-procentně "

    @staticmethod
    def _current(found: re.Match[str]) -> str:
        line = found.string[found.string.rfind("\n", 0, found.start()) + 1 :].split("\n", 1)[0]
        return f"{found[1]} Amp" if ELECTRIC.search(line) else found[0]

    def _part_of_unit(self, found: re.Match[str]) -> str:
        part = SIGNS.get(found[2], found[2])
        if part not in PARTS:
            return found[0]
        unit = self.language.unit(self.language.unit_of(found["unit"].replace("\u00a0", " "), 1), "one", "genitive")
        if not found[1]:
            word = re.search(rf"({LETTER}+){SPACE}$", ahead(found.string, found.start()))
            case = CASE_OF_PART.get(word[1].lower()) if word else None
            said = CASES[case][part] if case and part not in {"1/2", "1/4"} else PARTS[part]
            return self._start(found, f"{said} {unit}")
        return f"{found[1]} a {PARTS[part]} {unit}"

    def fixed(self, text: str) -> list[Found]:
        """Times after a word that asks for a case."""
        out: list[Found] = []
        for find, say in ((FROM_TIME, self._from_time), (AT_TIME, self._at_time), (BETWEEN, self._between)):
            out += [
                Found(*m.span("at"), None, said, stop=bool(m["stop"])) for m in find.finditer(text) if (said := say(m))
            ]
        for m in FROM_PRICE.finditer(text):
            crowns, cents = int(m[2]), int(m[3])
            whole = self._in_case((crowns, "", "x-crown", ""))
            if crowns and cents and len(whole) == 1:
                said = "jednoho haléře" if cents == 1 else f"{self._of(cents)} haléřů"
                out.append(Found(*m.span("at"), None, f"{whole.pop()} {said}"))
        return out

    def _in_case(self, key: Key, case: str = "genitive") -> set[str]:
        """What a count may be in the genitive, or in another case."""
        about = self.language.tables
        options = self.language.options(*key).items()
        return {said for said, tables in options if any(not about[t][0] and about[t][2] == case for t in tables)}

    def _of(self, number: int) -> str:
        """The genitive as people say it on the clock: "dvaceti dvou", but "jednadvaceti"."""
        if number > 20 and number % 10 == 1:
            return f"jedna{self._of(number - 1)}"
        return self.language.say("%spellout-cardinal-feminine-genitive", number) or str(number)

    def _from_time(self, found: re.Match[str]) -> str:
        hours, minutes = [int(n) for n in found.group(2, 4) if n], [int(n) for n in found.group(3, 5) if n]
        if not all(0 < hour <= LAST_HOUR for hour in hours):
            return ""
        said = []
        for i, (hour, minute) in enumerate(zip(hours, minutes, strict=True)):
            words = self._of(hour)
            if minute:
                words += f"{' nula' * (minute < 10)} {self._of(minute)}"
            last = i == len(hours) - 1
            named = found.end("at") > found.end(2 * len(hours) + 1)
            if (not minute and (last or minutes[-1])) or (last and named):
                words += " hodiny" if hour == 1 and not minute else " hodin"
            said.append(words)
        return " do ".join(said)

    def _at_time(self, found: re.Match[str]) -> str:
        hour, after = int(found[3]), found["word"] == "po"
        if not 0 < hour <= LAST_HOUR:
            return ""
        said = self.language.ordinal(hour, "feminine", "locative" if after else "instrumental")
        return f"{said} {'hodině' if after else 'hodinou'}"

    def _between(self, found: re.Match[str]) -> str:
        first, second = int(found[2]), int(found[4])
        # "Mezi 2 h a 4 h" may be how long something takes.
        if not (0 < first <= LAST_HOUR and 0 < second <= LAST_HOUR) or not (found[5] or second > LAST_HOUR / 2):
            return ""
        one, two = (self.language.ordinal(hour, "feminine", "instrumental") for hour in (first, second))
        return f"{one} a {two} hodinou"

    def finish(self, text: str, place: Found) -> Found:
        """A number after a word that asks for a case, where it has one form in that case.

        The place keeps its key, so that the training still learns the case from it.
        """
        key = place.key
        if not key or place.minutes or key[0] == "w" or key[1] or key[3] or not 4 < key[0] < 1000:
            return place
        word = ONE_CASE.search(ahead(text, place.start))
        if not word or ORDINAL_AFTER.match(text, place.end) or self.next_month.match(text, place.end):
            return place
        if 20 < key[0] < 100 and key[0] % 10 == 1 and not key[2]:
            # "Jednadvaceti" goes with a noun of any gender.
            return place._replace(said=self._of(key[0]))
        said = self._in_case(key, word.lastgroup)
        return place._replace(said=said.pop()) if len(said) == 1 else place

    @staticmethod
    def _section_chain(found: re.Match[str]) -> str:
        return re.sub(r"(?<=\d)[a-z](?!\w)", lambda letter: f" {LETTER_NAMES[letter[0]]}", found[0])

    @staticmethod
    def _section_letter(found: re.Match[str]) -> str:
        letter = found["glued"] or found["apart"]
        return f"{found[1]} {LETTER_NAMES.get(letter, letter)}"

    def _day_and_month(self, found: re.Match[str]) -> str:
        after = found.string[found.end() :]
        stop = "." if not after.strip() or re.match(r"\s+[^\W\d_a-z]", after) else ""
        return f"{found[1]}{int(found[2])}. {self.language.months[int(found[3]) - 1]}{stop}"

    def _month_year(self, found: re.Match[str]) -> str:
        word = re.search(rf"({LETTER}+)\.?{SPACE}$", ahead(found.string, found.start()))
        word = word[1].lower() if word else ""
        if LAW.fullmatch(word):
            # "Vyšlo číslo 11/2010", "vyhláška 05/2012": the number of an issue or of a law.
            return found[0]
        month = int(found[1]) - 1
        cases = self.language.case_after.get(word, [])
        if word in {"v", "ve"} or {"dative", "locative"} & {*cases}:
            # "V únoru", "k únoru": the two cases have the same form here.
            name = MONTHS_IN[month]
        elif "genitive" in cases:
            name = self.language.months[month]
        else:
            name = MONTHS[month]
        return f"{name} {found[2]}"

    def _ratio(self, found: re.Match[str]) -> str:
        before = found[1].split()
        if before[-1].lower() in self.language.clock_before:
            return found[0]
        one = self.language.say("%spellout-cardinal-feminine", int(found[2]))
        other = self.language.say("%spellout-cardinal-feminine-dative", int(re.sub(r"\D", "", found[3])))
        return f"{found[1]}{one} ku {other}" if one and other else found[0]

    @staticmethod
    def _inch(found: re.Match[str]) -> str:
        line = ahead(found.string, found.start()).rsplit("\n", 1)[-1]
        # An opened quote: 'klub "28"', „Kdo 2”.
        if len(re.findall(r'(?<!\d)"', line)) % 2 or re.search(r"[„“][^”“\"]*$", line):
            return found[0]
        return f"{found[1]} palce"

    def roman(self, found: re.Match[str], noun: str, dot: int) -> list[Found] | None:
        digits = found["digits"]
        if roman(from_roman(digits)) != digits:
            return []
        name = NAME.search(ahead(found.string, found.start()))
        if len(digits) < 2 or not name or name[1].islower() or noun.lower() in self.language.roman_before:
            return None
        key = (from_roman(digits), "", "", "." if dot else "")
        return [Found(found.start(), found.end() + dot, key)]
