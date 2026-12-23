"""Japanese: numbers in kanji, which leave the reading ("ひとり", "ついたち") to the one who speaks."""

import re
from typing import TYPE_CHECKING, ClassVar

from mimvox_normalizer import east_asian
from mimvox_normalizer.rules import ahead

if TYPE_CHECKING:
    from mimvox_normalizer.language import Language

ERAS = {"H": "平成", "S": "昭和", "R": "令和", "T": "大正"}
# A digit in an English name is said in English: "2D", "BB-8".
ENGLISH = ["ゼロ", "ワン", "ツー", "スリー", "フォー", "ファイブ", "シックス", "セブン", "エイト", "ナイン"]
ORDINALS = [
    *(
        "ファースト",
        "セカンド",
        "サード",
        "フォース",
        "フィフス",
        "シックスス",
        "セブンス",
        "エイス",
        "ナインス",
        "テンス",
    ),
    *("イレブンス", "トゥエルフス", "サーティーンス", "フォーティーンス", "フィフティーンス", "シックスティーンス"),
    *("セブンティーンス", "エイティーンス", "ナインティーンス", "トゥエンティース"),
]
# Units in one square, as old Japanese fonts have them: "1㌔".
SQUARE = {
    "㌔": "キロ",
    "㌘": "グラム",
    "㍍": "メートル",
    "㌢": "センチ",
    "㍉": "ミリ",
    "㌧": "トン",
    "㍑": "リットル",
    "㌫": "パーセント",
    "㌦": "ドル",
    "㌣": "セント",
    "㌍": "カロリー",
    "㌻": "ページ",
    "㍗": "ワット",
}
MONEY = "円|ドル|ユーロ|ポンド|ウォン|ルピー|バーツ|元|フラン"
LETTERS = {"D": "ディー", "G": "ジー", "K": "ケー"}


class Rules(east_asian.Rules):
    to, score, times, minus, point, zero, pause = "から", "対", "かける", "マイナス", "点", "ゼロ", "、"
    hyphen = "の"
    sums: ClassVar[dict[str, str]] = {"+": "たす", "-": "ひく", "×": "かける", "÷": "わる", "=": "は"}
    squared, cubed, plus, hash_word = "の二乗", "の三乗", "プラス", "シャープ"
    codes = r"認証(?:コード|番号)|確認(?:コード|番号)|暗証番号|パスワード|パスコード"
    pressure = ("血圧", "の")
    how_many = (
        "何",
        {
            "km": "キロメートル",
            "cm": "センチメートル",
            "mm": "ミリメートル",
            "m": "メートル",
            "kg": "キログラム",
            "g": "グラム",
            "mg": "ミリグラム",
            "L": "リットル",
            "ml": "ミリリットル",
            "mL": "ミリリットル",
            "GB": "ギガバイト",
            "MB": "メガバイト",
        },
    )
    whole_and = "と"
    plus_minus = "プラスマイナス"
    in_one: ClassVar[dict[str, str]] = {"2": "ツーインワン", "3": "スリーインワン", "4": "フォーインワン"}
    formation = "フォーメーション|システム|布陣"
    zero_after_point = "〇"
    fractions_of_second = True
    scales = "百千万億兆"
    scored = r"勝|敗|破|下し|スコア|引き分け|ドロー|で迎え"
    padded = r"[月日時分秒号]"
    street = r"番地?[0-9]*|丁目|[町台丘]|字[一-鿿]{1,8}"
    books = (
        r"福音書?|創世記|出エジプト記|詩篇|箴言|イザヤ書?|エレミヤ書?"
        r"|使徒(?:行伝|の働き|言行録)|ローマ|コリント|ガラテヤ|エペソ|黙示録|ヘブル|ペテロ"
    )
    verse = ("章", "節")
    parts_of_day = "午前|午後|朝|夜|翌|地上"
    since = r"地下\d+|\d+ポイント"
    ratio = "の?(?:比率|アスペクト)"
    slash_dates = True
    glued = r"日(?!本)|[年月円人時分歳万億%位点]"
    calls = r"電話|TEL|Tel|tel|FAX|ファックス|内線|郵便番号|口座番号|会員番号"
    parts = r"ターン|サイズ|スケール|荷重|カット|世代|以上|以下|程度|の確率|インチ|カップ|[個本枚杯袋片缶株玉]"
    about = r"約|およそ|確率|率|大さじ|小さじ|カップ|スケール"
    cold = r"[度点円℃倍]|ポイント|パーセント|ドル|[万億兆]"
    halves = ("午前", "午後")
    spaced = "[年月日時分秒人個件匹本枚円台回名位歳才度階冊頭羽杯点番号代章話巻期世目つ%]|カ月|ヶ月|か月|万|億"
    seasons = "シーズン"
    per = "{}毎{}"
    units: ClassVar[dict[str, str]] = {
        "length-foot": "フィート",
        "temperature-celsius": "度",
        "temperature-fahrenheit": "華氏{}度",
        "volume-milliliter": "ミリリットル",
        "speed-kilometer-per-hour": "時速{}キロ",
        "speed-meter-per-second": "メートル毎秒",
        "power-horsepower": "馬力",
        "length-mile": "マイル",
        "x-milliampere-hour": "ミリアンペアアワー",
        "x-ohm": "オーム",
        "x-pascal": "パスカル",
        "length-inch": "インチ",
        "x-decibel": "デシベル",
        "x-megabit": "メガビーピーエス",
        "x-gigabit": "ギガビーピーエス",
        "x-gigawatt-hour": "ギガワット時",
        "x-cc": "シーシー",
        "x-millimole": "ミリモル",
    }
    money: ClassVar[dict[str, str]] = {
        "¥": "円",
        "￥": "円",
        "JPY": "円",
        "$": "ドル",
        "US$": "米ドル",
        "USD": "米ドル",
        "€": "ユーロ",
        "EUR": "ユーロ",
        "£": "ポンド",
        "GBP": "ポンド",
        "₩": "ウォン",
        "NT$": "台湾ドル",
        "HK$": "香港ドル",
        "AUD": "豪ドル",
        "CAD": "カナダドル",
        "CHF": "スイスフラン",
        "CNY": "人民元",
        "RMB": "人民元",
        "KRW": "ウォン",
        "INR": "インドルピー",
        "THB": "タイバーツ",
    }

    def __init__(self, language: Language) -> None:
        super().__init__(language)
        self.short = {short: name.replace("毎時間", "毎時") for short, name in self.short.items()}

    def prepare(self, text: str) -> str:
        # "（P.157）" is a page.
        text = re.sub(
            r"(?<![A-Za-z.])[Pp]{1,2}\. ?(\d+(?:[-~～]\d+)?)(?![\dA-Za-z.,]|[-~～]\d)(?!ページ)", r"\1ページ", text
        )
        # "ANA061便", "会員番号A-10582", "#12" and "1L175円".
        text = re.sub(r"(?<![A-Z\d])([A-Z]{2,3}|[A-Z]\d)0*(\d{1,4})(?=便)", lambda m: m[1] + self._said(m[2]), text)
        text = re.sub(
            r"((?:会員|予約|受付|注文|整理|管理)番号[はが:： ]{0,2}[A-Z]{1,3})-?(\d{4,})(?![\d-])",
            lambda m: f"{m[1]}の{self.digits(m[2])}",
            text,
        )
        windows = {"7": "セブン", "8": "エイト", "10": "テン", "11": "イレブン"}
        text = re.sub(r"(?<=Windows )(7|8|10|11)(?![\d.])", lambda m: windows[m[1]], text)
        # "十分" alone reads as "enough".
        text = re.sub(r"(?<![\d時])10分(?=[置待休歩走煮焼茹蒸寝])", "10分間", text)
        text = re.sub(r"(?<=\d) ?mg/dL", "ミリグラムパーデシリットル", text)
        text = re.sub(r"(?<![\w&#/])#(?=\d{1,4}(?![\dA-Za-z]))", "ナンバー", text)
        text = re.sub(r"(?<=\d)(L|kg|g|ml|mL)(?=\d+円)", r"\1 ", text)
        # A Japanese code page shows "¥" as a backslash: "\4,990".
        text = re.sub(r"(?<![\w:\\])\\(?=\d)", "¥", text, flags=re.ASCII)
        for square, name in SQUARE.items():
            text = text.replace(square, name)
        text = re.sub(r"(時速[はが約 ]{0,3}[\d.]+ ?km)/h", r"\1", super().prepare(text))
        # "Jul,10" after a year and "7月 02, 2015" are days.
        text = re.sub(
            r"(?<!\d)((?:19|20)\d\d),(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec),(\d{1,2})(?!\d)",
            lambda m: f"{m[1]}年{'JanFebMarAprMayJunJulAugSepOctNovDec'.index(m[2]) // 3 + 1}月{int(m[3])}日",
            text,
        )
        text = re.sub(
            r"(?<!\d)(1[0-2]|[1-9])月 (\d\d), ((?:19|20)\d\d)(?!\d)",
            lambda m: f"{m[3]}年{m[1]}月{int(m[2])}日",
            text,
        )
        # "2007/7" is a month.
        text = re.sub(r"(?<![\d/.])((?:19|20)\d\d)/(0?[1-9]|1[0-2])(?![\d/.%]| ?シーズン)", r"\1年\2月", text)
        # "1st", "6φ", "3114view", "円/ページ" and the size "3L" after "LL/".
        text = re.sub(
            r"(?<![\dA-Za-z.])(1\d|20|[1-9])(?:st|nd|rd|th)(?= ?[ぁ-ヿ一-鿿]| [A-Za-z])",
            self._english_ordinal,
            text,
        )
        text = re.sub(r"(?<=\d)φ", "ファイ", text)
        text = re.sub(r"(?<=\d)yen(?![A-Za-z])", "円", text)
        text = re.sub(r"(?<=\d)view(?![A-Za-z])", "ビュー", text)
        text = re.sub(rf"(?<=\d)((?:{MONEY}|{east_asian.longest(self.money)}))/(?=[ぁ-ヿ一-鿿])", r"\1毎", text)
        text = re.sub(r"(?<=L/)([2-6])L(?![A-Za-z])", lambda m: ENGLISH[int(m[1])] + "エル", text)
        text = re.sub(r"(?<![\dA-Za-z])(20\d)X(?![A-Za-z])", lambda m: self._year_digits(m[1]) + "エックス", text)
        text = re.sub(r"(?<![\d.])(\d{1,3})\.(\d{3})(?=円)", r"\1\2", text)
        text = re.sub(r"(?<![A-Za-z])([HSRT])(\d{1,2})(?=年)", lambda m: ERAS[m[1]] + m[2], text)
        text = re.sub(r"(?<!\d)36(?=協定)", "三六", text)
        text = re.sub(r"(?<=第)0(?=[1-9](?!\d))", "", text)
        # "1F" is the first floor, "2014.9月" and "2013_02_18" are dates.
        text = re.sub(r"(?<![\w.,/-])([1-9]\d?)F(?![\w%])", r"\1階", text, flags=re.ASCII)
        text = re.sub(r"(?<!\d)([12]\d{3})\.(1[0-2]|0?[1-9])(?=月)", r"\1年\2", text)
        text = re.sub(r"(?<!\w)([12]\d{3})(?:_| / )(\d\d)(?:_| / )(\d\d)(?!\w)", r"\1-\2-\3", text, flags=re.ASCII)
        text = re.sub(r"(?<![A-Za-z])[Vv](?:ol|OL)\.? ?(?=\d)", "ボリューム", text)
        # "7.29にリリース" is a day, but a version is no day: "Ver 1.25に配信".
        text = re.sub(
            r"(?<![\w.])(1[0-2]|[1-9])\.(0[1-9]|[12]\d|3[01])(?=(?:に|より|から)?(?:デジタル)?"
            r"(?:発売|配信|リリース|公開|放送|開催|開始|スタート|オープン))",
            lambda m: (
                m[0]
                if re.search(r"(?i:ver|v)[.\s]*$|バージョン ?$", ahead(m.string, m.start()))
                else f"{m[1]}月{int(m[2])}日"
            ),
            text,
            flags=re.ASCII,
        )
        text = re.sub(r"(?<=\d)[Pp](?![\w])", "ポイント", text, flags=re.ASCII)
        text = re.sub(r"(?<=\d)\+(?=\d)", "プラス", text)
        # "20+" and the grade of a climb "7b+"; "090+" is no number.
        text = re.sub(r"(?<![\d.,])([1-9][\d,]*(?:\.\d+)?[a-cA-C]?)\+(?![A-Za-z\d+])", r"\1プラス", text)
        # Two bus lines: "玉31/32系統"
        text = re.sub(r"(?<![\d/])(\d{1,3})/(\d{1,3})(?=系統)", r"\1、\2", text)
        # A lone "w" after a small number is a laugh.
        text = re.sub(r"(?<=\d{3})w(?!\w)", "W", text, flags=re.ASCII)
        # English numbers: "No.1" and "2ショット".
        text = re.sub(r"(?<![A-Za-z])(?:No|NO|no|№)[.．,]? ?1(?![\d.,-])", "ナンバーワン", text)
        text = re.sub(
            r"(?<![\d.,A-Za-z-])[12](?=ショット|トップ|ストップ|ポイントアドバイス|マンセル|ウェイ|ピース)",
            lambda m: "ワン" if m[0] == "1" else "ツー",
            text,
        )
        text = re.sub(
            r"(?<![\w.,/-])([1-9])([DGK](?![A-Za-z])|D(?=[A-Z]{1,3}(?![A-Za-z])))",
            lambda m: ({"4": "ヨン", "8": "ハチ"} if m[2] == "K" else {}).get(m[1], ENGLISH[int(m[1])]) + LETTERS[m[2]],
            text,
            flags=re.ASCII,
        )
        # "BB-8", "M-1" and "F-2", and the agent "007".
        text = re.sub(
            r"(?:(?<=[A-Z]{2}-)|(?<=(?<![\w.-])[A-Za-z]-))([1-9])(?![\d.,A-Za-z])",
            lambda m: ENGLISH[int(m[1])],
            text,
            flags=re.ASCII,
        )
        text = re.sub(r"(?<![\w.,#-])007(?![\d.,])", "ゼロゼロセブン", text, flags=re.ASCII)
        # "+3" in a game, but "090+" is not.
        text = re.sub(r"(?<![A-Za-z\d+])\+(?=\d{1,3}(?:\.\d+)?(?!\d|[ -]\d))", "プラス", text)
        return re.sub(r"(?<![A-Za-z])(?:No|NO|no|№)[.．]? ?(?=\d)", "ナンバー", text)

    def equals(self, before: str) -> str:
        """A sum has "は", two amounts such as "1ドル=149円" have "イコール"."""
        return "は" if before[-1].isdigit() else "イコール"

    @staticmethod
    def _english_ordinal(found: re.Match[str]) -> str:
        """An English ordinal: "10th Anniversary", but "May 5th" is a day."""
        if re.search(
            r"(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\.? $", ahead(found.string, found.start())
        ):
            return found[0]
        return ORDINALS[int(found[1]) - 1]

    @staticmethod
    def _year_digits(digits: str) -> str:
        return "".join("〇一二三四五六七八九"[int(d)] for d in digits)

    def _phone(self, m: re.Match[str]) -> str:
        """A postal code, "〒179-0073", is said with "の" and "〇"."""
        postal = re.fullmatch(r"(\d{3})-(\d{4})", m[0])
        if postal and re.search(
            r"(?:〒|住所|郵便番号)[^\d\n]{0,4}(?:\d{3}-\d{4}[^\d\n]{0,4})?$", m.string[: m.start()][-20:]
        ):
            return self.hyphen.join(self._year_digits(part) for part in postal.groups())
        return super()._phone(m)

    def address(self, low: float, high: float, before: str) -> bool:
        # A place and two numbers, the first one big and no year: "崎本部4684-1".
        return low >= 200 and high < low and not 1900 <= low < 2100 and re.search(r"[一-鿿々]$", before) is not None

    def count(self, number: int, digits: str, _before: str, after: str) -> str:
        if not number:
            return "零" if digits[:2] == "0." or re.match(r"[.時分秒点度]", after) else "ゼロ"
        said = self.language.say(self.language.first, number)
        # "千万" alone is "一千万", but "二千万" and "千二百万" stay.
        return re.sub(r"(?<![二三四五六七八九])千(?=[万億兆])", "一千", said + after[:1])[: -1 if after else None]

    def digits(self, digits: str) -> str:
        return "".join("ゼロ" if d == "0" else "一二三四五六七八九"[int(d) - 1] for d in digits)

    def time(self, hour: int, minute: int, second: str | None) -> str:
        said = f"{self.count(hour, '', '', '時')}時"
        if minute or second:
            said += f"{self.count(minute, '', '', '分')}分"
        if second:
            # Seconds with decimals: 11.54
            whole, _, decimals = second.partition(".")
            said += (
                f"{self.count(int(whole), '', '', '秒')}" + (f"点{self.digits(decimals)}" if decimals else "") + "秒"
            )
        return said

    def fraction(self, a: int, b: int) -> str:
        return f"{self.count(b, '', '', '')}分の{self.count(a, '', '', '')}"
