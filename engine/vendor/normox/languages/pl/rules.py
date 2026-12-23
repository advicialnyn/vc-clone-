"""Polish: "I" is a number in "I wojna" and "Jan Paweł I", and the word "and" in "I poszedł"."""

import re
from typing import TYPE_CHECKING

from mimvox_normalizer import rules
from mimvox_normalizer.rules import LETTER, Found, ahead
from mimvox_normalizer.written import from_roman, roman

if TYPE_CHECKING:
    from mimvox_normalizer.language import Language

# What is numbered, by its first letters, with the number before it. A sentence may start with these words after "and"
# ("I część z nich"), so the second list is only for "I" inside a sentence.
RANKED = (
    r"(?i:wojn\w+ światow\w+|miejsc[eau](?!\w)(?! (?:na|w|do|dla|z|pod|przy|gdzie)(?!\w))|stopnia|stopień|instancj\w+"
    r"|kwarta\w+|półrocz\w+|kadencj\w+|wiek(?:u|iem)?(?!\w)|tysiącleci\w+|klas[ay]?(?!\w)|kategorii|edycj\w+|zjazd\w*"
    r"|lig[aięą](?!\w)|lidze|etap\w*|piętr\w+|komuni[aięą](?!\w)|nagrod\w+|semestr\w*|rund[ayęą](?!\w)|rundzie)"
    r"|(?:LO|RP|SA|KZ|CSK|OSK)(?!\w)|Liceum|Dam[aęąy](?!\w)|Kompani\w+|Rzeczy?pospolit\w+|Mistrzostw\w+|Ogólnopolsk\w+|Międzynarodow\w+"
)
INSIDE = (
    r"(?i:wojn\w+|miejsc\w+|lig\w*|połow\w+|część|części\w*|czes[cć]i?|akt\w*|akcie|sekretarz\w*|prezes\w*|wiceprezes\w*"
    r"|zastępc\w+|tur[aęyą]|turze|grup\w+|gatun\w+|klas\w*|rok\w*|tom\w*|oddział\w*|dywizj\w+|pułk\w*|brygad\w+|armi\w+"
    r"|front\w*|kongres\w*|turniej\w*|konkurs\w*|festiwal\w*|sesj\w+|filar\w*|kategori\w+|generacj\w+|trymestr\w*|rzęd\w+"
    r"|sete?\w{0,2}|kwart\w+|drużyn\w+|zespo\w+|stopni\w*|poziom\w*|lekcj\w+|kurs\w*|randk\w+"
    r"|na świecie|kw|gat|st|kl|w|pol|poł)(?!\w)"
)
# What is numbered, with the number after it.
BEFORE = (
    r"(?i:klas[ayęąo]?|klasie|klasach|kl|akt|aktu|akcie|tom|tomu|tomie|część|części|rozdział\w*|dział\w*|moduł\w*|typu?"
    r"|etap\w*|stopień|stopnia|księga|księgi|tabela|liga|ligi|sekcj\w+|filar\w*|grup[ayęąo]|grupie|podgrup\w+|poziom\w*"
    r"|wariant\w*|faza|fazy|fazie|szybu?|tydzień|zakład\w*|dzielnica|raz|miejsc[eu])"
)
RULERS = (
    r"(?:Paweł|Pawła|Pawłowi|Pawłem|Pawle|Mieszk[oau]|Mieszkiem|Zygmun\w+|Kazimierz\w*|Bolesław\w*|Karol\w*|Francisz\w+"
    r"|Fryderyk\w*|Napoleon\w*|Mikołaj\w*|Aleksand\w+|Piotr\w*|Elżbie\w+|Maksymilian\w*|Leopold\w*|Wilhelm\w*|Henryk\w*"
    r"|Władysław\w*|Przemysł\w*|Konrad\w*|Otton\w*|Ludwik\w*|Filip\w*|Jakub\w*|Stanisław\w*|Iwan\w*)"
)
SURNAME = r"Wielk\w+|Star\w+|Odnowiciel\w*|Chrobr\w+|Pobożn\w+|Brodat\w+|Wysoki\w*|Pierwsz\w+|Habsbur\w+|Hohenzoller\w+"
ENGLISH = re.compile(
    r"(?<!\w)(?:the|and|you|that|this|it|have|had|will|would|can|am|but|of|for|with|not|love|want|think|know|when|what|if"
    r"|is|are|your|like|don|ain)(?!\w)",
    re.IGNORECASE,
)


# "Jan Paweł I", "za Mieszka I", "o Zygmuncie I": the ending of the name is the case of its number.
CASES = (
    ("em", "instrumental"),
    ("owi", "dative"),
    ("ie", "locative"),
    ("le", "locative"),
    ("u", "locative"),
    ("a", "genitive"),
)
WOMEN = {"a": "", "y": "genitive", "ie": "dative", "ę": "accusative", "ą": "instrumental"}
AND = "(?:,| i| oraz| lub| albo| czy| a)"
MONTH_DAYS = 31
PREPOSITION = re.compile(r"(?<!\w)(?:w|we|na|z|ze|do|od|po|za|przed|podczas|dla|o|przy|między|ku|u) $")
YEAR = r"(?:1[89]|20)\d\d"
DAY_RANGE = re.compile(
    rf"(?<![\w.,/-])(\d{{1,2}})( ?[-–] ?)(\d{{1,2}})\.(\d{{1,2}})\.({YEAR})(?!\d|[.,]\d)"
    r"(?P<noun> ?r(?:\.|ok(?:u|iem)?)(?!\w))?"
)
DATE_RANGE = re.compile(rf"(?<![\w.,/-])(\d{{1,2}}\.\d{{1,2}}\.{YEAR})([-–])(?=\d{{1,2}}\.\d{{1,2}}\.{YEAR}(?!\d))")
GLUED_HOUR = re.compile(r"(?<!\w)godz\.(?=\d)")
CENTURY = re.compile(r"(?<![\w-])([XVI]+)[ -](?=wieczn)")
CAPITAL = "[A-ZĄĆĘŁŃÓŚŹŻ]"
SMALL = "[a-ząćęłńóśźż]"
# "30.05.2019 R." in a line of capitals.
CAPITAL_YEAR = re.compile(r"(?<=\.(?:19|20)\d\d) ?R\.(?!\w)")
# "9.5/10Zobacz" and "17,81 zł18,40 zł" have lost a space.
GLUED_WORD = re.compile(rf"(?<=\d)(/(?:5|10|100))(?={CAPITAL}{SMALL}{{2}})")
GLUED_MONEY = re.compile(r"(?<=\d)( ?zł)(?=\d)")
SEA_LEVEL = re.compile(
    r"(?:(?<=\d m)|(?<=\dm)|(?<=\w))(?:\. ?| )(?P<side>[np])\. ?p\. ?m(?:(?P<stop>\.)|(?!\w))"
    r"|(?:(?<=\dm)|(?<=\d m)) npm(?!\w)"
)
SENTENCE_ENDS = re.compile(rf"\s*$|\s+{CAPITAL}")
# "50 tysięcy zł": after a scale in letters every unit has one form.
SCALED = re.compile(
    r"(?<!\w)((?:tysi(?:ąc|ąca|ące|ęcy)|(?:mili|bili)on(?:a|y|ów)?|miliard(?:a|y|ów)?) )"
    r"(zł|PLN|EUR|€|USD|\$|CHF|GBP|£|km²|km|kg|m²|m³|ha|MW|kWh)(?![\w²³/])"
)
SCALED_SQUARE = re.compile(r"(?<!\w)(tysi(?:ąc|ąca|ące|ęcy) k?m)([23])(?!\w)")
# A proof of gold or silver, never a "projekt".
PROOF = re.compile(r"(?<!\w)pr\. ?(?=(?:333|375|500|585|750|800|830|875|916|925|960|999)(?!\d|[.,]\d))")
# "godz. 900" and "od godz. 715 do 1430" had their minutes above the line.
LOST_COLON = re.compile(
    r"(?<!\d )(?<!\w)((?i:godz\.|w godzinach|o godzinie|(?:do|od|po|przed|około) godziny):? ?(?:od )?)"
    r"(\d{1,2})([0-5][05])(?:( ?[-–—] ?| do | i )(\d{1,2})([0-5][05]))?"
    r"(?![\d:%]|[.,]\d| ?(?:zł|PLN|€|\$|km|kg|m|os\.|osób|osoby)(?!\w))"
)
SLASH_DAY = re.compile(r"(?<!\w)((?i:dnia|dniu|od|do|na|z|przed|po) )(0?[1-9]|[12]\d|3[01])/(0[1-9])(?![\w/%]|[.,-]\d)")
PER_PERSON = re.compile(rf"(?<=/)(os|szt|godz)\.(?=[,;)]| {SMALL})")
PER_ROOM = re.compile(r"(?<=\d\d)/(pokój|noc)(?!\w)")
SLEEPS = re.compile(
    r"(?<!\w)((?i:(?:pok[oó]|apartament|dom(?:ek|k)|namiot)\w*)) "
    r"(\d{1,2}(?:(?:, | i | lub |-)\d{1,2})*)[ -]?os(?:\.|(?!\w))"
)
SLEEPS_ENDINGS = (
    ("(?i)(?:pokój|apartament|domek|namiot)", "osobowy"),
    ("(?i)(?:pokoje|apartamenty|domki|namioty)", "osobowe"),
    ("(?i)(?:pokoi|pokojów|pokojach|apartamentów|apartamentach|domków|domkach|namiotów|namiotach)", "osobowych"),
)
# The second part of "dwudziestolatek" and "pięcioosobowy".
STEM = (
    r"(?:let(?:ni|nie|nia|nią|niego|niej|nich|nim|nimi|niemu)|lat(?:ek|ka|ki|kiem|kowi|kę|ków|kom|kami|kach|ku)"
    r"|(?:osobow|godzinn|dniow|pokojow|minutow|krotn|metrow|litrow|procentow|tygodniow)\w{1,4})(?!\w)"
)
DOUBLED = re.compile(rf"(?<![\w.,-])(\d{{1,3}})-?(cio|mio|sto|to)[ -]?(?={STEM})")
COMPOUNDS = re.compile(
    r"(?<![\w.,:/-])(\d{1,2}(?:, \d{1,2})*)(?=(?:,? (?:i|oraz|lub|albo|czy) | ?[-–] ?)\d{1,2}-" + STEM + ")"
)
# "5-cioma", "7-mioro".
COLLECTIVE = re.compile(r"(?<![\w.,-])(\d{1,3})-?(cio|mio|sto|to)(ma|ro|rga|rgiem|rgu)(?!\w)")
ALL_DAY = re.compile(r"(?<![\w.,/-])24h?/7(?![\w/]|[.,]\d)")
PART_OF = re.compile(r"(?<=\()([1-9]\d{0,2})/([1-9]\d{0,2})(?=\))")
STOPPED = re.compile(r"(?<![\w.,/:-])(\d{1,3})\.(?=,)")
MONEY_FROM = re.compile(
    r"(?<!\w)(?i:od|do|około|powyżej|poniżej|bez|oprócz|wysokości) (\d{1,3}(?: \d{3})+|\d+),(\d\d) ?(?:zł|PLN)(?!\w|/)"
)
HOURS = re.compile(
    r"(?<!\w)(?P<lead>(?i:(?:do|od|o|około|po|przed) )?)"
    r"(?i:godz\.|godzinach|godziny)(?i: otwarcia| pracy| przyjęć)?:? ?"
    r"(?P<said>od )?(?P<span>(\d{1,2})(?:[:.]([0-5]\d))?(?: ?[-–—] ?| do )(\d{1,2})(?:[:.]([0-5]\d))?)(?![\d:%]|[.,]\d)"
)
YEARS = re.compile(rf"(?<!\w)(?i:(na lata)|w latach) (({YEAR}|\d\d) ?[-–—] ?({YEAR}|\d\d))(?![\d%]|[.,/]\d|-)")
HOUSE = re.compile(rf"(?: (?:{CAPITAL}[\w.'-]*|i|pod|nad|na)){{1,4}} $")
LAST_HOUR = 24
SEASON = 10


class Rules(rules.Rules):
    def __init__(self, language: Language) -> None:
        super().__init__(language)
        self.ranked, self.inside = re.compile(f" (?:{RANKED})"), re.compile(f" {INSIDE}")
        self.after = re.compile(rf"(?<!\w){BEFORE}\.? $")
        self.ruler = re.compile(rf"(?<!\w)(?P<name>{RULERS}) $")
        self.ruler_goes_on = re.compile(rf"\W*$|[^\w ]| (?:{SURNAME}|[^\W\dA-ZĄĆĘŁŃÓŚŹŻ_]|[^\w ])")
        self.next, self.last = re.compile(rf"{AND} ([XVI]+)(?![\w-])"), re.compile(rf"(?<![\w-])([XVI]+){AND} $")
        self.street = re.compile(rf"(?<!\w)(?:{language.streets})$")

    def prepare(self, text: str) -> str:
        text = CAPITAL_YEAR.sub(" roku", text)
        text = GLUED_WORD.sub(r"\1 ", text)
        text = GLUED_MONEY.sub(r"\1 ", text)
        text = SEA_LEVEL.sub(self._sea_level, text)
        text = SCALED_SQUARE.sub(lambda m: m[1] + "²³"[int(m[2]) - 2], text)
        text = SCALED.sub(lambda m: m[1] + self.language.unit(self.language.short[m[2]][0], "many", "genitive"), text)
        text = PROOF.sub("próby ", text)
        text = LOST_COLON.sub(self._colon, text)
        text = SLASH_DAY.sub(self._slash_day, text)
        text = PER_PERSON.sub(r"\1", text)
        text = PER_ROOM.sub(r" za \1", text)
        text = SLEEPS.sub(self._sleeps, text)
        text = DOUBLED.sub(r"\1-", text)
        text = DAY_RANGE.sub(self._days, text)
        text = DATE_RANGE.sub(r"\1 \2 ", text)
        text = GLUED_HOUR.sub("godz. ", text)
        return CENTURY.sub(self._century, text)

    @staticmethod
    def _sea_level(found: re.Match[str]) -> str:
        said = " pod poziomem morza" if found["side"] == "p" else " nad poziomem morza"
        return said + "." * bool(found["stop"] and SENTENCE_ENDS.match(found.string, found.end()))

    @staticmethod
    def _colon(found: re.Match[str]) -> str:
        if int(found[2]) > LAST_HOUR or int(found[5] or 0) > LAST_HOUR:
            return found[0]
        return f"{found[1]}{found[2]}:{found[3]}" + (f"{found[4]}{found[5]}:{found[6]}" if found[5] else "")

    def _slash_day(self, found: re.Match[str]) -> str:
        # "od 07/08" is a season.
        if found[2][0] == "0" and int(found[3]) == int(found[2]) + 1:
            return found[0]
        return f"{found[1]}{int(found[2])} {self.language.months[int(found[3]) - 1]}"

    @staticmethod
    def _sleeps(found: re.Match[str]) -> str:
        """Say "pokój 2 os." as "pokój dwuosobowy"."""
        ending = next((ending for nouns, ending in SLEEPS_ENDINGS if re.fullmatch(nouns, found[1])), "")
        return f"{found[1]} {found[2]}-{ending}" if ending else found[0]

    def fixed(self, text: str) -> list[Found]:
        out = [Found(*m.span(), None, "dwadzieścia cztery na siedem") for m in ALL_DAY.finditer(text)]
        out += self._compounds(text)
        for m in PART_OF.finditer(text):
            part, whole = int(m[1]), int(m[2])
            if part < whole and not (part >= SEASON and whole == part + 1):
                said = f"{self.language.unbent(part)} z {self._bent(whole)}"
                out.append(Found(*m.span(), None, said))
        for m in STOPPED.finditer(text):
            if not re.search(rf"(?:{self.language.numbered}) ?$", ahead(text, m.start())):
                out.append(Found(*m.span(), (int(m[1]), "", "", "o")))
        for m in MONEY_FROM.finditer(text):
            money = self._bent(int(m[1].replace(" ", "")), "x-zloty")
            if money and m[2] != "00":
                out.append(Found(m.start(1), m.end(), None, f"{money} {self._bent(int(m[2]), 'x-grosz')}"))
        for m in HOURS.finditer(text):
            lead = m["lead"].strip().lower()
            if lead in {"", "od"} and max(int(m[4]), int(m[6])) <= LAST_HOUR:
                said = f"{self._hour(m[4], m[5])} do {self._hour(m[6], m[7])}"
                out.append(Found(*m.span("span"), None, said if lead or m["said"] else f"od {said}"))
        for m in YEARS.finditer(text):
            first, last = int(m[3]), int(m[4])
            # "W latach 80-90" are decades.
            if first < last and len(m[3]) == len(m[4]) and (len(m[3]) > 2 or (first % 10 and not m[1])):
                if m[1]:
                    said = f"{self.language.unbent(first)} do {self.language.unbent(last)}"
                else:
                    first, last = (self.language.ordinal(year, "masculine", "genitive") for year in (first, last))
                    said = f"od {first} do {last}"
                out.append(Found(*m.span(2), None, said))
        return out

    def _compounds(self, text: str) -> list[Found]:
        """Numbers that share the end of their word: "17 i 19-latek" is "siedemnasto- i dziewiętnastolatek"."""
        out = []
        for m in COMPOUNDS.finditer(text):
            out += [
                Found(m.start() + number.start(), m.start() + number.end(), None, said + "-")
                for number in re.finditer(r"\d+", m[0])
                if (said := self._stem(int(number[0])))
            ]
        out += [
            Found(*m.span(), None, said + m[3])
            for m in COLLECTIVE.finditer(text)
            if (said := self._stem(int(m[1]))) and said.endswith(m[2])
        ]
        return out

    def _stem(self, number: int) -> str:
        joined = self.language.joined
        if number in joined:
            return joined[number]
        tens = number - number % 10
        return joined[tens] + joined[number % 10] if tens in joined and number < 100 else ""

    def _bent(self, number: int, unit: str = "") -> str:
        """The genitive of a count, with its unit."""
        tables = self.language.tables
        options = self.language.options(number, "", unit, "")
        kind = (False, "masculine", "genitive")
        return next((said for said, names in options.items() if any(tables[name][:3] == kind for name in names)), "")

    def _hour(self, hour: str, minutes: str | None) -> str:
        said = self.language.ordinal(int(hour), "feminine", "genitive")
        if not int(minutes or 0):
            return said
        return f"{said} {'zero ' * (minutes[0] == '0')}{self.language.unbent(int(minutes))}"

    def finish(self, text: str, place: Found) -> Found:
        """Leave the full stop to the sentence where the number before it is no ordinal."""
        rest = text[place.end :]
        if not place.key:
            ends = text[place.start] == "/" and text[place.end - 1] == "." and SENTENCE_ENDS.match(rest)
            return place._replace(end=place.end - 1) if ends else place
        number, *others = place.key[:4] if place.key[0] != "w" else (0, "w")
        stopped = others == ["", "", "."]
        if (stopped and not SENTENCE_ENDS.match(rest)) or not (stopped or others == ["", "", ""]):
            return place
        end = place.end - stopped
        if not number and stopped:
            return place._replace(end=end, key=None, said=self.language.unbent(0))
        # "Targi 2014. Zobacz"
        if stopped and re.fullmatch(YEAR, str(number)):
            return place._replace(end=end, key=(number, "", "", ""))
        before = ahead(text, place.start)
        house = HOUSE.search(before) if number < 1000 and re.match(r"[.,;)]|\s*$", text[end:]) else None
        if house and self.street.search(before[: house.start()]):
            return place._replace(end=end, key=None, said=self.language.unbent(number))
        return place

    def _days(self, found: re.Match[str]) -> str:
        first, last, month = int(found[1]), int(found[3]), int(found[4])
        if not (first < last <= MONTH_DAYS and 1 <= month <= len(self.language.months)):
            return found[0]
        noun = found["noun"] or " r."
        return f"{first}{found[2]}{last} {self.language.months[month - 1]} {found[5]}{noun}"

    def _century(self, found: re.Match[str]) -> str:
        digits = found[1]
        number = from_roman(digits)
        joined = self.language.joined.get(number)
        if digits == "I" or roman(number) != digits or not joined:
            return found[0]
        return joined

    def roman(self, found: re.Match[str], _noun: str, dot: int) -> list[Found] | None:
        """A lone "I" is a number only by the words beside it. The rest goes the way of other languages."""
        text, (start, end), digits = found.string, found.span(), found["digits"]
        before, rest = ahead(text, start), text[end : end + 40]
        place = [Found(start, end + dot, (from_roman(digits), "", "", "o"))]
        # "I, II i III etap"
        beside = [m[1] for m in (self.next.match(rest), self.last.search(before)) if m]
        if roman(from_roman(digits)) == digits and max(map(len, [digits, *beside])) > 1 and beside:
            return place
        if digits != "I":
            return None
        if ENGLISH.search(f"{before[-25:]} {rest[:25]}"):
            return []
        if (ruler := self.ruler.search(before)) and self.ruler_goes_on.match(rest):
            return [Found(start, end, None, self.of_ruler(ruler["name"]))]
        if self.after.search(before) and dot:
            # "Rozdział I. Postanowienia ogólne": the stop stays.
            return [place[0]._replace(end=end)]
        return place if rest[:1] not in {"–", "/"} and self.is_number(before, text[end + dot : end + 40]) else []

    def of_ruler(self, name: str) -> str:
        if name.startswith("Elżbie"):
            return self.language.ordinal(1, "feminine", WOMEN.get(name.removeprefix("Elżbie").lstrip("ct"), ""))
        case = next((case for ending, case in CASES if name.endswith(ending)), "")
        return self.language.ordinal(1, "masculine", case)

    def is_number(self, before: str, rest: str) -> bool:
        # In "NIEDZIELE I ŚWIĘTA" the capital letter tells nothing.
        word = re.search(rf"({LETTER}{{2,}})\W*$", before)
        if word and word[1].isupper():
            return False
        if self.ranked.match(rest):
            return True
        if self.after.search(before):
            # "Tom I Jerry" are two names.
            return not re.match(r" [A-ZĄĆĘŁŃÓŚŹŻ][a-ząćęłńóśźż]", rest)
        # A sentence may start with "and"; inside one only a number has a capital letter.
        if re.search(r"[\w,)] $", before) and self.inside.match(rest):
            return True
        return PREPOSITION.search(before) is not None and re.match(r" [a-ząćęłńóśźż]{3}", rest) is not None
