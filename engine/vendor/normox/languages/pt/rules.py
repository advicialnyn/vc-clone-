"""Portuguese: "14.ago.2019" is a date, "calibre .38" is "calibre ponto trinta e oito" and "05h12m" names its units."""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules

if TYPE_CHECKING:
    from mimvox_normalizer.language import Language

CALIBER = re.compile(r"(?<=[Cc]alibre )\.(\d{2,3})(?!\w|[.,]\d)")
# "05h12m", "23h30min": the letters name the hours and the minutes, so they are said. "22h30" alone is a clock.
HOURS = re.compile(r"(?<![\w.,:])(\d{1,2}) ?h ?([0-5]\d) ?(min|m)(?![\w:]|[.,]\d)")
# "Nos 2ºs anos": an ordinal in the plural, each word with an "s".
PLURAL_ORDINAL = re.compile(r"(?<![\w.,])(\d{1,3})\.?([ºª])s(?!\w)")
# "abre em 90º," is an angle: "º" after a number from 30 with no word after it, and no article before it.
DEGREES = re.compile(
    r"(?<![\w.,])(?<!\b[oa] )(?<!\b[dnOA][oa] )(?<!\bao )(?<!\bseu )(?<!\bsua )"
    r"([3-9]\d|[1-3]\d\d)º(?=\s*(?:[.,;:)!?]|$))"
)
# "15ABR19": a day, a month in capitals and a year, written together.
COMPACT = re.compile(
    r"(?<![\w/.,-])(0?[1-9]|[12]\d|3[01])(JAN|FEV|MAR|ABR|MAI|JUN|JUL|AGO|SET|OUT|NOV|DEZ)(\d\d|(?:19|20)\d\d)(?!\w)"
)
# "15ABR19" is 2019 and "3MAR98" is 1998.
CENTURY_ENDS = 35
SHORT_MONTHS = ["JAN", "FEV", "MAR", "ABR", "MAI", "JUN", "JUL", "AGO", "SET", "OUT", "NOV", "DEZ"]
# "01/2020-12/2020": from one month to another.
MONTHS = re.compile(
    r"(?<![\w./-])(0[1-9]|1[0-2])/((?:19|20)\d\d) ?[-–] ?(0[1-9]|1[0-2])/((?:19|20)\d\d)(?![\w/-]|[.,]\d)"
)
# "empate de 1-1": a score after its word.
SCORE = re.compile(
    r"(?<!\w)((?:[Ee]mpat\w+|[Vv]enc\w+|[Vv]itória|[Dd]errot\w*|[Pp]lacar|[Pp]erd\w+|[Gg]ole\w+)(?: [^\W\d_]+){0,2} )"
    r"(\d)-(\d)(?![\w%-]|[.,:/]\d| [^\W\d_]*(?:anos|horas|dias|meses|pontos))"
)
# "2ºAno": an ordinal sign glued to the next word.
SIGN_GLUED = re.compile(r"(?<=\d[ºª])(?=[^\W\d_a-z])")
# "11:42Citação": a time glued to the next word.
GLUED = re.compile(r"(?<![\d:.,])(\d{1,2}:[0-5]\d)(?=[^\W\d_a-z][^\W\d_]{2})")


class Rules(rules.Rules):
    def __init__(self, language: Language) -> None:
        super().__init__(language)
        self.months = {short: month for month in language.months for short in (month.lower(), month[:3].lower())}
        months = rules.either([*self.months])
        self.dotted_date = re.compile(rf"(?<![\w.,])(\d{{1,2}})\.((?i:{months}))\.((?:19|20)\d\d)(?![\w.]|,\d)")

        # "Gn 16.14": the chapter and the verse, with a full stop as in Brazil.
        self.verse = re.compile(
            rf"(?<![\w.])((?:{rules.either(language.books)}) )(\d{{1,3}})\.(\d{{1,3}})(?=[-–,;:)\]\s]|\.?$|\.\s)"
        )

    def prepare(self, text: str) -> str:
        text = self.verse.sub(r"\1\2:\3", text)
        text = MONTHS.sub(self._months, text)
        say = self.language.unbent
        text = SCORE.sub(lambda m: f"{m[1]}{say(int(m[2]))} a {say(int(m[3]))}", text)
        text = self.dotted_date.sub(lambda m: f"{m[1]} de {self.months[m[2].lower()]} de {m[3]}", text)
        language = self.language
        text = GLUED.sub(r"\1 ", text)
        text = SIGN_GLUED.sub(" ", text)
        text = COMPACT.sub(self._compact, text)
        text = HOURS.sub(self._hours, text)
        text = PLURAL_ORDINAL.sub(self._plural_ordinal, text)
        text = DEGREES.sub(r"\1°", text)
        return CALIBER.sub(lambda m: f"ponto {language.say(language.counting, int(m[1])) or m[1]}", text)

    def _months(self, found: re.Match[str]) -> str:
        names = self.language.months
        return f"{names[int(found[1]) - 1]} de {found[2]} a {names[int(found[3]) - 1]} de {found[4]}"

    def _compact(self, found: re.Match[str]) -> str:
        century = "20" if int(found[3]) <= CENTURY_ENDS else "19"
        year = found[3] if len(found[3]) == 4 else century + found[3]
        return f"{int(found[1])} de {self.language.months[SHORT_MONTHS.index(found[2])]} de {year}"

    def _plural_ordinal(self, found: re.Match[str]) -> str:
        """Say "2ºs" as "segundos" and "21ªs" as "vigésimas primeiras"."""
        said = self.language.ordinal(int(found[1]), "feminine" if found[2] == "ª" else "masculine", "")
        return " ".join(f"{word}s" for word in said.split()) if said else found[0]

    def _hours(self, found: re.Match[str]) -> str:
        """Say "05h12m" as "cinco horas e doze minutos"."""
        hour, minute = int(found[1]), int(found[2])
        if hour > 24:
            return found[0]
        said = self.language.choices((hour, "", "duration-hour", ""))[0]
        if minute:
            said += " e " + self.language.choices((minute, "", "duration-minute", ""))[0]
        return said
