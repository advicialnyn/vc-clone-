"""What people type every day in Chinese, Japanese and Korean: sums, codes, flights and scores of sets."""

import re
from typing import ClassVar

NUMBER = r"\d+(?:\.\d+)?"
SUM = re.compile(rf"(?<![\w.,/:-]){NUMBER}(?: ?[-+−–×xX*÷/] ?{NUMBER})+(?= ?[=＝?？])", re.ASCII)
SIGN = re.compile(r" ?([-+−–×xX*÷/]) ?")
SAME = {"−": "-", "–": "-", "x": "×", "X": "×", "*": "×", "/": "÷"}
# "1ドル=149円", "x = 5" and "1kg=1000g", but not "?id=5" of a link.
EQUALS = re.compile(
    r"((?:\d ?[A-Za-z]{1,3}|(?<![?&\w])[A-Za-z]|[\d)）²³%々-〇぀-ヿ㐀-鿿가-힣])) ?[=＝] ?(?=[-−]?[\d$¥￥€₩])(?!0[bx])"
)
SETS = re.compile(r"(?<![\w.-])\d{1,2}[-–]\d{1,2}(?:(?:、|，|,|/) ?\d{1,2}[-–]\d{1,2})+(?![\w.-]\d?)", re.ASCII)
LINK = re.compile(r"[!-~]*(?:://|www\.|@)[!-~]*")
VERSION = re.compile(r"(?<![A-Za-z\d])([Vv])(\d{1,3}(?:\.\d{1,3})+)(?![A-Za-z\d.])")
CODE = re.compile(r"(?<![A-Za-z\d./@#:&_=-])(?<!\d )([A-Z]{1,2})(\d{1,4})(?![A-Za-z\d²³°'’%_]|[./:@-][A-Za-z\d]|,\d)")


class Everyday:
    """A part of the rules of these languages. What is "" or "(?!)" is not looked for."""

    # The words for "+", "-", "×", "÷" and "=", and for "3²" and "3³".
    sums: ClassVar[dict[str, str]] = {}
    squared, cubed = "", ""
    # Between the parts of "12GB+256GB".
    plus = ""
    # Words before a code that is said digit by digit: "验证码：629481".
    codes = "(?!)"
    # "0425#"
    hash_word = ""
    # The words before "130/85", and what is said for the stroke.
    pressure = ("(?!)", "")

    # The word before a unit without a number, and the names of the units: "何km".
    how_many: ClassVar[tuple[str, dict[str, str]]] = ("(?!)", {})

    def everyday(self, text: str) -> str:
        if not re.search(rf"\d|(?:{self.how_many[0]})", text):
            return text
        links = LINK.findall(text)
        parts = [self._everyday(part) for part in LINK.split(text)]
        return "".join(part + link for part, link in zip(parts, [*links, ""], strict=True))

    def _everyday(self, text: str) -> str:
        if self.hash_word:
            text = re.sub(r"(?<=\d)#(?![\w#])", self.hash_word, text)
        text = SETS.sub(self._sets, text)
        word, names = self.how_many
        text = re.sub(rf"((?:{word}) ?)([A-Za-z]+)(?![A-Za-z/²³])", lambda m: m[1] + names.get(m[2], m[2]), text)
        words, between = self.pressure
        text = re.sub(
            rf"((?:{words})[^\d\n]{{0,8}})(\d{{2,3}})/(\d{{2,3}})(?![\d/])",
            lambda m: f"{m[1]}{self._said(m[2])}{between}{self._said(m[3])}",
            text,
        )
        text = SUM.sub(self._sum, text)
        text = EQUALS.sub(lambda m: m[1] + self.equals(m.string[: m.end(1)]), text)
        for sign, word in (("²", self.squared), ("³", self.cubed)):
            text = re.sub(rf"(?<=\d){sign}", word or sign, text)
        text = re.sub(r"(?<=[\d%℃CKkgm円元원점점点分]) ?(?:→|➡|⇒|->) ?(?=\d)", self.to, text)
        if self.plus:
            text = re.sub(r"(?<=[GT]B) ?\+ ?(?=\d+ ?[GT]B)|(?<=\d[GT]) ?\+ ?(?=\d+[GT](?!\w))", self.plus, text)
        text = re.sub(
            rf"((?:{self.codes})[^\d\n]{{0,8}})(\d{{4,8}})(?![\d]|[.,-]\d|[年년])",
            lambda m: f"{m[1]}{self.gap if m[1][-1:].isalpha() and m[1][-1:].isascii() else ''}{self.digits(m[2])}",
            text,
        )
        text = VERSION.sub(self._named_version, text)
        return CODE.sub(self.code, text)

    def _named_version(self, found: re.Match[str]) -> str:
        point = f"{self.gap}{self.point}{self.gap}"
        return f"{found[1]}{self.gap}{point.join(map(self._said, found[2].split('.')))}"

    def _said(self, digits: str) -> str:
        return self.count(int(digits), digits, "", "")

    def equals(self, _before: str) -> str:
        """What is said for "=" after this text."""
        return self.sums.get("=", "=")

    def code(self, found: re.Match[str]) -> str:
        """A letter and a number: "G4", "S25"."""
        return found[0]

    def _sum(self, found: re.Match[str]) -> str:
        after = found.string[found.end() :]
        signs = {SAME.get(sign, sign) for sign in SIGN.findall(found[0])}
        if (not re.match(r" ?[=＝]", after) and not signs & {"÷", "×", "+"}) or not self.sums:
            return found[0]
        if not re.match(r" ?[=＝]", after) and "/" in found[0]:
            return found[0]
        if re.fullmatch(r"\d+/\d+", found[0]) or (signs == {"-"} and not self._true(found[0], after)):
            return found[0]
        return SIGN.sub(lambda m: self.sums[SAME.get(m[1], m[1])], found[0])

    @staticmethod
    def _true(terms: str, after: str) -> bool:
        """Whether "10-3" is 7. Times of a race and scores look the same: "34.4-11.4 = 1:20.9"."""
        numbers = [float(number) for number in re.findall(NUMBER, terms)]
        result = re.match(r" ?[=＝] ?(-?\d+(?:\.\d+)?)(?![:\d])", after)
        return result is not None and abs(numbers[0] - sum(numbers[1:]) - float(result[1])) < 0.01

    def _sets(self, found: re.Match[str]) -> str:
        """The sets of a match, of which one side does not win all: "25-21、23-25"."""
        pairs = [(int(a), int(b)) for a, b in re.findall(r"(\d+)[-–](\d+)", found[0])]
        if not any(a > b for a, b in pairs):
            return found[0]
        return re.sub(r"(\d+)[-–](\d+)", lambda m: f"{self._said(m[1])}{self.score}{self._said(m[2])}", found[0])
