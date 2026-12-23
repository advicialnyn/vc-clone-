"""Ukrainian: a Roman number after a name in Latin letters may be a count, as in "Mafia III".

Web text glues a word to the digits ("7каналу", "2022Читати") and writes sums in parts ("4 млн 099 тис. 560 грн").
"""

import re

from mimvox_normalizer import rules
from mimvox_normalizer.rules import Found, ahead
from mimvox_normalizer.written import from_roman, roman

LATIN_NAME = re.compile(r"(?<![\w-])[A-Za-z]{2,} $")
# Cyrillic letters right after the digits, and what stands after them.
GLUED = re.compile(r"(?<![\w.,])(\d+)([а-яґєіїА-ЯҐЄІЇ][а-яґєіїА-ЯҐЄІЇ'’]{2,})(?![\w'’])")
# The endings of an adjective: "5кімнатного" is one word with the number, "п'ятикімнатного", and so is "100річчя".
ADJECTIVE = re.compile(
    r"[а-яґєії'’]{3,}(?:ий|ій|ого|ього|ому|ьому|ою|ьою|ої|ьої|их|іх|ими|іми)|[а-яґєії'’]{2,}(?:ччя|ття)"
)
# The ending of an ordinal: "1ого", "5ому".
ENDING = re.compile(r"[а-яґєії](?:го|му|ий|ій|ої|ою|их|им)")
# "4 млн 099 тис. 560 грн": the parts of one sum, from the largest one down.
SCALES = {"млрд": 10**9, "млн": 10**6, "тис": 10**3}
PARTS = re.compile(
    r"(?<![\w.,])\d{1,3} (?:млрд|млн|тис)\.?(?:(?: \d{1,3} (?:млрд|млн|тис)\.?)+(?: \d{3})?| \d{3})(?![\w.,-]?\d|[\w-])"
)
# "Стаття 172-2" is an article of its own, added after 172: "сто сімдесят два дефіс два". "Статті 172-175" are a range.
ADDED = re.compile(
    r"((?<![\w.])(?:[Сс]тат(?:т(?:я|і|ю|ею|ям|ями|ях)|ей)|[Сс]т\.) ?)(\d{1,4})-(\d{1,2})(?![\w-]|[.,]\d)"
)
# "2021/2022" and "2021/22": one season or year of business, from one year to the next.
SEASON = re.compile(r"(?<![\w./-])((?:19|20)\d\d)/((?:19|20)?\d\d)(?![\w/]|[.,]\d)")
# "ч. 6 ст. 121": the article of a part and the part of a point are genitives, "частини шостої статті ... першої".
PART_NUMBER = r"(?<![\w.])(?:ч|п|пп)\. ?(?:\d+(?:\.\d+)*|[«\"]?[а-яєії][»\"]?\)?) "
OF_PART = re.compile(rf"{PART_NUMBER}$")
OF_PART_NUMBER = re.compile(rf"{PART_NUMBER}(?:ст|ч)\. ?$")
# "внести зміни в ст. 23": into the article, an accusative.
INTO = re.compile(r"(?i)(?<!\w)(?:змін|доповнен|правк)\w* [ву] $")
INTO_NUMBER = re.compile(r"(?i)(?<!\w)(?:змін|доповнен|правк)\w* [ву] ст\. ?$")
# "2015. – 516 с." and "сторінок: 620 с." are pages, never seconds; so is "с. 11" before a number (but "5 с. 3" is not).
PAGES = re.compile(
    r"((?:(?<!\d)(?:19|20)\d\d ?[.,;)]* ?(?:[-–—] ?)?(?:[Тт]\. ?\d+\.? ?(?:[-–—] ?)?)?"
    r"|[Сс]торін\w+ ?[:–—-]? ?)\d{2,4}) ?[сc]"
    r"(?:\.|(?=[)\]]))(?! ?\d)"
)
PAGE = re.compile(r"(?<![\w.])(?<!\d )([СсCc])\. ?(?=\d{1,4}(?![\d:]))")
SEVERAL = re.compile(r"\d+ ?[-–—,] ?\d")
# "т. 2" is a volume, "т. 067 123-45-67" a telephone.
VOLUME = re.compile(r"\d{1,2}(?![\d-]| ?\d)")
# "5 грнПоказати", "1412 ммЗагальний": the next word stuck to the unit.
STUCK = re.compile(
    r"(?<![\w.,])(\d[\d ]*(?:,\d+)? ?(?:грн|мм|см|км|кг|мл|хв|шт|г|л|м))"
    r"(?=(?!Вольт|Ват|Ампер|Паскал|Герц|Бар(?!\w))[А-ЯІЇЄҐ][а-яіїєґ'’]{2,})"
)
# "$910-930" has one sign for both ends, and "$2 тисячі" is "дві тисячі доларів".
MONEY = {"$": "доларів", "€": "євро", "₴": "гривень"}
BIG = r"(?:тисяч|мільйон|мільярд|трильйон)[а-яії]*"
AMOUNT = r"\d+(?:[., ]\d{3})*(?:[.,]\d{1,2})?"
SIGNED_RANGE = re.compile(
    rf"([$€₴]) ?({AMOUNT}) ?[-–—] ?\1?({AMOUNT})(?![\d-]|[.,]\d)( (?:тис|млн|млрд|трлн)\b\.?)?(?! {BIG})"
)
SIGNED_BIG = re.compile(rf"([$€₴]) ?((?:{AMOUNT} ?[-–—] ?)?{AMOUNT} {BIG})(?!\w)")
# "09.06 2023" and "14. 03. 16 р" are dates with a space in the wrong place.
SPACED_YEAR = re.compile(r"(?<![\d,])(?<!\d\.)(0[1-9]|[12]\d|3[01])\.(0[1-9]|1[0-2]) ((?:19|20)\d\d)(?![\d%]|[.,]\d)")
SPACED_DATE = re.compile(
    r"(?<![\w.,])(0?[1-9]|[12]\d|3[01])\. (0[1-9]|1[0-2])\. ?(\d\d)(?: ?р(?:\.|(?!\w))|(?= ?року))"
)
MONTHS = "січня|лютого|березня|квітня|травня|червня|липня|серпня|вересня|жовтня|листопада|грудня"
# "16/17 та 23/24 серпня": two days next to each other.
DAYS = re.compile(rf"(?<![\w./,-])(\d\d?)/(\d\d?)(?=(?:,? (?:та|і|й|або) \d\d?/\d\d?)? (?:{MONTHS})(?!\w))")
# "8 годинна" is one word with its number, "восьмигодинна"; "Школа № 5 денний стаціонар" is not.
APART = re.compile(
    r"(?<![\w.,/№-])(?<!№ )(?<!номер )(\d{1,3}) (?=(?:годинн|хвилинн|денн|тижнев"
    r"|місячн(?!\w+ (?:день|дня|дні|цикл|календар))|річн"
    r"|кімнатн|поверхов|літров|відсотков)"
    r"(?:ий|а|е|ого|ої|ому|ій|им|ою|у)(?!\w)(?! стаціонар))"
)
# "24-годин": a noun after the count takes no hyphen.
COUNTED = re.compile(r"(?<![\w.,-])(\d+)-(?=(?:секунд|хвилин|годин|днів|тижнів|місяців|років|осіб|гривень)(?!\w))")
# "1-ПРРО" is the name of a form. A headline in capitals has "10-РІЧНИЙ".
FORM = re.compile(r"(?<![\w.,-])(\d+)-(?=([А-ЯІЇЄҐ]{4,})(?!\w))")
HALF = re.compile(r"(?<![\w.,-])1[.,]5-(?=[а-яіїєґ]{4})")
# "82-мм міномет", "із 122 мм гаубиць": an adjective, which the model bends. Without a noun it is a plain length.
STEMS = {"мм": "міліметров", "см": "сантиметров", "км": "кілометров", "кг": "кілограмов"}
SIZED = re.compile(
    r"(?<![\w.,/-])(\d{1,3})-(мм|см|км|кг)(?= [а-яіїєґ'’]{3,})(?! (?:від|для|або|над|під|при|між)(?!\w))"
)
CALIBRE = re.compile(
    r"(?<![\w.,/-])(?<!\d )(\d{2,3}) (мм)(?= (?:(?:самохідн|артилерійськ|буксирован|танков|протитанков)\w+ )*"
    r"(?:гаубиц|міномет|гармат|снаряд|артилер|установ|мін[аиу]?(?!\w)|боєприпас))"
)
OF_CALIBRE = re.compile(r"(?i)калібр\w* $")
UNSIZED = re.compile(r"(?<=\d)-(?=(?:мм|см|км|кг)(?!\w))")
# The ending of the word after it -> the endings that the adjective may have there.
AGREES = (
    (r"(?:[аяи]ми|іми)", "ими"),
    (r"(?:[аяи]х|іх|ів|ь)", "их"),
    (r"(?:[ая]м|[оеє]м|им)", "им"),
    (r"(?:ого|ього)", "ого"),
    (r"(?:ому|ьому)", "ому"),
    (r"[оеє]ю", "ою"),
    (r"ої", "ої"),
    (r"(?:ий|ій)", "ий ій"),
    (r"[ая]", "а ого"),
    (r"[ую]", "у ого ому"),
    (r"[иії]", "і ої ій"),
    (r"[ео]", "е"),
    (r"(?:гармат|мін|ракет|бомб|установок|труб|плит)", "их"),
    (r"", "ий"),
)
# "вул. Орлика, 1В": the letter of a house, no volts.
HOUSE = re.compile(r"(?i)(?<!\w)(?:адрес|вул|просп|бульв|пров|площ)[^\n;]*, ?$")
HOUSE_NUMBER = re.compile(r"(?<![\w.,/-])\d{1,3}(?=[АБВГ](?!\w))")
# "2 поверх", "8 дан", "81 окрема бригада": a noun in the singular after such a number makes it an ordinal.
SINGULAR = re.compile(r" (?:поверх|дан|клас|курс|тур|раунд)(?!\w)")
SEPARATE = re.compile(
    r" окрем(?:а|ої|у|ою|ій|ий|ого|ому|им) (?:[а-яіїєґ'’-]+ ){0,3}"
    r"(?:бригад|батальйон|полк|рот[аиоу]|дивізі|центр|загін|загон)"
)
# "2-3 дня": days that are counted, with the noun of the wrong number.
FEW_DAYS = re.compile(r"[-–—][2-4] (?:дня|тижня|місяця)(?!\w)")
FEW_DAYS_END = re.compile(r" (?:дня|тижня|місяця)(?!\w)")
FEW_BEFORE = re.compile(r"(?<![\d.,/-])(?<!з )[1-3][-–—]$")
DRAFT = re.compile(r"(?i)(?<!\w)законопро[єе]кт[а-яії]* $")


class Rules(rules.Rules):
    def prepare(self, text: str) -> str:
        text = re.sub("[\u00a0\u202f]", " ", text)
        text = re.sub(r"(?<!\w)([УуВв]) т\. ?ч\.", r"\1 тому числі", text)
        text = re.sub(r"(?<!\w)([Дд])ив\. ?(?=(?:с|стор|рис|мал|табл|п|ст|ч)\. ?\d)", r"\1ивись ", text)
        # "Матв.1:6" has no space after the book.
        text = re.sub(rf"(?<!\w)({rules.either(self.language.books)})\.?(?<=\.)(?=\d+:\d)", r"\g<0> ", text)
        text = PAGES.sub(r"\1 стор.", text)
        text = PAGE.sub(lambda m: "Стор. " if m[1] in "СC" else "стор. ", text)
        text = STUCK.sub(r"\1 ", text)
        text = SIGNED_BIG.sub(lambda m: f"{re.sub('тисяч[а-яії]*', 'тис.', m[2])} {MONEY[m[1]]}", text)
        text = SIGNED_RANGE.sub(self._signed_range, text)
        text = re.sub(r"(?<=\.\.\.)(?=\d\d\.\d\d[ .]\d{4})", " ", text)
        text = SPACED_YEAR.sub(r"\1.\2.\3", text)
        text = SPACED_DATE.sub(lambda m: f"{m[1]}.{m[2]}.{m[3]}" + "р." * (" р" in m[0] or m[0][-1] in "р."), text)
        text = DAYS.sub(lambda m: f"{m[1]}-{m[2]}" if int(m[2]) == int(m[1]) + 1 <= 31 else m[0], text)
        text = APART.sub(r"\1-", text)
        text = COUNTED.sub(r"\1 ", text)
        text = FORM.sub(lambda m: m[0] if ADJECTIVE.fullmatch(m[2].lower()) else f"{m[1]} ", text)
        text = HALF.sub(self._half, text)
        text = UNSIZED.sub(" ", SIZED.sub("\\1\ue010\\2", text)).replace("\ue010", "-")
        text = GLUED.sub(self._glued, text)
        text = ADDED.sub(lambda m: f"{m[1]}{m[2]} дефіс {m[3]}" if int(m[3]) < int(m[2]) else m[0], text)
        text = SEASON.sub(self._season, text)
        return PARTS.sub(self._parts, text)

    @staticmethod
    def _season(found: re.Match[str]) -> str:
        first, second = found[1], found[2]
        if len(second) == 2:
            second = first[:2] + second
        return f"{first}–{second}" if int(second) == int(first) + 1 else found[0]

    @staticmethod
    def _signed_range(found: re.Match[str]) -> str:
        low, high = (float(re.sub(r"[ ]", "", n).replace(",", ".")) for n in (found[2], found[3]))
        return f"{found[2]}-{found[3]}{found[4] or ''} {found[1]}" if low < high else found[0]

    @staticmethod
    def _half(found: re.Match[str]) -> str:
        return "півтора" if found.string[: found.start()].strip(" -–—•*") else "Півтора"

    def fixed(self, text: str) -> list[Found]:
        out = []
        for m in (*SIZED.finditer(text), *CALIBRE.finditer(text)):
            stem = self._stem(int(m[1]))
            if not stem or (m.re is CALIBRE and OF_CALIBRE.search(ahead(text, m.start()))):
                continue
            # The adjective is a word of its own for the model: "вісімдесятидвоміліметрового".
            word = re.match(r" ([\w'’]+)", text[m.end() :])[1]
            endings = next(by for what, by in AGREES if re.search(f"{what}$", word))
            forms = [f"{stem}{STEMS[m[2]]}{ending}" for ending in endings.split()]
            if len(forms) == 1:
                out.append(Found(m.start(), m.end(), None, forms[0]))
                continue
            name = f"{m[1]}-{m[2]} {endings}"
            self.language.words.setdefault(name, {"short": [], "where": "", "forms": forms})
            out.append(Found(m.start(), m.end(), ("w", name)))
        for m in HOUSE_NUMBER.finditer(text):
            if HOUSE.search(ahead(text, m.start())):
                said = self.language.say(self.language.first, int(m[0]))
                out.append(Found(m.start(), m.end(), None, f"{said} "))
        return out

    def _stem(self, number: int) -> str:
        """The first part of an adjective: "вісімдесятидво"."""
        said = ""
        for part, word in sorted(self.language.joined.items(), reverse=True):
            if part <= number:
                said, number = said + word, number - part
        return "" if number else said

    def finish(self, text: str, place: Found) -> Found:
        language, before = self.language, ahead(text, place.start)
        after = text[place.end : place.end + 80]
        if place.key and place.key[0] == "w":
            if place.key[1] == "том" and not VOLUME.match(after):
                return place._replace(key=None, said="телефон")
            if place.key[1] == "сторінка" and SEVERAL.match(after):
                return place._replace(key=None, said="сторінки")
            if place.key[1] == "сторінка" and before.lower().endswith("дивись "):
                return place._replace(key=None, said="сторінку")
            if place.key[1] == "сторінка" and re.search(r"[(\[](?:[^)\]]*[,;] )?$", before):
                return place._replace(key=None, said="сторінка")
            if place.key[1] == "стаття" and INTO.search(before):
                return place._replace(key=None, said="статтю")
        elif place.key:
            place = self._kind(place, before, after)
        if (
            place.key
            and place.key[0] == "w"
            and place.key[1] in {"стаття", "частина", "пункт"}
            and OF_PART.search(before)
        ):
            form = language.words[place.key[1]]["forms"][1]
            return place._replace(key=None, said=form)
        if place.key and place.key[1:] == ("", "", "") and OF_PART_NUMBER.search(before):
            said = language.ordinal(place.key[0], "feminine", "genitive")
            return place._replace(key=None, said=said) if said else place
        if place.minutes and place.key and place.key[1:] == ("", "", "") and place.key[0] % 10 in {1, 2}:
            # Minutes are "хвилини": "15:52" is "п'ятнадцята п'ятдесят дві", "9:01" is "дев'ята нуль одна".
            minutes = place.key[0]
            feminine = next(n for n, about in language.tables.items() if about[:3] == (False, "feminine", ""))
            said = language.say(feminine, minutes)
            zero = f"{language.say(language.first, 0)} " if minutes < 10 else ""
            return place._replace(key=None, said=f" {zero}{said}") if said else place
        return place

    def _kind(self, place: Found, before: str, after: str) -> Found:
        """A number that the words around it make an ordinal, a count or a mere name."""
        language, (number, decimals, _, ending) = self.language, place.key
        if ending == "§" and re.search(rf"(?<!\w)(?:{language.numbered}) ?$", before):
            # "Рисунок 2.2" is no decimal.
            return place._replace(key=None, said=language.section(number, decimals))
        if ending == "х" and number % 10 in {2, 3, 4} and number % 100 not in {12, 13, 14}:
            # "із 32-х" is "тридцяти двох": "других" is hardly ever written so.
            options = language.options(*place.key).items()
            counts = [said for said, tables in options if not all(language.tables[t][0] for t in tables)]
            return place._replace(key=None, said=counts[0]) if len(counts) == 1 else place
        if place.key[1:] != ("", "", ""):
            return place
        if INTO_NUMBER.search(before) and (said := language.ordinal(number, "feminine", "accusative")):
            return place._replace(key=None, said=said)
        if before.lower().endswith("стор. ") and not re.search(r"\d ?стор\. $", before):
            # The number of a page names it: "сторінка двадцять сім".
            return place._replace(key=None, said=language.unbent(number))
        if DRAFT.search(before) and not re.match(r" ?р(?:\.|о?к)", after):
            return place._replace(key=None, said=language.unbent(number))
        if (1 < number < 100 and number % 10 != 1 and SINGULAR.match(after)) or SEPARATE.match(after):
            return place._replace(key=(number, "", "", "o"))
        few = 0 < number < 4 and FEW_DAYS.match(after) and not before.endswith("з ")
        few = few or (1 < number < 5 and FEW_DAYS_END.match(after) and FEW_BEFORE.search(before))
        if few or (before.endswith("(") and re.match(r" (?:фото|відео)\)", after)):
            return place._replace(key=(number, "", "", "#"))
        return place

    def _glued(self, found: re.Match[str]) -> str:
        """A word glued to the digits stands apart: "7каналу" is "сьомого каналу"; an adjective grows together."""
        digits, word = found.groups()
        if word in self.language.short or word in self.language.scales:
            return found[0]
        if ADJECTIVE.fullmatch(word):
            return f"{digits}-{word}"
        if ENDING.fullmatch(word):
            # "1ого" is "1-ого", "першого".
            return f"{digits}-{word}"
        return f"{digits} {word}"

    @staticmethod
    def _parts(found: re.Match[str]) -> str:
        """One number for the whole sum, when each part is smaller than the one before."""
        parts = re.findall(r"(\d+)(?: (млрд|млн|тис)\.?)?", found[0])
        total, last = 0, 10**12
        for digits, scale in parts:
            size = SCALES[scale] if scale else 1
            if size >= last or (scale and int(digits) >= 1000) or (size == 1 and last != 1000):
                return found[0]
            total, last = total + int(digits) * size, size
        # "тис." at the end of a sentence keeps its full stop.
        stop = found[0].endswith(".") and re.match(r"\s*(?:$|[^\W\d_a-zа-яґєії])", found.string[found.end() :])
        return str(total) + ("." if stop else "")

    def roman(self, found: re.Match[str], _noun: str, _dot: int) -> list[Found] | None:
        digits = found["digits"]
        number = from_roman(digits)
        if len(digits) < 2 or roman(number) != digits or not LATIN_NAME.search(ahead(found.string, found.start())):
            return None
        return [Found(found.start(), found.end(), (number, "", "", ""))]
