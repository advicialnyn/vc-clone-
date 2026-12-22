"""Hindi: ordinals such as "5वीं", years in hundreds and the time with "बजे"."""

import re

from mimvox_normalizer import rules
from mimvox_normalizer.rules import Found, ahead
from mimvox_normalizer.written import chapter

# The first ordinals have words of their own; the ending tells which form it is.
FIRST = {
    1: ("पहला", "पहले", "पहली"),
    2: ("दूसरा", "दूसरे", "दूसरी"),
    3: ("तीसरा", "तीसरे", "तीसरी"),
    4: ("चौथा", "चौथे", "चौथी"),
    6: ("छठा", "छठे", "छठी"),
}
ORDINAL = re.compile(
    r"(?<![\w.,/])(?P<digits>\d{1,4})(?: ?-? ?(?P<nasal>व(?:ां|ाँ|ें|ीं|ीँ))|-?(?P<plain>(?:व|ल|र|थ|ठ)[ाीे]))"
    r"(?![\w\u0900-\u097f])"
)
TIME = re.compile(
    r"(?<![\w.,:])(?P<hour>[01]?\d|2[0-3]|24(?=:00))(?::(?P<minute>[0-5]\d)(?::(?P<second>[0-5]\d))?(?![\d:])"
    r"|[.](?P<dotted>[0-5]\d)(?:(?= ?बजे)|(?P<loose>(?![\d.,]))))"
    r"(?: ?बजे| ?(?P<half>[AaPp])\.?[Mm](?:\.|(?!\w)))?"
)
PHONE = re.compile(
    r"(?<![\w.,-])(?:[6-9]\d{9}|[6-9]\d{4}[ -]\d{5}|0\d{2,4}[ -]\d{6,8}|1800(?:[ -]\d{3,4}){2})"
    r"(?![\w-]|[.,]\d)"
)
# The program has put commas into a number of other countries' form before: "+91, 98765, 43210".
# A verb right after the time: "5.20 बजे हुआ" is "पाँच बजकर बीस मिनट पर हुआ".
AT = re.compile(r" (?!(?:पर|से|तक|के|की|का|को|और|या|भी|ही|में)(?![\u0900-\u097f]))[\u0900-\u097f]")
DAY_PART = re.compile(r"(?:सुबह|शाम|दोपहर|रात|सवेरे|तड़के)(?: (?:करीब|लगभग|के|को))? ?$")
ABROAD = re.compile(r"(?<!\w)\+(?:(91)(?:[ ,-]{0,2}\d){10}|\d{1,3}(?:, \d{2,5}){2,5}|\d{9,14})(?!\w)")
# The code of a post office: "पिन 302006".
PIN = re.compile(r"(?i)(?<=पिन |पिन:|कोड |कोड:|pin )[ -]*(\d{6})(?!\d)")
# An English ending: "Class 12th".
ENGLISH = re.compile(r"(?<![\w.,/])(?P<digits>\d{1,3})(?:st|nd|rd|th)(?!\w)")
SCHOOL = re.compile(r"(?i)CBSE|\bboard\b|बोर्ड|पास(?![\u0900-\u097f])|\bITI\b|\bpass\b|परीक्षा|रिजल्ट")
# "9th month में" is "नौवें", "9th month" alone "नौवाँ".
OBLIQUE = re.compile(r"(?: [^\s,।|]+){0,3}? (?:का|की|के|को|में|से|पर|ने|तक)(?![\w\u0900-\u097f])")
CLASS = re.compile(r"(?i)(?:class|क्लास|कक्षा|सदी) ?$")


MONTHS = {"jan": "जनवरी", "feb": "फ़रवरी", "mar": "मार्च", "apr": "अप्रैल", "may": "मई", "jun": "जून"}
MONTHS |= {"jul": "जुलाई", "aug": "अगस्त", "sep": "सितंबर", "oct": "अक्टूबर", "nov": "नवंबर", "dec": "दिसंबर"}
MONTH = (
    r"(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sept?(?:ember)?|Oct(?:ober)?"
    r"|Nov(?:ember)?|Dec(?:ember)?)"
)
# How the text is written in one way before numbers are looked for.
WRITTEN = (
    # "4-3-2021", "26 /02/2020"
    (r"(?<![\w/.-])(0?[1-9]|[12]\d|3[01])-(0?[1-9]|1[0-2])-([12]\d{3})(?![\w/-])", r"\1/\2/\3"),
    (r"(?<![\w/.-])(\d\d?) ?/ ?(\d\d?) ?/ ?([12]\d{3})(?![\w/-])", r"\1/\2/\3"),
    # "capital/27/01/2022/": a slash after a word, not after digits, leaves the date whole.
    (
        r"(?<=[^\W\d_])/(?=\d\d?/\d\d?/[12]\d{3}(?!\d|/\d))",
        lambda m: "/" if re.search(r"(?:://|www\.)\S*$", m.string[: m.start()]) else "/ ",
    ),
    # "22 .08.19" has a stray space.
    (r"(?<![\w/.-])(0[1-9]|[12]\d|3[01]) ?([/.]) ?(0[1-9]|1[0-2])\2([0-4]\d)(?![\w/]|[.-]\d)", r"\1/\3/20\4"),
    # A year of two digits, and the month first: "8/14/2020".
    (r"(?<![\w/.-])(0[1-9]|[12]\d|3[01])([/.-])(0[1-9]|1[0-2])\2([0-4]\d)(?![\w/]|[.-]\d)", r"\1/\3/20\4"),
    (r"(?<![\w/.-])(0?[1-9]|1[0-2])/(1[3-9]|2\d|3[01])/([12]\d{3})(?![\w/-])", r"\2/\1/\3"),
    (r"(?<=\d{4})-(?=\d\d?:\d\d)", ", "),
    (r"(?<!\S)[–—](?=[12]\d{3} ?[-–] ?[12]\d{3})", "– "),
    (r"(?<![\w/.-])24 ?[/xX×*] ?7(?![\w/])", "चौबीसों घंटे"),
    # English names of games and things.
    # "T-20", "टी20", and "T20I" of a match between countries.
    (
        r"(?<![\w\u0900-\u097f])(?:टी|T)[ -]?20([iI])?(?![A-Za-z\d])",
        lambda m: "टी ट्वेंटी" + (" आई" if m[1] else ""),
    ),
    (r"(?<![\w\u0900-\u097f])एमपी ?([34])(?!\d)", lambda m: "एमपी " + {"3": "थ्री", "4": "फ़ोर"}[m[1]]),
    (
        r"(?<![\w.,\u0900-\u097f])([2-6]) ?(?:जी|G)(?![\w\u0900-\u097f])",
        lambda m: ("टू", "थ्री", "फ़ोर", "फ़ाइव", "सिक्स")[int(m[1]) - 2] + " जी",
    ),
    (r"(?<![\w.,])([23])-?D(?!\w)", lambda m: ("टू" if m[1] == "2" else "थ्री") + " डी"),
    (r"(?<=[\u0900-\u097f])_(?=\d)", " "),
    # 100 alone is "सौ".
    (r"(?<![\w.,₹–-])100 ?%(?!\w)", "सौ प्रतिशत"),
    (r"(?:₹|Rs\.?|रु\.) ?100(?![\d]|[.,]\d| ?[-–]| (?:लाख|करोड|हज|अरब|से |रु))", "सौ रुपये"),
    (r"\*(\d+)#", r"स्टार \1 हैश"),
    (r"(?<=\d)\+(?![\d\w])", " प्लस"),
    (r"(?<=\d) ?\* ?(?=\d)", " गुणा "),
    (r"(?<![\w.,\u0900-\u097f])(?<!\d )\.(?=\d{1,2}(?!\d|\.))", "0."),
    # A screen of 32″.
    (r"(?<![\w.,°′″'])(?<![°′'] )(\d{1,3}(?:\.\d)?) ?″(?!\w)", r'\1"'),
    (r"(?<!°)(?<!° )(?<![°′]\d)(?<![°′] \d)(?<![°′]\d\d)(?<![°′] \d\d)[′″](?=[^\d\s]|\s|$)", "'"),
    (r"°(?=\d)", "° "),
    (r"(?<=\d)ः(?=\d)", ":"),
    # Signs of money behind the number, a number after a comma, a minus before a zero.
    (r"₹(\d[\d,.]*)₹", r"₹\1"),
    (r"(?<![₹\d.,])(\d(?:[\d.,]*\d)?) ?₹(?! ?\d)", r"₹\1"),
    (r"(?<=\d) ?[Rr][Ss]\b\.?", " रुपये"),
    (r"(?<!\d),(?=\d)", ", "),
    (r"(?<!\S)-(?=0\d)", "- "),
    # "भाग्य -3.8/5": a dash before a rating is no minus.
    (r"(?<![\w.,])-(?=\d{1,2}\.\d{1,2} ?/ ?\d{1,2}(?![\w/]|[.,]\d))", ""),
    (r"(?<![\w.])([A-Z])\.(?=\d)", r"\1. "),
    (r"॥ ?(\d+)\.(\d+) ?॥", r"॥ \1, \2 ॥"),
    (r"(?<=\d)/ ?(?:kg|किलोग्राम|किलो|किग्रा)(?![\w\u0900-\u097f])", " प्रति किलो"),
    (r"(?<=\d) ?([KMGT]B)/(?=\d)", r" \1 / "),
)
# "373/22" of a case or a house, and a fraction such as "3/5".
OVER = re.compile(r"(?<![\w/.,-])(\d{1,6}(?:\.\d{1,2})?) ?/ ?(\d{1,4})(?![A-Za-z\d_/]|[.,-]\d)")
# Numbers of telephones and accounts, said digit by digit.
LONG = re.compile(r"(?<![A-Za-z\d+/_=-])(?<!\d\.)\d{8,}(?![A-Za-z\d/_]|\.\d)")


# "अध्याय III", "कक्षा I से V"
CHAPTER = re.compile(
    r"(?<![\w\u0900-\u097f])(?:अध्याय|भाग|खंड|खण्ड|अनुच्छेद|अनुसूची|पुस्तक|सर्ग|अंक|कक्षा|चरण|श्रेणी|टाइप)(?: ?[:-])? ?"
    r"[IVX]+(?:(?: (?:से|और|एवं|व|या) | ?[,–-] ?)[IVX]+)*(?![A-Za-z\d])"
)


DIGITS = {0x966 + digit: str(digit) for digit in range(10)}


class Rules(rules.Rules):
    def prepare(self, text: str) -> str:
        text = text.translate(DIGITS)
        text = CHAPTER.sub(lambda m: re.sub(r"[IVX]+", lambda n: chapter(n[0]), m[0]), text)
        text = re.sub(
            rf"(?<!\w)({MONTH})[ ,.]{{1,2}}(\d\d?)(?:st|nd|rd|th)?,? ?([12]\d{{3}})(?!\d)",
            lambda m: f"{m[2]} {MONTHS[m[1][:3].lower()]} {m[3]}",
            text,
        )
        text = re.sub(
            rf"(?<!\w)(\d\d?)(?:st|nd|rd|th)?[ -]({MONTH})[ ,.-]{{1,2}}([12]\d{{3}})(?!\d)",
            lambda m: f"{m[1]} {MONTHS[m[2][:3].lower()]} {m[3]}",
            text,
        )
        for what, by in WRITTEN:
            text = re.sub(what, by, text)
        text = LONG.sub(lambda m: m[0] if m[0].endswith("000") else " ".join(m[0]), text)
        return OVER.sub(self._over, text)

    @staticmethod
    def _over(found: re.Match[str]) -> str:
        if "." in found[1]:
            # "3.8/5" of a rating.
            return f"{found[1]} बटा {found[2]}" if float(found[1]) <= int(found[2]) else found[0]
        a, b = int(found[1]), int(found[2])
        season = a > 1900 and (a + 1) % 100 == b
        day = "0" in (found[1][0], found[2][0]) or (a, b) in {(9, 11), (26, 11)}
        if day or season or (a, b) in {(1, 2), (1, 3), (2, 3), (1, 4), (3, 4)}:
            return found[0]
        return f"{found[1]} बटा {found[2]}"

    def fixed(self, text: str) -> list[Found]:
        return self._ordinals(text) + self._times(text) + self._phones(text)

    def said(self, found: re.Match[str], number: int, decimals: str, unit: str, ending: str, _end: int) -> str:
        """1100 to 1999 are said in hundreds, years and counts alike: "1995" is "उन्नीस सौ पचानवे"."""
        if number == 100 and not (unit or decimals or ending):
            return "सौ"
        if unit or decimals or ending or not 1100 <= number <= 1999 or "," in found["digits"]:
            return ""
        hundreds, rest = divmod(number, 100)
        return f"{self._say(hundreds)} सौ {self._say(rest) if rest else ''}".rstrip()

    def _say(self, number: int) -> str:
        return self.language.say(self.language.first, number) or str(number)

    def _ordinals(self, text: str) -> list[Found]:
        out = []
        for m in ORDINAL.finditer(text):
            ending = m["nasal"] or m["plain"]
            if ending[0] == "व" or int(m["digits"]) in FIRST:
                out.append(Found(m.start(), m.end(), None, self._ordinal(int(m["digits"]), "ाेी".index(ending[1]))))
        for m in ENGLISH.finditer(text):
            school = int(m["digits"]) <= 12 and SCHOOL.search(text[max(0, m.start() - 20) : m.end() + 20])
            feminine = school or CLASS.search(ahead(text, m.start()))
            form = 2 if feminine else int(bool(OBLIQUE.match(text, m.end())))
            out.append(Found(m.start(), m.end(), None, self._ordinal(int(m["digits"]), form)))
        return out

    def _ordinal(self, number: int, form: int) -> str:
        return FIRST[number][form] if number in FIRST else self._say(number) + ("वाँ", "वें", "वीं")[form]

    def _times(self, text: str) -> list[Found]:
        out = []
        for m in TIME.finditer(text):
            if m["loose"] is not None and not self._loose(text, m):
                continue
            hour, minute = self._say(int(m["hour"])), int(m["minute"] or m["dotted"])
            said = f"{hour} बजकर {self._say(minute)} मिनट" if minute else f"{hour} बजे"
            if int(m["second"] or 0):
                said = f"{hour} बजकर {self._say(minute)} मिनट {self._say(int(m['second']))} सेकंड"
            if minute and m[0].endswith("बजे") and AT.match(text, m.end()):
                said += " पर"
            if m["half"] and int(m["hour"]) <= 12 and not DAY_PART.search(ahead(text, m.start())):
                said = f"{self._part(int(m['hour']) % 12 + 12 * (m['half'] in 'Pp'))} {said}"
            out.append(Found(m.start(), m.end(), None, said))
        return out

    def _loose(self, text: str, found: re.Match[str]) -> bool:
        """A time without "बजे", as in "रात करीब 10.30": a part of the day before it and no unit after it, or "am"."""
        if found["half"]:
            return True
        if not DAY_PART.search(ahead(text, found.start())):
            return False
        after = re.match(r" ?([^\s\d]+)", text[found.end() :])
        return not after or (after[1][0] not in "%°" and after[1].rstrip(".,;:!?।") not in self.language.short)

    @staticmethod
    def _part(hour: int) -> str:
        return next(
            name for end, name in ((4, "रात"), (12, "सुबह"), (16, "दोपहर"), (19, "शाम"), (24, "रात")) if hour < end
        )

    def _phones(self, text: str) -> list[Found]:
        out = []
        for m in PHONE.finditer(text):
            said = ", ".join(self._digits(part) for part in re.findall(r"\d+", m[0]))
            out.append(Found(m.start(), m.end(), None, said))
        for m in ABROAD.finditer(text):
            parts = re.findall(r"\d+", m[0][3:] if m[1] else m[0])
            parts = ["91", *parts] if m[1] else parts
            out.append(Found(m.start(), m.end(), None, "प्लस " + ", ".join(map(self._digits, parts))))
        return out + [Found(m.start(1), m.end(1), None, self._digits(m[1])) for m in PIN.finditer(text)]

    def _digits(self, digits: str) -> str:
        return " ".join(self._say(int(digit)) for digit in digits)
