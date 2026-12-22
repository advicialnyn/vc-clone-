"""All the ways a language can say a number, alone or with a unit. Nothing here is about one particular language."""

import json
import os
import re
from functools import lru_cache
from pathlib import Path

from . import units
from .cases import Cases
from .tables import clean

GENDERS = {"masculine", "feminine", "neuter", "plural", "common", "personal", "inanimate"}
PART = re.compile(
    r"\$\((\w+),((?:\w+\{[^}]*\})+)\)\$|<([^<>]*)<|>([^<>]*)>(>?)|=([^=]*)=|\[|\||\]|[^<>=\[\]|$]+|\$",
)
LANGUAGES = Path(os.environ.get("NORMALIZER_LANGUAGES", Path(__file__).parents[2] / "languages"))

# A place in a text: the number as written, its decimals, the unit's name, the ending after the digits ("o": Roman).
# A word without a number is ("w", name).
Key = tuple


def plural_rule(rule: str) -> list[list[tuple[str, int, bool, list[tuple[int, int]]]]]:
    """CLDR's "v = 0 and i % 10 = 2..4 and i % 100 != 12..14 or ..." as lists of conditions."""
    out = []
    for either in filter(None, rule.split(" or ")):
        conditions = []
        for text in either.split(" and "):
            found = re.fullmatch(r"\s*([a-z])(?:\s*%\s*(\d+))?\s*(!?=)\s*([\d.,]+)\s*", text)
            if not found:
                raise ValueError(f"unknown plural rule: {text!r}")
            name, modulo, sign, spans = found.groups()
            ranges = [(int(s.split("..")[0]), int(s.split("..")[-1])) for s in spans.split(",")]
            conditions.append((name, int(modulo or 0), sign == "=", ranges))
        out.append(conditions)
    return out


class Shorts(dict[str, list[str]]):
    """Short forms by how they are written. Text may leave out or change the space of one: "US$" is "US $"."""

    def __missing__(self, short: str) -> list[str]:
        flat = re.sub(r"\s", "", short)
        for key, names in self.items():
            if re.sub(r"\s", "", key) == flat:
                return names
        raise KeyError(short)


class Language:
    def __init__(self, code: str, folder: Path = LANGUAGES) -> None:
        self.code = code
        self.folder = folder / code
        cldr = json.loads((self.folder / "cldr.json").read_text("utf-8"))
        more = json.loads((self.folder / "additions.json").read_text("utf-8"))
        self.rules = cldr["numbers"]
        for table, changes in more.get("rules", {}).items():
            rules = self.rules[table]["int"]
            self.rules[table]["int"] = [[first, by, changes.get(str(first), body)] for first, by, body in rules]
            if "dec" in changes:
                # How the table says decimals: Polish says the digits after the comma in one form, whatever the case.
                self.rules[table]["dec"] = changes["dec"]
        self.plurals = {c: plural_rule(r) for c, r in (cldr["plurals"] or more.get("plurals", {})).items()}
        self.corrections = more.get("corrections", {})
        self.phrases = more.get("phrases", {})
        self.fractions = more.get("fractions", {})
        # German and Italian write a number and a word as one: "40jährig", "22enne".
        self.joins_words = more.get("joins_words", False)
        # German "40jährig" grows together, "24auto.de" and "40mehr" do not: what may grow, when there is a list.
        self.joined_words = re.compile(more["joined_words"]) if more.get("joined_words") else None
        # "2x" is "zweimal", "dos veces": the word, and the word for one.
        self.times = more.get("times", {})
        # "8:1" is "acht zu eins".
        self.ratio = more.get("ratio", "")
        # What a dot between the numbers of "1.5.0" is called, and "/" in "294/20".
        self.dot, self.slash = more.get("dot", ""), more.get("slash", "")
        # Whether "/" is said between any two numbers that are no date, fraction or rating, not only in a law's number.
        self.slash_numbers = more.get("slash_numbers", False)
        # "279,8 Mrd." is "zweihundertneunundsiebzig Komma acht Milliarden", not a number of its own.
        self.scale_words = more.get("scale_words", {})
        # Russian says "ноль целых пять десятых", not only "пять десятых".
        self.zero_whole = more.get("zero_whole", False)
        # The form of the noun after such a scale: German "Milliarden Euro", Polish "miliona złotych" ("many|genitive").
        self.scale_noun = tuple(more.get("scale_noun", "other|").split("|"))
        # Codes of money besides EUR, USD, CHF, GBP, PLN and CZK that stand before the number: "INR 50".
        self.money_codes = more.get("money_codes", [])
        self.words = more.get("words", {})
        self.cases = Cases(self.folder)
        # The model has learned these too, and before a name both know more than one: "м. Київ".
        self.both = {n for n, word in self.cases.words.items() if n in self.words and word["where"] != "number"}
        for name, word in self.cases.words.items():
            forms = list(dict.fromkeys(word["forms"]))
            agrees = {"ordinal": word["ordinal"]} if "ordinal" in word else {}
            said = {"forms": forms, **agrees, **self.words.get(name, {})}
            self.words[name] = {**said, "short": word["short"], "where": word["where"]}
        self.joins = set(more.get("and", []))
        self.not_numbers = set(more.get("not_numbers", []))
        self.not_roman = set(more.get("not_roman", []))
        # Czech "V noci" is "at night", not five nights.
        self.no_unit = set(more.get("no_roman_unit", []))
        # Czech and German say the hour of the clock as a count ("v devět třicet"), Ukrainian as an ordinal.
        # Russian also counts the hour, but in the case of the sentence ("до восемнадцати"), so the model picks it.
        self.clock = more.get("clock", "ordinal")
        self.clock_ordinal = self.clock == "ordinal"
        # {"join", "hour", "zero"}: the whole time has one form ("nove e trenta", "neuf heures trente").
        self.clock_form: dict = self.clock if isinstance(self.clock, dict) else {}
        self.clock_before = set(more.get("clock_before", []))
        # After these words a full hour has the case of the sentence: "od dvanácti do osmnácti".
        self.clock_cases = more.get("clock_cases", [])
        # Words after a time with a full stop: "19.30 Uhr".
        self.clock_after = more.get("clock_after", [])
        # The short form of "hours" after a time, with the word it stands for: "14:00 год." is "14:00 години".
        self.clock_nouns = more.get("clock_nouns", {})
        # The noun of an hour that stands alone, "14:52:59" at the start of a clause: "чотирнадцята година".
        self.clock_nominative = more.get("clock_nominative", "")
        # Words right before a time that make it a time of the day ("um", "at"), where "clock_before" has none.
        self.hms_at = set(more.get("hms_at", []))
        # The word for hours after a word that asks for the locative: "о 09.00 год." is "о 9:00 годині".
        self.clock_at = more.get("clock_at", {})
        # The name of a letter right after a number: "3D" is "три дэ".
        self.letter_names = more.get("letter_names", {})
        # Whole words that make "1:11:35" a duration ("Zeit 1:11:35"), and weaker ones ("time", "Zeit") that count only
        # when the hour has one digit: "Local time: 14:52:59" is a clock. A word of the list is a pattern.
        self.hms = self._words(more.get("hms"))
        self.hms_weak = self._words(more.get("hms_weak"))
        # "12:30:15 PM" is "twelve thirty p.m. and fifteen seconds": the word that joins the seconds to the clock.
        self.hms_join = more.get("hms_join", "")
        # "3,5-дюймового" is "три с половиной дюймового".
        self.half_joined = more.get("half_joined", False)
        # Words before a day and a month: "le 18/10". With this list, "22/02" is a day without them too.
        self.slash_dates = more.get("slash_dates", [])
        # The names of the days of the week: "domingo (22/11)" is a day and a month.
        self.weekdays = more.get("weekdays", [])
        # Nouns in the singular after which a number above one is an ordinal without its sign: "4 jornada", "6 ano".
        nouns = more.get("ordinal_nouns")
        self.ordinal_nouns = re.compile(rf"[  ](?i:{'|'.join(nouns)})(?!\w)") if nouns else None
        # The word for a day: "dia 19-01" is a day and a month, "placar de 10-05" is not.
        self.day_words = more.get("day_words", [])
        # "2в1" and "2in1": the word between the numbers, how "in one" is said, and the nouns after "2 в 1" that count.
        self.in_one = more.get("in_one", {})
        # "3:1" after a word such as "пропорції" or "масштабі": the words before, the word between the numbers and the
        # case of the second one.
        self.proportion = more.get("proportion", {})
        # Portuguese "empate de 1-1" is "um a um": the word between the points, and the words near them.
        self.score_word = more.get("score_word", {})
        # Words right after "19:21-" that make it a score: German "Sieg".
        self.score_nouns = more.get("score_nouns", "")
        # Words before "3 : 5" that number something, so that it is no score: "Kapitel".
        self.score_not = more.get("score_not", "")
        # "1/8 финала": the noun of a round, whose fraction has the case of the sentence.
        self.rounds = more.get("rounds", "")
        # What a quote right after a number is, 32", and the form after a fraction: 3/4".
        self.inch: dict = more.get("inch", {})
        # Words that make "16.02" after them a time whatever its minutes, and labels: "Начало: 18.30".
        self.clock_at_dot = more.get("clock_at_dot", [])
        self.clock_labels = more.get("clock_labels", "")
        # What signs between two numbers are called: "x" in "30 x 40", "+" in "1+1", "/" in "294/20".
        self.between = more.get("between", {})
        # Russian "2000х1500" is "две тысячи на тысячу пятьсот": the case of the numbers after such a word.
        self.between_case = more.get("between_case", {})
        # "#5", "9/10" and "LibreOffice 5.2" where decimals have a comma.
        self.number_word, self.out_of = more.get("number_word", ""), more.get("out_of", "")
        self.point = more.get("point", "")
        # "300 zł/m-c", "5 l/min": what stands after the slash -> how it is said with the word for "per".
        self.per = more.get("per", {})
        # What is said for the slash of "330 kcal/100 g", and for "±".
        self.per_hundred = more.get("per_hundred", "")
        self.plus_minus = more.get("plus_minus", "")
        # Words before a mark such as "4/6": "Ocena: 4/6" is four out of six.
        self.rated = more.get("rated", "")
        self.per_money = self.per | more.get("per_money", {})
        self.thousands_case = more.get("thousands_case", "")
        # Zero, and in Russian and Ukrainian a round thousand, has its noun in one form in every case: "при нуле
        # градусов", "к двум тысячам рублей". The models learnt with nouns that bend, so `settled` puts the form in
        # after the pick.
        self.zero_noun = more.get("zero_noun", "")
        # English says a telephone number digit by digit, others in the groups it is written in.
        self.phone_digits = more.get("phone_digits", False)
        self.phone_plus = more.get("phone_plus", "")
        # Data of everyday.py: days of the week, sums and short forms that are read before dates and times.
        self.everyday: dict = more.get("everyday", {})
        # The rules.py of Hindi reads telephones and codes itself.
        self.own_phones = more.get("own_phones", False)
        self.round_noun = more.get("round_noun", "")
        # Czech years stay as they are in every case: "v roce tisíc devět set devadesát dva". The words before them.
        self.plain_years = {*more.get("plain_years", [])}
        # "Jeden" at the end of such a year and of a lone number is "jedna".
        self.plain_one = more.get("plain_one", [])
        # "60,-" is a price in this money.
        self.dash_money = more.get("dash_money", "")
        # The first part of one word with a number: "16-letni" is "szesnastoletni".
        self.joined = {int(number): word for number, word in more.get("joined", {}).items()}
        # Czech: "tři celé pět", "pět celých dvacet". The word by the whole part, "" for all that are not named.
        self.decimal_words = more.get("decimal_words", {})
        # German says "eins Komma fünf" whatever follows.
        self.decimals_first = more.get("decimals_first", False)
        # Words before a number whose full stop is said, although decimals have a comma: "версия 5.0".
        self.point_after = re.compile(more["point_after"]) if more.get("point_after") else None
        # Italian "cinquantacinque" loses its last letter before "enne".
        self.drops_vowel = more.get("drops_vowel", "")
        self.clock_units = set(more.get("clock_units", []))
        # German writes "der Dritte" with a capital letter, which is not a ruler's number.
        self.capital_rulers = more.get("capital_rulers", "roman_ordinals_to" not in more)
        # Czech and German write an ordinal with a full stop, Polish also without one ("5 maja"). "one": only 1 may be
        # an ordinal without an ending, as in "1 janvier".
        # "none": never, not even 1.
        self.bare_ordinals = more.get("bare_ordinals", True)
        self.roman_before = {word.lower() for word in more.get("roman_before", [])}
        # The gender of what people write right after the digits of an ordinal: "3ª", "1er", "2e".
        self.endings: dict[str, str] = more.get("endings", {})
        # Indonesian says each number in one way, so its rules and tables read everything.
        self.needs_model = more.get("needs_model", True)
        # Russian endings that also belong to a count: "5-ти", "2-х".
        self.count_endings = set(more.get("count_endings", []))
        # Letters that people write for others in a feminine ordinal: Ukrainian "10-ю" is "десятою" and also "десяту".
        self.loose_endings: dict[str, str] = more.get("loose_endings", {})
        # Russian has no letters that look like these, so "I" is a number without a word that tells it.
        self.roman_alone = more.get("roman_alone", False)
        self.roman_articles = set(more.get("roman_articles", []))
        self.roman_short = more.get("roman_short", {})
        self.number_short = more.get("number_short", {})
        self.roman_after = more.get("roman_after", {})
        self.roman_suffix = more.get("roman_suffix", {})
        # Number -> its endings, "" for all numbers: "Ier", "IInd" and "Ve", but "Vers" and "Indes" are words.
        self.roman_endings = more.get("roman_endings", {})
        # Scanned French and Italian texts have "II est" for "Il est".
        self.not_second = more.get("not_second", "")
        # "3-quarts" is "trois-quarts", but Slavic and German words grow together.
        self.keeps_hyphen = more.get("keeps_hyphen", False)
        self.roman_ordinals_to = more.get("roman_ordinals_to", 0)
        self.rulers = {name: gender for gender, names in more.get("rulers", {}).items() for name in names}
        self.whole_decimals = more.get("whole_decimals", False)
        # "20,000" is twenty thousand: "zeros" when only ",000" groups thousands, "all" for any three digits.
        self.comma_groups = more.get("comma_groups", "")
        # Whether a number with decimals takes the plural of its noun, whatever its whole part.
        self.decimals_plural = more.get("decimals_plural", False)
        self.million_join = more.get("million_join", {})
        self.big_words = more.get("big_words", [])
        # "3,50 €" is "trois euros cinquante": what stands between the euros and the cents, and after them.
        self.cents = more.get("cents", {})
        self.elision = more.get("elision", False)
        # Italian: "un'ora", but "una casa".
        self.elided = more.get("elided", "\n")
        # Differences between spellings that do not matter when words are looked up: "vingt et un", "dezasseis".
        self.folds = more.get("fold", {})
        self.variants = more.get("variants", {})
        self.equal = {re.compile(a): b for a, b in more.get("same", {}).items()}
        self.minus = more.get("minus", "−")
        # What "&" is by the word after it, "" for any other word: Russian "энд" in "H&M", but "и" in "Том & Джерри".
        self.ampersand = [(re.compile(what), word) for what, word in more.get("ampersand", {}).items()]
        # "3. května": a full stop after the digits marks an ordinal.
        self.mark = more.get("ordinal_mark", "")
        self.groups = more.get("groups", " \u00a0")
        # [what, with what]: short forms that always read the same way, such as "1/2" or "24/7".
        self.patterns = [(re.compile(what), by) for what, by in more.get("patterns", [])]
        # Short forms of money that stand before the number and end in a letter: "Rp 5.000".
        self.signs = more.get("signs", [])
        self.signs_after = more.get("signs_after", [])
        # "$5m" is five million dollars, but "5 m" is five meters.
        self.money_scales = more.get("money_scales", {})
        # "2-3 hari" is "dua sampai tiga hari", but "menang 3-1" is a score.
        self.range_word = more.get("range_word", "")
        # The word before the first end may ask for another one: "entre 15-20" is "entre quince y veinte".
        self.range_by = more.get("range_by", {})
        # French "saison 2017-2018" is one season, said without the range word.
        self.seasons = more.get("seasons", False)
        # The names of the books of the Bible, whose chapter and verse are no decimal and no time: "Lc 18,8".
        self.books = more.get("books", [])
        # Whether "8. HK" at the start of a line may be an ordinal, left to the model.
        self.list_ordinals = more.get("list_ordinals", False)
        # Polish "dwanaście do piętnastu lat": the case of the end after the range word.
        self.range_case = more.get("range_case", "")
        # Russian "от двенадцати до двадцати четырёх": the word said before the first end, which takes that case too,
        # and the words after which it is said already ("с 9-18").
        self.range_from = more.get("range_from", [])
        # What may follow an end that is not above the first: "Showing 1-1 of 1", "12-1 PT".
        self.spans = more.get("spans", "")
        self.scores = {*more.get("scores", [])}
        self.scored = {*more.get("scored", [])}
        # "Ke-5" is an ordinal and "90-an" the nineties.
        self.ordinal_prefix = more.get("ordinal_prefix", "")
        self.own_endings = {*more.get("own_endings", [])}
        # "May 5" is "May fifth" and "5 May" is "the fifth of May".
        self.month_days = more.get("month_days", False)
        self.ruler_article = more.get("ruler_article", "")
        # "I" after a name is a number, unless one of these words follows.
        self.not_after_one = {*more.get("not_after_one", [])}
        self.capitals = more.get("capitals", {})
        # Writers say "one hundred and five" as well; the program always says "one hundred five".
        self.heard = {re.compile(what): by for what, by in more.get("heard", {}).items()}
        self.heard_tables = more.get("heard_tables", [])
        self.letters = re.compile(more["foreign_letters"]) if more.get("foreign_letters") else None
        self.scales = cldr["scales"] | more.get("scales", {})
        for scale in more.get("not_scales", []):
            self.scales.pop(scale, None)
        # Polish says "dwa tysiące dziewiętnastego roku" for "2019-04-29" too, so its shape ends with "r.".
        self.months, self.date, self.decimal = cldr["months"], more.get("date", cldr["date"]), cldr["decimal"]
        # "3 дек", "25 lis": the short names of the months, as lists in the order of the months.
        self.month_abbr = more.get("month_abbr", [])
        # Short names that are no words, so a day before them is a date even alone: Italian "14 dic", but not "5 mar".
        self.month_abbr_alone = {*more.get("month_abbr_alone", [])}
        # Italian also writes a time with a comma after a word of the clock: "alle ore 10,30".
        self.clock_comma = more.get("clock_comma", False)
        # A line of a programme that starts with a time: "18.45 Concerto".
        self.line_times = more.get("line_times", False)
        # Words that make "8:06" after a word of "hms" minutes and seconds ("Durée de la vidéo: 8:06"); with the key,
        # a first part above 24 is always minutes: "Durata 47:17".
        self.hms_minutes = self._words(more.get("hms_minutes"))
        self.cyrillic = "а" <= self.months[0][0].lower() <= "ґ"
        self.tables = {name: self._about(name) for name in self.rules if re.match(r"%spellout-(card|ord)inal", name)}
        # Russian CLDR repeats the prepositional case under two more names, for which units have no forms.
        self.tables = {n: about for n, about in self.tables.items() if about[2] not in more.get("skip_cases", [])}
        # The cases that may follow a word before the number: "к 2006 году" is a dative, "в 2006 году" is not.
        self.case_after = more.get("case_after", {})
        # Words that take one case and no other, so that the code picks it: "при 20 °C", "к 5 кг", "купи 2 кг".
        self.one_case = {word: case for case, words in more.get("one_case", {}).items() for word in words}
        # A finished phrase before a price or a way that no preposition governs: "для дорослих 160 грн".
        self.phrase = re.compile(more["phrase"]) if "phrase" in more else None
        # Word -> the case of a date after it, "" for any other word: "14 октября" is "четырнадцатого", "на 14 октября"
        # is "четырнадцатое". None: the sentence decides.
        self.date_cases = more.get("date_cases", {})
        # "На четырнадцатое октября" is neuter, "na czternasty października" is masculine.
        self.date_gender = more.get("date_gender", "neuter")
        # "Сегодня 14 октября." names the day.
        self.date_names = set(more.get("date_names", []))
        # "Завтра будет 31 августа." names the day too, but "Встреча будет 31 августа" says when.
        self.day_named = re.compile(more["day_named"]) if more.get("day_named") else None
        self.date_noun = more.get("date_noun", "")
        # "Выборов 1976, 1980 и 1984 годов": the word after a list of years gives the case of all of them.
        self.year_lists = more.get("year_lists", {})
        # After these words a number above a thousand is a year without its noun, elsewhere it counts the next word.
        self.counts_next = re.compile(more["counts_next"]) if more.get("counts_next") else None
        # What a number only names, so that it stays as it is: "стаття 332", and a house after the name of its street.
        self.numbered, self.streets = more.get("numbered", ""), more.get("streets", "")
        # Where nothing asks for a case ("Boże Ciało 2021", "Opinie (0)", "3. Akceptacja") the plain number is said.
        self.plain_alone = more.get("plain_alone", False)
        # "2.1" may be a section, "два один", where decimals have a comma.
        self.sections = more.get("sections", False)
        # Only a heading is a section: "3.1 Materiały" starts its line, and a capital follows.
        self.headings = more.get("headings", False)
        # Words whose year is a genitive as well: "летом 1986".
        self.year_after = more.get("year_after", [])
        self.before_year = {*self.year_after, *self.months} if more.get("year_by_rule") else set()
        # Words before a range that make its ends years: Russian "в 1900-2000 г." is no weight.
        self.years_before = {*more.get("years_before", [])}
        # Words that tell the gender of the noun after them: "las", "los".
        self.articles = more.get("articles", {})
        # German says 1991 as "neunzehnhunderteinundneunzig", a form of its own.
        self.year_table = ""
        # Words before a year that has one form: "en 2001" is always "dos mil uno", whatever follows.
        self.year_before = set(more.get("year_before", []))
        if (years := more.get("year_table")) in self.rules:
            self.tables.setdefault(years, (False, "", "", False))
            self.year_table = years
        # English says the year 1995 and 1995 people in two ways. Elsewhere and with a unit it is a count.
        self.year_span = more.get("year_span", [])
        # Spanish has "uno" for a lone number and for years, besides "un" and "una".
        self.more_tables = set(more.get("more_tables", []))
        self.tables |= dict.fromkeys(more.get("more_tables", []), (False, "", "", False))
        self.prefix = "%%prefixconjoined" if "%%prefixconjoined" in self.rules else ""
        self.first = more.get("first_table", next(iter(self.tables)))
        # The masculine count, as it stands before "million".
        self.counting = next(
            (n for n, about in self.tables.items() if about[:3] == (False, "masculine", "")), self.first
        )
        self.units = cldr["units"] | {name: self._unit(unit) for name, unit in more.get("units", {}).items()}
        # Forms people write in place of CLDR's: Russian "сто граммов", not "сто грамм".
        for name, forms in more.get("unit_forms", {}).items():
            self.units[name]["forms"] |= forms
        self.units |= units.built(code, self.units)
        # The first words of the units written out: "6.99 euro" measures, so its full stop is a decimal.
        self.unit_words = {
            form.split()[0].lower() for unit in self.units.values() for form in unit["forms"].values() if form.split()
        }
        # "Ran 5 km" is "five kilometers", "a 5 km run" is "a five kilometer run".
        self.before_nouns = "%spellout-cardinal-attributive" if more.get("before_nouns") else ""
        if self.before_nouns:
            self.rules[self.before_nouns] = self.rules[self.first]
            self.tables[self.before_nouns] = (False, "", "attributive", False)
            for unit in self.units.values():
                unit["forms"]["other|attributive"] = unit["forms"].get("one|", unit["forms"]["other|"])
        genders = more.get("unit_genders", {})
        for name, unit in self.units.items():
            unit["gender"] = unit["gender"] or genders.get(name) or more.get("default_gender", "")
            if self.corrections:
                unit["forms"] = {count: self.tidy(form) for count, form in unit["forms"].items()}
        hour = self.units.get("duration-hour", {}).get("gender", "")
        plain = [name for name, (ordinal, gender, case, _) in self.tables.items() if not ordinal and not case]
        # Czech "21 let" is "dvacet jedna let" and "52 minut" is "padesát dva minut": how the last word of a compound
        # number changes before the plural.
        self.compound_last = more.get("compound_last", {})
        # What is said for ":00" where the time has no form of its own, and what must not follow it.
        self.full_hour = more.get("full_hour", {})
        self.clock_table = more.get("clock_table") or next((n for n in plain if self.tables[n][1] == hour), self.first)
        self.short = Shorts()
        for name, unit in self.units.items():
            for short in unit["short"]:
                self.short.setdefault(short.rstrip("."), []).append(name)
        for name in more.get("units", {}):
            for short in self.units[name]["short"]:
                self.short[short] = [name]
        for short, names in units.written(code, self.units).items():
            self.short.setdefault(short, names)
        self.short |= more.get("short", {})
        # Only these may be a year or something else by the number: German "J" is a year and almost never a joule.
        self.year_or_else = {short for short, names in more.get("short", {}).items() if len(names) > 1}
        for short in ["", *more.get("not_short", [])]:
            self.short.pop(short.rstrip("."), None)
        # "ha" is hectares in "5 ha de tierra" and a verb in "en 2020 ha subido": what must follow the short form.
        self.short_if = {short: re.compile(rule) for short, rule in more.get("short_if", {}).items()}
        self._fold_shorts({short.rstrip(".") for short in more.get("not_short", [])})
        # CLDR has only "kWh/100 km" for that unit in most languages: its parts are read apart.
        for short in [short for short, names in self.short.items() if self._unsaid(names[0])]:
            del self.short[short]
        # Caches belong to the object; processes that read text make millions of calls.
        self.say = lru_cache(200_000)(self._say)
        self.options = lru_cache(300_000)(self._options)
        self._write = lru_cache(400_000)(self._write_once)
        for unit in self.units.values():
            # CLDR writes "Liter pro 100 Kilometer".
            unit["forms"] = {
                count: re.sub(r"\d+", lambda m: self.unbent(int(m[0]), ""), form)
                for count, form in unit["forms"].items()
            }

    def _unsaid(self, unit: str) -> bool:
        """Whether CLDR leaves a part of the unit short: "kilowatogodzina na 100 km"."""
        return any(re.search(r"/|(?<!\w)km(?!\w)", form) for form in self.units[unit]["forms"].values())

    def _fold_shorts(self, refused: set[str]) -> None:
        """Short forms in another case: "Ghz", "LBS", "Kcal", and "KW" for "kW".

        Only where every short form of that spelling names the same unit, so "mm" and "Mm" stay apart. Two letters are
        too often a word or a name ("Pa", "In", "MI"): of them only the capitals of "kW" or "dB" are taken.
        """
        units: dict[str, set[tuple[str, ...]]] = {}
        for short, names in self.short.items():
            units.setdefault(short.casefold(), set()).add(tuple(names))
        for short, names in list(self.short.items()):
            letters = sum(letter.isalpha() for letter in short)
            if letters < 2 or len(units[short.casefold()]) > 1:
                continue
            variants = {short.upper()} if letters == 2 and short[0].islower() and not short.islower() else set()
            if letters > 2:
                variants |= {short.lower(), short.upper(), short[0].upper() + short[1:].lower()}
            for variant in variants - {short} - refused:
                if variant not in self.short:
                    self.short[variant] = names
                    if short in self.short_if:
                        self.short_if[variant] = self.short_if[short]
                    if short in self.year_or_else:
                        self.year_or_else.add(variant)

    @staticmethod
    def _words(words: list[str] | None) -> re.Pattern[str] | None:
        return re.compile(rf"(?<!\w)(?:{'|'.join(words)})(?!\w)", re.IGNORECASE) if words else None

    @staticmethod
    def _about(table: str) -> tuple[bool, str, str, bool]:
        """Whether it is ordinal, its gender, its case and whether it is for living things."""
        kind, *rest = table.removeprefix("%spellout-").split("-")
        gender = next((t for t in rest if t in GENDERS), "")
        # Number, people and the article are not cases: "-feminine-plural", "-personal", "-definite".
        case = next(
            (t for t in rest if t not in GENDERS and t not in {"animate", "plural", "personal", "definite"}), ""
        )
        return kind == "ordinal", gender, case, "animate" in rest or "personal" in rest

    @staticmethod
    def _unit(unit: dict) -> dict:
        """A unit from additions.json: "count|case" -> form as in CLDR, or all cases in singular, then in plural."""
        if isinstance(unit["forms"], dict):
            return unit
        cases, forms, out = unit["cases"], unit["forms"], {}
        plural = forms[len(cases) :]
        for i, case in enumerate(cases):
            direct = case in {"", "accusative"}
            out[f"one|{case}"] = forms[i]
            out[f"few|{case}"] = plural[0] if direct else plural[i]
            out[f"many|{case}"] = plural[1] if direct else plural[i]
            out[f"other|{case}"] = forms[1]
        return {"gender": unit["gender"], "short": unit["short"], "forms": out}

    def plural(self, number: int, decimals: str = "") -> str:
        if self.decimals_plural and decimals.strip("0"):
            # Portuguese CLDR calls 1,5 "one", but people say "um vírgula cinco quilômetros".
            return "other"
        # A half stands for any fraction: CLDR's ranges hold whole numbers only.
        values = {
            "n": number + 0.5 * bool(decimals.strip("0")),
            "i": number,
            "v": len(decimals),
            "w": len(decimals.rstrip("0")),
            "f": int(decimals or 0),
        }
        values |= {"t": int(decimals.rstrip("0") or 0), "e": 0, "c": 0}
        for count, rule in self.plurals.items():
            for conditions in rule:
                for name, modulo, equal, ranges in conditions:
                    value = values[name] % modulo if modulo else values[name]
                    if any(a <= value <= b and value == int(value) for a, b in ranges) != equal:
                        break
                else:
                    return count
        return "other"

    def _plural_text(self, forms: str, number: int) -> str:
        texts = dict(re.findall(r"(\w+)\{([^}]*)\}", forms))
        return texts.get(self.plural(number), texts.get("other", ""))

    def _write_once(self, table: str, number: int, depth: int = 0) -> str | None:
        """Apply CLDR's number rules: https://unicode.org/reports/tr35/tr35-numbers.html#Rule-Based_Number_Formatting."""
        rule = next((r for r in reversed(self.rules[table]["int"]) if r[0] <= number), None)
        if not rule or depth > 30:
            return None
        first, divisor, body = rule
        whole, rest = divmod(number, divisor) if first else (number, 0)
        out, optional, hidden = [], 0, False
        for part in PART.finditer(body):
            text = part.group()
            if text == "[":
                optional, hidden = optional + 1, rest == 0
                continue
            if text == "|" and optional:
                hidden = not hidden if rest == 0 else True
                continue
            if text == "]":
                optional, hidden = max(0, optional - 1), False
                continue
            if hidden:
                continue
            said: str | None = text
            if part.group(1):
                said = self._plural_text(part.group(2), whole if first else number)
            else:
                for group, value in ((3, whole), (4, rest), (6, number)):
                    if (name := part.group(group)) is not None:
                        name = name or table
                        said = self._write(name, value, depth + 1) if name in self.rules else None
            if said is None:
                return None
            out.append(said)
        return "".join(out)

    def _write_decimal(self, table: str, number: int, decimals: str, depth: int = 0) -> str | None:
        body = self.rules[table].get("dec")
        if body is None:
            rule = next((r for r in self.rules[table]["int"] if r[0] == 0), None)
            other = rule and re.fullmatch(r"=(%[\w%-]+)=", rule[2])
            return self._write_decimal(other[1], number, decimals, depth + 1) if other and depth < 5 else None
        out, hidden = [], False
        for part in PART.finditer(body):
            said: str | None = part.group()
            if said in {"[", "]"}:
                # "[две целых ]пять десятых": the whole part goes when it is zero.
                hidden = said == "[" and number == 0 and not self.zero_whole
                continue
            if hidden:
                continue
            if part.group(1):
                said = self._plural_text(part.group(2), number)
            elif part.group(3) is not None:
                said = self._write(part.group(3) or table, number)
            elif part.group(4) is not None:
                said = self._fraction(part.group(4) or table, decimals)
            elif (other := part.group(6)) is not None:
                known = other in self.rules and depth < 5
                said = self._write_decimal(other, number, decimals, depth + 1) if known else None
            if said is None:
                return None
            out.append(said)
        return "".join(out)

    def _fraction(self, table: str, decimals: str) -> str | None:
        if not table.startswith("%%") and self.whole_decimals:
            # "Duas vírgula dois horas": only the whole part takes the gender of the noun.
            rest, plain = decimals.lstrip("0"), self.first
            said = [self._write(plain, 0)] * (len(decimals) - len(rest))
            if rest:
                said.append(self._write(plain, int(rest)))
            return " ".join(d for d in said if d) if all(said) else None
        if not table.startswith("%%"):
            digits = [self._write(table, int(d)) for d in decimals]
            return " ".join(d for d in digits if d) if all(digits) else None
        rule = next((r for r in self.rules[table]["int"] if r[0] == 10 ** len(decimals)), None)
        if not rule:
            return None
        value, out = int(decimals), []
        for part in PART.finditer(rule[2]):
            if part.group(1):
                out.append(self._plural_text(part.group(2), value))
            elif part.group(3) is not None:
                if part.group(3) not in self.rules:
                    # CLDR ends with "<0<": it has no words for such a long fraction.
                    return None
                out.append(self._write(part.group(3), value) or "")
            else:
                out.append(part.group())
        said = "".join(out)
        if said == self._write(self.first, value):
            # Polish reads the digits as a number of its own, and "01" keeps its zero.
            zeros = len(decimals) - len(decimals.lstrip("0"))
            said = " ".join([self._write(self.first, 0) or ""] * zeros + [said])
        return said

    def tidy(self, text: str) -> str:
        text = clean(text)
        for wrong, right in self.corrections.items():
            text = text.replace(wrong, right)
        return text

    def capital(self, text: str) -> str:
        return self.capitals.get(text[:1], text[:1].upper()) + text[1:]

    def spelled(self, text: str) -> str:
        """The words of a writer as the program says them."""
        for what, by in self.heard.items():
            text = what.sub(by, text)
        return text

    def fold(self, text: str) -> str:
        """Lower case and one spelling, letter for letter, so that places in the text stay the same."""
        text = text.lower()
        for one, other in self.folds.items():
            text = text.replace(one, other)
        return " ".join(self.variants.get(word, word) for word in text.split(" ")) if self.variants else text

    def plain(self, text: str) -> str:
        """Without case, punctuation and differences that are equally right, to compare two texts."""
        text = re.sub(r"\s+", " ", re.sub(r"[^\w' ]+", " ", self.fold(clean(text)))).strip()
        for pattern, one in self.equal.items():
            text = pattern.sub(one, text)
        return text

    def _say(self, table: str, number: int, decimals: str = "") -> str | None:
        if decimals and self.decimals_first:
            table = self.first
        if decimals and self.decimal_words:
            text = self._decimal_by_count(number, decimals)
        else:
            text = self._write_decimal(table, number, decimals) if decimals else self._write(table, number)
        return None if text is None or re.search(r"\d", text) else self.tidy(text)

    def unbent(self, number: int, decimals: str = "") -> str:
        """A number that bends to no noun: a year, the minutes, a part of "1+1"."""
        said = self.say(self.first, number, decimals)
        if not said:
            # Digits are better than a number without its decimals.
            return f"{number}{self.decimal}{decimals}" if decimals else str(number)
        one = self.plain_one
        return said.removesuffix(one[0]) + one[1] if one and said.endswith(one[0]) else said

    def _decimal_by_count(self, number: int, decimals: str) -> str:
        """Czech: "jedna celá osm", "tři celé pět", "osmdesát dva celých sedmdesát šest", "dvě stě jedna celá pět"."""
        feminine = next(name for name, about in self.tables.items() if about[:3] == (False, "feminine", ""))
        # "Dvě stě jedna celá": past a hundred the word goes with a last "jedna" to "čtyři" that stands alone.
        agrees = number % 100 if number > 100 and 0 < number % 100 < 5 else number
        whole = self._write(feminine if agrees in {1, 2} else self.first, number)
        # Tenths and hundredths are feminine: "celých dvě", "celá padesát jedna". Longer decimals are said digit by
        # digit, as in "50.1150228".
        if len(decimals) > 3:
            parts = [self.unbent(int(digit)) for digit in decimals]
        else:
            zeros = len(decimals) - len(decimals.lstrip("0"))
            parts = [self._write(feminine, 0)] * zeros
            parts += [self._write(feminine, int(decimals))] if decimals.strip("0") else []
        if whole and agrees == number:
            whole = self.compound(whole, number, "other", "")
        return " ".join(
            [whole or "", self.decimal_words.get(str(agrees), self.decimal_words[""]), *(p or "" for p in parts)]
        )

    def compound(self, said: str, number: int, count: str, case: str) -> str:
        head, _, last = said.rpartition(" ")
        if count != "other" or number <= 20 or case not in {"", "accusative"} or not head:
            return said
        return f"{head} {self.compound_last.get(last, last)}"

    def unit(self, name: str, count: str, case: str) -> str | None:
        forms = self.units[name]["forms"]
        keys = (f"{count}|{case}", f"{count}|", f"other|{case}", "other|")
        return next((forms[key] for key in keys if key in forms), None)

    def unit_of(self, short: str, number: int, *, roman: bool = False, is_round_range: bool = False) -> str:
        """The unit of a short form: Russian "г." is a year after 2014 and grams after 250 and in "1500-2000 г."."""
        names = self.short[short]
        if roman and "duration-century" in names:
            return "duration-century"
        year = names[0] != "duration-year" or (1000 <= number <= 2100 and not is_round_range)
        return names[0] if year or short not in self.year_or_else else names[1]

    def ordinal(self, number: int, gender: str, case: str) -> str:
        tables = (name for name, about in self.tables.items() if about[:3] == (True, gender, case))
        return next((said for table in tables if (said := self.say(table, number))), "")

    def offer(self, forms: list[str]) -> Key:
        """A place whose forms the model chooses from, as it chooses the case of "ул."."""
        name = "#" + "|".join(forms)
        self.words.setdefault(name, {"short": [], "where": "said", "forms": forms})
        return ("w", name)

    def part_forms(self, top: int, bottom: int) -> list[str]:
        """A part such as 1/8 in every case: "одна восьмая", "одной восьмой", "одну восьмую"."""
        forms = set()
        for name, (ordinal, gender, case, _) in self.tables.items():
            if ordinal or gender != "feminine":
                continue
            part = next((n for n, about in self.tables.items() if about[:3] == (True, "feminine", case)), "")
            count, last = self.say(name, top), part and self.say(part, bottom)
            if count and last:
                forms.add(f"{count} {last}")
        return sorted(forms)

    def ordinal_of_word(self, name: str, form: str, number: int) -> str:
        """The number of "статті 26" is "двадцять шостої": it has the case and gender of the word before it."""
        about = self.words[name]["ordinal"]
        forms = self.words[name]["forms"]
        return self.ordinal(number, about["gender"], about["cases"][forms.index(form)]) if form in forms else ""

    def ends_roman(self, number: int, suffix: str) -> bool:
        """Whether these letters may follow a Roman number."""
        return suffix in self.roman_endings.get(str(number), ()) or suffix in self.roman_endings.get("", ())

    def fits(self, ending: str, said: str, table: str) -> bool:
        """Whether people write this ending after the digits of this number."""
        ordinal, gender, *_ = self.tables[table]
        if ending in self.endings:
            letters = ending.strip(".")
            return ordinal and self.endings[ending] in {"", gender} and (letters in "ºª°" or said.endswith(letters))
        if (
            ordinal
            and gender == "feminine"
            and ending in self.loose_endings
            and said.endswith(self.loose_endings[ending])
        ):
            return True
        return (ordinal or ending in self.count_endings) and said.endswith(ending)

    def _options(self, number: int, decimals: str = "", unit: str = "", ending: str = "") -> dict[str, frozenset[str]]:
        """Every way to say it -> the tables that say it so."""
        out: dict[str, set[str]] = {}
        for table, (ordinal, gender, case, living) in self.tables.items():
            # Nobody says "the twentieth hryvnia": units of additions.json are mostly money.
            if (ordinal and (decimals or ending == "#" or unit.startswith("x-"))) or (ending == "o" and not ordinal):
                continue
            # Ukrainian says "до нульової години", but no Czech, Pole or German says "the zeroth".
            if ordinal and not number and not ending and self.mark:
                continue
            if decimals and gender == "plural" and table.replace("-plural", "-feminine") in self.tables:
                # "Три запятая пять" is in CLDR's tables, but people say "три целых пять десятых".
                continue
            if self.year_span and table == self.year_table:
                first, last = self.year_span
                if unit or decimals or not first <= number <= last:
                    continue
            said = self.say(table, number, decimals)
            if not said or (ending not in {"", "o", ".", "#", "§"} and not self.fits(ending, said, table)):
                continue
            if ending == "." and not ordinal:
                if unit or decimals:
                    continue
                # The full stop ends the sentence: "Es waren 3. Dann" is "drei.".
                said += "."
            if unit:
                own = self.units[unit]["gender"]
                # Czech and Polish CLDR call a masculine thing "inanimate".
                own = "masculine" if own == "inanimate" else own
                if living or (gender not in {"", own} and not (ordinal and gender == "plural")):
                    continue
                forms = self.units[unit]["forms"]
                # "Veintiuno por ciento", but never "veintiuno kilómetros".
                if table in self.more_tables and not decimals and forms.get("one|") != forms.get("other|"):
                    continue
                count = self.plural(number, decimals)
                if self.compound_last and not decimals and number > 100 and 1 < number % 100 < 5:
                    # Czech "sto dvě koruny", but "dvacet dva korun".
                    count = "few"
                if ordinal:
                    count = "few" if gender == "plural" or "plural" in table else "one"
                noun = self.unit(unit, count, case)
                if self.thousands_case and not ordinal and not decimals and number >= 1000 and not number % 1000:
                    noun = self.unit(unit, "many", self.thousands_case)
                said = self.compound(said, number, count, case)
                if noun and not ordinal and number and not number % 10**6:
                    noun = self.after_million(noun)
                if noun and said.endswith(self.elided) and noun[0] in "aeiou":
                    said, noun = said[:-1] + "'" + noun, ""
                if noun and "{}" in noun:
                    said = noun.replace("{}", said)
                else:
                    said = f"{said} {noun}".strip() if noun or "'" in said else ""
            if said:
                out.setdefault(said, set()).add(table)
        if ending == "§":
            out.setdefault(self.section(number, decimals), set()).add(self.counting)
        if not out and ending in self.endings:
            # "2nd" is "deuxième": the letters differ, the number is still an ordinal.
            return self.options(number, decimals, unit, "o")
        return {said: frozenset(tables) for said, tables in sorted(out.items())}

    def settled(self, key: Key, said: str) -> str:
        """A picked option with the noun that zero or a round thousand has: "нуле градусах" is "нуле градусов"."""
        number, decimals, unit, _ = key
        form = self.zero_noun if not number else self.round_noun if not number % 1000 else ""
        if not form or not unit or decimals:
            return said
        for table in self.options(*key).get(said, ()):
            ordinal, _, case, _ = self.tables[table]
            noun = self.unit(unit, self.plural(number), case)
            if not ordinal and noun and said.endswith(f" {noun}"):
                return said.removesuffix(noun) + (self.unit(unit, *form.split("|")) or noun)
        return said

    def section(self, number: int, decimals: str) -> str:
        """The number of a section: "2.1" is "два один", and "2.05" has its zero."""
        zeros = [0] * (len(decimals) - len(decimals.lstrip("0")))
        digits = [number, *zeros, *([int(decimals)] if decimals.strip("0") else [])]
        return " ".join(self.say(self.counting, part) or "" for part in digits)

    def after_million(self, noun: str) -> str:
        """The noun after a round million: "un millón de euros", "un million d'euros"."""
        vowel = "vowel" in self.million_join and noun[:1].lower() in {*"aeiouhéèêàâîôû"}
        return self.million_join.get("vowel" if vowel else "", "") + noun

    def choices(self, key: Key) -> list[str]:
        """The texts the model chooses from at one place."""
        if key[0] == "w":
            return sorted(set(self.words[key[1]]["forms"]))
        options = self.options(*key)
        if self.bare_ordinals == "none" and not key[3]:
            return [said for said, tables in options.items() if not all(self.tables[name][0] for name in tables)]
        if self.bare_ordinals != "one":
            return list(options)
        number, _, unit, ending = key
        if not ending and (number != 1 or unit):
            options = {s: t for s, t in options.items() if not all(self.tables[n][0] for n in t)} or options
        elif ending and unit:
            options = {s: t for s, t in options.items() if not all("plural" in n for n in t)} or options
        return list(options)
