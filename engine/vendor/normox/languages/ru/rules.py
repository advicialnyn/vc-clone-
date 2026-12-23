"""Russian: "Battlefront II" may be "два" as well as "второй", and "10W-40" is the grade of an oil.

Words that a number grows into ("280-мм" is "двухсотвосьмидесятимиллиметровых"), fractions ("1/300" is "одной
трёхсотой") and kopecks have their forms offered to the model the way the forms of a word such as "ул." are.
"""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules
from mimvox_normalizer.rules import Found, ahead
from mimvox_normalizer.written import from_roman, roman

if TYPE_CHECKING:
    from mimvox_normalizer.language import Key

LATIN_WORD = re.compile(r"(?<![^\W\d_])[A-Za-z]{2,} $")
VISCOSITY = re.compile(r"(?<![\w.,/-])(\d{1,2})[Ww]-?(\d{2})(?!\w|[.,]\d|-\d)")
# The unit a number grows together with, and the stem of the adjective: "3-нм чипы" are "трёхнанометровые".
UNIT_STEMS = {
    "мм": "миллиметров",
    "см": "сантиметров",
    "нм": "нанометров",
    "мкм": "микрометров",
    "км": "километров",
    "кг": "килограммов",
    "%": "процентн",
}
ADJECTIVE = ("ый", "ого", "ому", "ым", "ом", "ая", "ой", "ую", "ое", "ые", "ых", "ыми")
# "280-мм стволов" before a word, and "100%-й" or "100%-ная" with the ending written.
UNIT_ADJECTIVE = re.compile(
    r"(?<![\w.,/-])(?P<number>\d{1,4})(?:-(?P<unit>мм|см|нм|мкм|км|кг)(?= [а-яё])"
    r"| ?%-(?P<ending>[а-яё]{1,3}))(?![\w-])"
)
# "0,11-мкм техпроцесса" is "ноль целых одиннадцать сотых микрометрового".
SMALL_ADJECTIVE = re.compile(
    r"(?<![\w.,/-])(?P<number>\d{1,3})[.,](?P<decimals>\d{1,3})-(?P<unit>мм|см|нм|мкм|км|кг)(?= [а-яё])"
)
# "00:01" is "ноль ноль ноль один": the hour "00" is said with both of its zeros.
MIDNIGHT = re.compile(r"(?<![\w.,:])00:(?P<minute>[0-5]\d)(?![\d:])")
# "3D-модели", "1С-Битрикс": the letter before a hyphen is said by its name. "1C" is mostly the Cyrillic "1С".
LETTER_HYPHEN = re.compile(r"(?<![\w.,-])(?P<number>\d{1,3})(?P<letter>[A-Za-zА-ЯЁ])(?=-[^\W\d_])")
LATIN_C = {"C": "эс"}
# "Covid-19", "Ту-154", "МС-21": the number of a name says the name and bends with nothing; "ГФ-021" keeps its zero.
NAME_NUMBER = re.compile(r"(?<![\w-])[A-ZА-ЯЁ][^\W\d_]*-(?P<number>[1-9]\d{0,3})(?![\w-]|[.,]\d)")
# "1/300 ставки" is "одной трёхсотой"; dates ("13/12"), years and numbers of laws ("№ 1/300") are not fractions.
FRACTION = re.compile(r"(?<![\w./,:-])(?P<top>[1-9])/(?P<bottom>[1-9]\d{1,3})(?![\w/]|[.,]\d)")
FRACTION_BEFORE = re.compile(r"(?:№|[Нн]омер|[Nn][º°o]\.?|[Дд]ом|д\.|кв\.|[Кк]орп\.|ст\.|п\.|ч\.) ?$")
# The endings of a noun in the plural, and the ending of an adjective before it.
PLURAL_NOUN = re.compile(
    r" [а-яё]{2,}(?:(?P<instrumental>[ая]ми)|(?P<prepositional>[ая]х)|(?P<dative>[ая]м)|(?P<genitive>[оеё]в))(?!\w)"
)
PLURAL_ENDINGS = {"instrumental": "ыми", "prepositional": "ых", "dative": "ым", "genitive": "ых"}
CASES = ("", "genitive", "dative", "accusative", "instrumental", "prepositional")
# "66,24 грн" is "шестьдесят шесть гривен двадцать четыре копейки".
MONEY = re.compile(
    r"(?<![\w.,])(?P<whole>\d{1,3}(?:[ \u00a0]\d{3})+|\d+)[,.](?P<cents>\d\d)(?![\d.,])"
    r"(?P<unit> ?(?:руб(?P<rub>\.)?|р(?P<r>\.)|₽|грн(?P<grn>\.)?))(?!\w)"
)
MONEY_UNITS = {"р": "x-ruble", "₽": "x-ruble", "г": "x-hryvnia"}
# Web pages write a date as "02 Сентябрь 2020": the month after a day is a genitive.
MONTHS = {
    "январь": "января",
    "февраль": "февраля",
    "март": "марта",
    "апрель": "апреля",
    "май": "мая",
    "июнь": "июня",
    "июль": "июля",
    "август": "августа",
    "сентябрь": "сентября",
    "октябрь": "октября",
    "ноябрь": "ноября",
    "декабрь": "декабря",
}
DAY_MONTH = re.compile(
    rf"(?<![\w.,:/-])(?P<day>0?[1-9]|[12]\d|3[01]) (?P<month>(?i:{'|'.join(MONTHS)}))(?![\w-])"
    r"(?= ?(?:[12]\d{3}|$|[,.;)]))"
)
# Carbon 14 is no temperature: "14С дат", "14C-анализ".
ISOTOPE = re.compile(r"(?<![\w.,])(?P<number>1[234])[СC](?= ?-?(?:дат|датир|анализ|метод|возраст|изотоп|радиоуглерод))")
# "(+ 1867)" and "(† 1867)" after a name: the year of the death.
DIED = re.compile(r"\((?:\+|†) ?(?P<year>1[0-9]\d\d|20\d\d)\)")
WOMAN = re.compile(r"(?:[А-ЯЁ][а-яё]+(?:ов|ев|ёв|ин|ын)а|[А-ЯЁ][а-яё]+(?:ск|цк|н)ая)\)?[ ,]*(?:\([^()]*\)[ ,]*)?$")
# "3-НДФЛ", "4-ФСС": the number of a form before capitals without a vowel; "100-ЛЕТИЕ" is a word.
FORM = re.compile(r"(?<![\w.,/-])(?P<number>\d{1,2})(?=-[БВГДЖЗКЛМНПРСТФХЦЧШЩ]{4,}(?!\w))")
# "2д класса" and "5А и 5Б классов": the noun tells the case of the number, and the letter has its name.
CLASS_LETTERS = {"а": "а", "a": "а", "б": "бэ", "в": "вэ", "b": "вэ", "г": "гэ", "д": "дэ", "е": "е", "e": "е"}
CLASS_ONE = r"(?:[1-9]|1[01])(?:-?[а-еА-ЕABEabe]| [А-Е]| ?[«\"„][а-еА-ЕABEabe][»\"“])"
CLASSES = re.compile(
    rf"(?<![\w.,/-])(?<![Кк]ласс ){CLASS_ONE}(?:(?:, ?| и |, и ){CLASS_ONE})* ?"
    r"(?=класс(?P<ending>а|у|ом|е|ы|ов|ам|ами|ах)?(?!\w))"
)
CLASS_CASES = {"а": "genitive", "ов": "genitive", "у": "dative", "ам": "dative", "ом": "instrumental"}
CLASS_CASES |= {"ами": "instrumental", "е": "prepositional", "ах": "prepositional"}
# "улица Вильямса, 6А" is a house, not six amperes.
HOUSE = re.compile(
    r"(?<!\w)(?:[Уу]л\.|[Уу]лиц[а-я]+|[Пп]роспект[а-я]*|[Пп]р-т|[Пп]ереул[а-я]+|[Пп]ер\.|[Бб]ульвар[а-я]*|[Шш]оссе|[Пп]лощад[а-я]+)"
    r" [^\d\n;:()]{2,40}?,? ?(?P<number>\d{1,3})(?P<letter>[АAВB])(?!\w)"
)
# A house on two streets: "ул. Ленина, 15/2".
CORNER = re.compile(
    r"(?<!\w)((?:[Уу]л\.|[Уу]лиц[а-я]+|[Пп]роспект[а-я]*|[Пп]р-т|[Пп]ереул[а-я]+|[Бб]ульвар[а-я]*) ?"
    r"[А-ЯЁ][а-яё.]+(?: [А-ЯЁ][а-яё]+)?,? (?:д\. ?|дом )?)(\d{1,3})/(\d{1,3})(?![\w/]|[.,]\d)"
)
# "1,5 тысячи" is "полторы тысячи" and "в 1,5 метрах" "полутора"; "около 1,5 года" would need another noun.
HALF_MORE = re.compile(
    r"(?<![\w.,/:-])1,5(?=(?: ?[-–—] ?[2-4])? (?:"
    r"(?P<feminine>тысячи|минуты|секунды|недели|тонны|гривны)"
    r"|(?P<masculine>миллиона|миллиарда|года|месяца|дня|часа|раза|метра|километра|килограмма|литра|процента|рубля)"
    r"|(?P<oblique>(?:тысяч|минут|секунд|недел|тонн)(?:ам|ами|ах|ь|ям|ями|ях)?"
    r"|(?:миллион|миллиард|месяц|час|метр|километр|килограмм|литр|процент)(?:ов|ев|ам|ами|ах)|лет|годах|годам|годами|днях|дней))(?!\w))"
)
# "от 0 до 100" is "от нуля": nothing but the preposition governs a bare zero.
FROM_ZERO = re.compile(
    r"(?<!\w)(?i:от|до|с|со|из|после|около|ниже|выше|более|менее|больше|меньше) (?P<zero>0)"
    r"(?= [а-яё]{4,}| до |\s*$|[.,;:!?)](?:\s|$))"
)
# Words with nothing but a genitive after them: a decimal there has one case, "больше нуля целых пяти десятых".
GENITIVE = {
    *("до", "от", "из", "для", "без", "около", "более", "менее", "свыше", "больше", "меньше", "порядка"),
    *("выше", "ниже"),
}
# "21:00 ч" counts its hours: "двадцать один час".
WHOLE_HOUR = re.compile(r"(?<![\w.,:])(?P<hour>[01]?\d|2[0-4]):00 ?ч(?:ас(?:ов|а)?)?(?!\w)")
HOUR_STOP = re.compile(r"(:00 ?)ч\.(?=\s*$|\s+[А-ЯЁ])")
# "3/64GB" is the memory of a phone: "три на шестьдесят четыре гигабайта".
MEMORY = re.compile(r"(?<![\w/.,-])(\d{1,2})/(\d{2,4}) ?(?=(?:GB|Gb|ГБ|Гб|гб)(?!\w))")
# "...в Анапе.21.08.2017": a date right after the full stop of a sentence.
GLUED_DATE = re.compile(r"(?<=[а-яё][.!?…])(?=\d\d\.\d\d\.(?:19|20)\d\d(?!\d))")
# "в 16.02 поступило": a day never stands after "в", so this is a time; "в 12.10 раза" and "в 12.10 версии" are not.
AT_TIME = re.compile(r"(?<!\w)([Вв]) (1\d|2[0-3])\.(0\d|1[0-2])(?=(?: на| по| в| у| из)? (?P<word>[а-яё]+)|\s*$|[,;)])")
NO_TIME = re.compile(r"раз|верс|пункт|стать|глав|част|раздел|подпункт")
# "2 Петра 3:1", "1 Кор. 13:4": the number of a letter is neuter, of a book feminine.
BIBLE = re.compile(
    r"(?<![\w.,:/-])(?:(?P<before>[Вв]о?|[Ии]з|[Сс]о?|[Оо]т|[Дд]о) )?(?P<number>[1-4])(?:-?[ея])? ?"
    r"(?=(?:(?P<book>Царств|Цар|Паралипоменон|Пар)|Петра|Пет|Коринфянам|Кор|Фессалоникийцам|Фес|Тимофею|Тим|Иоанна|Ин)"
    r"\.? \d{1,3}[:,] ?\d)"
)


class Rules(rules.Rules):
    def prepare(self, text: str) -> str:
        text = GLUED_DATE.sub(" ", text)
        text = HOUR_STOP.sub(r"\1часов.", text)
        text = AT_TIME.sub(self._at_time, text)
        text = CORNER.sub(r"\1\2 дробь \3", text)
        text = MEMORY.sub(lambda m: f"{self.language.unbent(int(m[1]))} на {m[2]} ", text)
        text = BIBLE.sub(self._bible, text)
        text = VISCOSITY.sub(self._viscosity, text)
        text = DAY_MONTH.sub(self._month, text)
        text = ISOTOPE.sub(lambda m: f"{self.language.unbent(int(m['number']))} це", text)
        return DIED.sub(self._died, text)

    def _viscosity(self, found: re.Match[str]) -> str:
        cold, hot = (self.language.unbent(int(grade)) for grade in found.groups())
        return f"{cold} {self.language.letter_names['W']} {hot}"

    def _at_time(self, found: re.Match[str]) -> str:
        word = found["word"] or ""
        near = re.match(r" ([а-яё]+)", found.string[found.end() :])
        measured = near and (near[1] in self.language.short or near[1] in self.language.unit_words)
        if measured or NO_TIME.match(near[1] if near else word):
            return found[0]
        return f"{found[1]} {found[2]}:{found[3]}"

    def _bible(self, found: re.Match[str]) -> str:
        before = found["before"] or ""
        case = "" if not before else "prepositional" if before.lower() in {"в", "во"} else "genitive"
        gender = "feminine" if found["book"] else "neuter"
        said = self._ordinal(int(found["number"]), gender, case)
        if before.lower() == "в" and found["number"] == "2":
            before += "о"
        return f"{before} {said} ".lstrip() if before else self._start(found, said) + " "

    def _start(self, found: re.Match[str], said: str) -> str:
        return said if found.start() else self.language.capital(said)

    def _ordinal(self, number: int, gender: str, case: str) -> str:
        """The masculine stands for the neuter where CLDR has no table of its own: "первого"."""
        return self.language.ordinal(number, gender, case) or self.language.ordinal(number, "masculine", case)

    @staticmethod
    def _month(found: re.Match[str]) -> str:
        month = found["month"]
        said = MONTHS[month.lower()]
        return f"{found['day']} {said.capitalize() if month[0].isupper() else said}"

    @staticmethod
    def _died(found: re.Match[str]) -> str:
        verb = "умерла" if WOMAN.search(ahead(found.string, found.start())) else "умер"
        return f"({verb} в {found['year']} году)"

    def roman(self, found: re.Match[str], noun: str, _dot: int) -> list[Found] | None:
        digits = found["digits"]
        if len(digits) < 2 or roman(from_roman(digits)) != digits or noun.lower() in self.language.roman_before:
            return None
        if not LATIN_WORD.search(ahead(found.string, found.start())):
            return None
        return [Found(found.start(), found.end(), (from_roman(digits), "", "", ""))]

    def fixed(self, text: str) -> list[Found]:
        out = [*self._unit_adjectives(text), *self._midnight(text), *self._letters(text)]
        out += [*self._names(text), *self._fractions(text), *self._money(text)]
        out += [*self._classes(text), *self._halves(text)]
        out += [Found(*m.span("number"), None, self.language.unbent(int(m["number"]))) for m in FORM.finditer(text)]
        out += [Found(*m.span("zero"), None, "нуля") for m in FROM_ZERO.finditer(text)]
        # "#" keeps the ordinals out: "в 21:00 ч" is never "в двадцать первый час".
        out += [
            Found(m.start(), m.end(), (int(m["hour"]), "", "duration-hour", "#")) for m in WHOLE_HOUR.finditer(text)
        ]
        for m in HOUSE.finditer(text):
            said = f"{self.language.unbent(int(m['number']))} {CLASS_LETTERS[m['letter'].lower()]}"
            out.append(Found(m.start("number"), m.end(), None, said))
        return out

    def said(self, found: re.Match[str], number: int, decimals: str, unit: str, ending: str, _end: int) -> str:
        word = re.search(r"([^\W\d_]+) $", ahead(found.string, found.start()))
        if not decimals or ending or not word or word[1].lower() not in GENITIVE:
            return ""
        options = self.language.options(number, decimals, unit, "").items()
        tables = self.language.tables
        return next((said for said, names in options if any(tables[n][2] == "genitive" for n in names)), "")

    def _classes(self, text: str) -> list[Found]:
        out = []
        for m in CLASSES.finditer(text):
            case = CLASS_CASES.get(m["ending"] or "", "")
            for one in re.finditer(r"(\d+)[^\w,]*([^\W\d_])[»\"“]?", m[0]):
                said = f"{self._ordinal(int(one[1]), 'masculine', case)} {CLASS_LETTERS[one[2].lower()]}"
                out.append(Found(m.start() + one.start(), m.start() + one.end(), None, said))
        return out

    def _halves(self, text: str) -> list[Found]:
        out = []
        for m in HALF_MORE.finditer(text):
            word = re.search(r"([^\W\d_]+) $", ahead(text, m.start()))
            cases = self.language.case_after.get(word[1].lower(), [""]) if word else [""]
            if not m["oblique"] and not {"", "accusative"} & set(cases):
                continue
            said = "полутора" if m["oblique"] else "полторы" if m["feminine"] else "полтора"
            out.append(Found(m.start(), m.end(), None, said))
        return out

    def finish(self, text: str, place: Found) -> Found:
        # "20:00Блокировать": the words of a number stand apart from a word glued to its digits.
        said, glued = place.said, text[place.end - 1 : place.end + 1]
        if place.key is None and said[-1:].isalpha() and glued[:1].isdigit() and glued[1:].isalpha():
            return place._replace(said=said + " ")
        return place

    def _offer(self, forms: list[str]) -> Key:
        """A place whose forms the model chooses from, as it chooses the case of "ул."."""
        name = "#" + "|".join(forms)
        self.language.words.setdefault(name, {"short": [], "where": "said", "forms": forms})
        return ("w", name)

    def _joined(self, number: int) -> str:
        """The first part of a word such as "280-мм": "двухсотвосьмидесяти"."""
        joined, said = self.language.joined, ""
        if number in joined or number > max(joined):
            return joined.get(number, "")
        for part, word in sorted(joined.items(), reverse=True):
            if part <= number:
                said, number = said + word, number - part
        return said if not number else ""

    def _unit_adjectives(self, text: str) -> list[Found]:
        out = []
        for m in UNIT_ADJECTIVE.finditer(text):
            first = self._joined(int(m["number"]))
            forms = [f"{first}{UNIT_STEMS[m['unit'] or '%']}{ending}" for ending in ADJECTIVE]
            # "100%-й" is "стопроцентный" or "стопроцентной", and "100%-ов" no adjective at all.
            forms = [form for form in forms if form.endswith(m["ending"] or "")]
            # A plural noun after it tells the case: "280-мм стволов" is "двухсотвосьмидесятимиллиметровых".
            noun = PLURAL_NOUN.match(text, m.end())
            if noun:
                forms = [form for form in forms if form.endswith(PLURAL_ENDINGS[noun.lastgroup])]
            if first and forms:
                out.append(Found(m.start(), m.end(), self._offer(forms)))
        for m in SMALL_ADJECTIVE.finditer(text):
            number, noun = int(m["number"]), PLURAL_NOUN.match(text, m.end())
            endings = [e for e in ADJECTIVE if not noun or e == PLURAL_ENDINGS[noun.lastgroup]]
            first = self.language.unbent(number, m["decimals"])
            if number and m["decimals"] == "5":
                stem = next(n for n, a in self.language.tables.items() if a[:3] == (False, "masculine", "genitive"))
                first = f"{self.language.say(stem, number)} с половиной"
            out.append(Found(m.start(), m.end(), self._offer([f"{first} {UNIT_STEMS[m['unit']]}{e}" for e in endings])))
        return out

    def _midnight(self, text: str) -> list[Found]:
        language, out = self.language, []
        zero = language.say(language.first, 0) or ""
        for m in MIDNIGHT.finditer(text):
            minute = int(m["minute"])
            if minute:
                said = f" {zero} {language.unbent(minute)}" if minute < 10 else f" {language.unbent(minute)}"
            else:
                full = language.full_hour
                said = "" if re.compile(full["not_before"]).match(text, m.end()) else full["said"]
            out.append(Found(m.start(), m.end(), None, f"{zero} {zero}{said}"))
        return out

    def _letters(self, text: str) -> list[Found]:
        names = self.language.letter_names | LATIN_C
        return [
            Found(m.start(), m.end(), None, f"{self.language.unbent(int(m['number']))} {names[m['letter']]}")
            for m in LETTER_HYPHEN.finditer(text)
            if m["letter"] in names
        ]

    def _names(self, text: str) -> list[Found]:
        return [
            Found(*m.span("number"), None, self.language.unbent(int(m["number"])))
            for m in NAME_NUMBER.finditer(text)
            if not 1800 <= int(m["number"]) <= 2100
        ]

    def _fractions(self, text: str) -> list[Found]:
        language, out = self.language, []
        for m in FRACTION.finditer(text):
            top, bottom = int(m["top"]), int(m["bottom"])
            if bottom <= 31 or 1800 <= bottom <= 2100 or FRACTION_BEFORE.search(ahead(text, m.start())):
                continue
            forms = []
            for case in CASES:
                tail = f"-{case}" if case else ""
                # "одна трёхсотая", "две трёхсотых", "двум трёхсотым".
                if top == 1:
                    part = f"-feminine{tail}"
                else:
                    part = "-plural-genitive" if case in {"", "accusative"} else f"-plural{tail}"
                count = language.say(f"%spellout-cardinal-feminine{tail}", top)
                if count and (ordinal := language.say(f"%spellout-ordinal{part}", bottom)):
                    forms.append(f"{count} {ordinal}")
            if forms:
                out.append(Found(m.start(), m.end(), self._offer(sorted(set(forms)))))
        return out

    def _money(self, text: str) -> list[Found]:
        out = []
        for m in MONEY.finditer(text):
            whole, cents = int(re.sub(r"\D", "", m["whole"])), int(m["cents"])
            if not cents:
                continue
            unit = MONEY_UNITS[m["unit"].strip()[0]]
            forms = []
            for case in CASES:
                kopecks = self._in_case(cents, "x-kopeck", case)
                money = self._in_case(whole, unit, case) if whole else ""
                if kopecks and (money or not whole):
                    forms.append(f"{money} {kopecks}".strip())
            if forms:
                stop = bool(m["rub"] or m["r"] or m["grn"])
                out.append(Found(m.start(), m.end(), self._offer(sorted(set(forms))), stop=stop))
        return out

    def _in_case(self, number: int, unit: str, case: str) -> str:
        """A count of money in one case: "шестидесяти шести гривен"."""
        tables = self.language.tables
        options = self.language.options(number, "", unit, "")
        return next(
            (said for said, names in options.items() if any(tables[n][2] == case and not tables[n][0] for n in names)),
            "",
        )
