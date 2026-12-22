"""Indonesian: times with seconds, ratios, and dates typed with a backslash."""

import re

from mimvox_normalizer import rules
from mimvox_normalizer.rules import Found, ahead

# "10:55:36": hours, minutes and seconds.
HMS = re.compile(r"(?<![\d:.,])(\d{1,2}):([0-5]\d):([0-5]\d)(?![\d:]|[.,]\d)")
# What tells that it is a time of the day: a clock word before it, a date before it or a time zone after it.
CLOCK = re.compile(r"(?i)(?<!\w)(?:pukul|jam|pkl\.?)[ :]*$")
DATED = re.compile(
    r"(?:(?<!\d)(?:19|20)\d\d|\d{1,2}[/.-]\d{1,2}[/.-]\d{2,4}),?[ \u00a0]*$"
    r"|(?<!\w)(?:Jan|Feb|Mar|Apr|Mei|Jun|Jul|Agu|Agt|Sep|Okt|Nov|Des)\w*\.?[ \u00a0]*$"
)
ZONE = re.compile(r"[ \u00a0]?(?:WIB|WITA|WIT|GMT|UTC|IST)(?!\w)")
# "4:1" is a ratio, "empat banding satu"; but "Kejadian 1:1" is a chapter and a verse, and "pukul 9:5" no ratio.
RATIO = re.compile(r"(?<![\w:.,;/])(\d{1,2}):(\d)(?![\d:]|[.,]\d)")
NAMED = re.compile(r"(?:(?<!\w)[A-Z][a-z]+\.?|(?i:pukul|jam|pkl\.?|ayat|pasal))[ \u00a0]?$")
LIST = re.compile(r"(?:-\d+)?,?[ \u00a0]?(?:dan |atau |sampai |; ?)?")
# "(17/4\2020)": a backslash typed for the slash before the year.
BACKSLASH = re.compile(r"(?<![\w/])(\d{1,2}/\d{1,2})\\((?:19|20)\d\d)(?!\d)")


class Rules(rules.Rules):
    def prepare(self, text: str) -> str:
        return BACKSLASH.sub(r"\1/\2", self._ratios(text))

    @staticmethod
    def _ratios(text: str) -> str:
        out, at, verse = [], 0, -1
        for m in RATIO.finditer(text):
            # "Kejadian 1:1 dan 1:2": the second verse follows the first one.
            if NAMED.search(ahead(text, m.start())) or (verse >= 0 and LIST.fullmatch(text, verse, m.start())):
                verse = m.end()
                continue
            out += [text[at : m.start()], f"{m[1]} banding {m[2]}"]
            at = m.end()
        return "".join([*out, text[at:]])

    def fixed(self, text: str) -> list[Found]:
        out = []
        for m in HMS.finditer(text):
            before = ahead(text, m.start())
            hours, minutes, seconds = (int(part) for part in m.groups())
            clock = CLOCK.search(before) or DATED.search(before) or ZONE.match(text, m.end())
            if not clock and not hours and minutes + seconds:
                # "00:02:27" of a video is two minutes and twenty-seven seconds.
                parts = ((minutes, "menit"), (seconds, "detik"))
                out.append(Found(m.start(), m.end(), None, " ".join(f"{self._say(n)} {w}" for n, w in parts if n)))
                continue
            if hours > 23 or not clock:
                # "1:11:35" may be a time of the day or the time of a race: it is read as before.
                continue
            said = self._say(hours)
            if minutes:
                said += f" lewat {self._say(minutes)} menit"
            if seconds:
                said += f"{'' if minutes else ' lewat'} {self._say(seconds)} detik"
            out.append(Found(m.start(), m.end(), None, said))
        return out

    def _say(self, number: int) -> str:
        return self.language.say(self.language.first, number) or str(number)
