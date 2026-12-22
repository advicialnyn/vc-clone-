"""Spanish: "22.Nov.2012" and "20/May/2013" are dates, "2h07m" is a time in hours and minutes."""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules

if TYPE_CHECKING:
    from mimvox_normalizer.language import Language

SEPTEMBER = 9
# "2h07m", "22h00": the letters name the hours and the minutes, so they are said. "22h30" alone is a clock.
HOURS = re.compile(r"(?<![\w.,:])(\d{1,2}) ?h ?([0-5]\d)(?: ?(min|m)(?!\w))?(?![\w:]|[.,]\d)")
# "la 5° y 6° fecha", "el 5° lugar": after an article and before a word, "°" stands for "º" or "ª".
ORDINAL = re.compile(
    r"(?<!\w)(?P<article>[Ll]a|[Ee]l|[Dd]el|[Aa]l) (?P<first>\d{1,2})°"
    r"(?: (?P<join>y|e|o|a) (?P<second>\d{1,2})°)?(?= [^\W\d_]{3})(?! (?:grados|centígrados)\b)"
)
# "Fecha de inicio: 01/2021" is a month and a year; "Ley 3/2002" and "Decreto 01/2021" are numbers of a law.
MONTH_YEAR = re.compile(r"(?<![\w/.,-])(0[1-9]|1[0-2])/((?:19|20)\d\d)(?![\w/]|[.,]\d)")
LAW = re.compile(
    r"(?i)(?:ley|decreto|resoluci[oó]n|orden|expediente|circular|acuerdo|n[º°o]\.?|n\.º|número|nro\.?)\W{0,3}$"
)
# "rodeando 180º en la vertiente": an angle, but "el 90º lugar" and "180º aniversario" are ordinals.
ANGLE = re.compile(
    r"(?<![\w.,])(?<!\b[Ee]l )(?<!\b[Ll]a )(?<!\b[Dd]el )(?<!\b[Aa]l )(?<!\bsu )(45|90|120|180|270|360)º"
    r"(?=\s*(?:[.,;:)!?]|$)|\s+(?:en|de|y|con|a|hacia|por|sobre|para|alrededor|desde|hasta|respecto|durante|la|el)(?!\w))"
)
# "$6,590" in a text about Colombia is in pesos, unless the text speaks of dollars too.
PESOS = re.compile(
    r"(?i)(?<!\w)(?:colombia|colombian[oa]s?|chile|chilen[oa]s?|bogotá|medellín|argentina|argentin[oa]s?|buenos aires"
    r"|méxico|mexican[oa]s?|uruguay|uruguay[oa]s?)(?!\w)"
)
DOLLARS = re.compile(r"(?i)d[oó]lar|(?<!\w)(?:USD?|U\$S|EE\. ?UU|estados unidos|export\w+|import\w+)(?!\w)")
PRICE = re.compile(
    r"(?<![\w$])\$ ?([1-9]\d{0,2}(?:([.,])\d{3})(?:\2\d{3})*)"
    r"(?![\w$/]|[.,]\d| ?(?:pesos|mil|mill\w*|[A-Z]{3}|M|bill\w+)(?!\w))"
)
# "empate 1-1": a score after its word.
SCORE = re.compile(
    r"(?<!\w)((?:[Ee]mpat\w+|[Vv]enci\w+|[Vv]ictoria|[Dd]errot\w*|[Mm]arcador|[Pp]erdi\w+|[Gg]ole\w+)"
    r"(?: [^\W\d_]+){0,2} )"
    r"(\d)-(\d)(?![\w%-]|[.,:/]\d| [^\W\d_]*(?:años|horas|días|meses|puntos))"
)
# "2ºNI": an ordinal sign glued to the next word.
SIGN_GLUED = re.compile(r"(?<=\d[ºª])(?=[^\W\d_a-z])")
# "11:42Citación": a time glued to the next word.
GLUED = re.compile(r"(?<![\d:.,])(\d{1,2}:[0-5]\d)(?=[^\W\d_a-z][^\W\d_]{2})")


class Rules(rules.Rules):
    def __init__(self, language: Language) -> None:
        super().__init__(language)
        self.months = {short: month for month in language.months for short in (month.lower(), month[:3].lower())}
        self.months |= dict.fromkeys(["sept", "set"], language.months[SEPTEMBER - 1])
        months = rules.either([*self.months])
        self.dotted_date = re.compile(rf"(?<![\w.,])(\d{{1,2}})([./])((?i:{months}))\2((?:19|20)\d\d)(?!\w|[.,]\d)")

    def _month_year(self, found: re.Match[str]) -> str:
        if LAW.search(found.string[max(0, found.start() - 30) : found.start()]):
            return found[0]
        return f"{self.language.months[int(found[1]) - 1]} de {found[2]}"

    def prepare(self, text: str) -> str:
        text = self.dotted_date.sub(lambda m: f"{m[1]} de {self.months[m[3].lower()]} de {m[4]}", text)
        text = GLUED.sub(r"\1 ", text)
        text = ORDINAL.sub(ordinal, text)
        say = self.language.unbent
        text = SCORE.sub(lambda m: f"{m[1]}{say(int(m[2]))} a {say(int(m[3]))}", text)
        text = ANGLE.sub(r"\1°", text)
        if "$" in text and PESOS.search(text) and not DOLLARS.search(text):
            text = PRICE.sub(lambda m: f"{m[1].replace(',', '.')} pesos", text)
        text = SIGN_GLUED.sub(" ", text)
        text = MONTH_YEAR.sub(self._month_year, text)
        return HOURS.sub(lambda m: hours_and_minutes(self.language, m, " "), text)


def hours_and_minutes(language: Language, found: re.Match[str], join: str) -> str:
    """Say "2h07m" as "dos horas siete minutos" and "22h00" as "veintidós horas"."""
    hour, minute = int(found[1]), int(found[2])
    if hour > 24 or (minute and not found[3]):
        return found[0]
    said = language.choices((hour, "", "duration-hour", ""))[0]
    if minute:
        said += join + language.choices((minute, "", "duration-minute", ""))[0]
    return said


def ordinal(found: re.Match[str]) -> str:
    sign = "ª" if found["article"].lower() == "la" else "º"
    second = f" {found['join']} {found['second']}{sign}" if found["second"] else ""
    return f"{found['article']} {found['first']}{sign}{second}"
