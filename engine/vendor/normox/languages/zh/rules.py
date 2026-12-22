"""Mandarin Chinese: 二 or 两, years digit by digit, and the words of a text in traditional letters."""

import re
from typing import TYPE_CHECKING, ClassVar

from mimvox_normalizer import east_asian
from mimvox_normalizer.east_asian import DASH, OTHER

if TYPE_CHECKING:
    from mimvox_normalizer.rules import Found

# Before these 2 is 二, and before every other word 两: "二月", "二楼", but "两个", "两年".
SECOND = re.compile(
    r"月|日|号(?!人)|號(?!人)|[楼樓]|[级級]|期|区|區|班(?!次)|季度|年[级級]|维|維|次元|元[一二三论論]|代|等|[战戰]|胎|本|手(?![机機](?!械))|审|審|路"
    r"|[线線]|进制|進制|[队隊]|院|[环環]|中(?![队隊])|[的是和与與或及、比至到就在第加减減乘除]|甲|品|[点點][一二三四五六七八九〇零]|航站|合一|[选選]一"
    r"|[幢栋棟]\d|[单單]元|平台|了|攻略|手游|下[载載]|官[网網]|以[上下]|[没沒]有|表示",
)
# After these words 2 is a name and no count: "周二", "初二", "光绪二年".
NAMED = re.compile(
    r"(?:(?:[周週初老大不高研]|星期|[礼禮]拜)|(?:光[绪緒]|康熙|乾隆|嘉[庆慶]|[咸鹹]丰|同治|宣[统統]|雍正|道光|[万萬][历曆]|洪武"
    r"|永[乐樂]|[贞貞][观觀]|[开開]元|昭和|平成|令和|明治|大正|[民建][国國]))$"
)
# After these words a number such as 2014 is a count, elsewhere a year: "2014人", but "2014世界杯".
# "2019台湾" and "2019美国" are a year and a country, but "2019美元" is money.
WORDS = (
    r" ?(?:[个個人名位元块塊家辆輛次条條只隻件吨噸米斤克天月小分秒号號平公"
    r"厘毫里亩畝倍票场場部套户戶所座张張本篇字度点點多余餘万萬亿億股"
    r"支片间間层層岁歲例宗起项項]|台(?![湾灣北])|日(?![本语語])|[港美欧歐英日韩韓](?=[元币幣镑鎊]))"
)
COUNTED = re.compile(WORDS + r"|[A-Za-z%°]")
NAMED_COUNT = re.compile(WORDS)
# "© 2022", "Copyright 2003 - 2017"
COPY = re.compile(r"(?:©|\(c\)|copyright|版权所有|版權所有)\W*$", re.IGNORECASE)
# Letters that only traditional Chinese has.
TRADITIONAL = re.compile(
    "[個歲號萬億點兩們這來時為與說對會學國開後發過還進長間問題車東見養隻貓門關電話書買賣錢將當從樣實際應該讓沒給經濟業務員報導變體聽"
    "觀眾華區議處總統動場廠產機構運輸達選舉結銀圖館鐵雙歡樂難記錄語詞習飛魚鳥馬黃龍齊麼嗎氣溫熱風雲戰爭勝負傷藥醫師檢驗項條單價賽隊級屆樓層]"
)
TO_TRADITIONAL = str.maketrans("两点万亿负温摄华后数码马镑欧厘", "兩點萬億負溫攝華後數碼馬鎊歐釐")
# After these words "70年" is how long: "近70年".
LONG = re.compile(r"(?:[近约約]|[长長]?[达達]|[经經][过過]|[历歷][经經]|[过過]去|了|共|[这這]|多|整整|将近|將近)$")
# Before these words a number is numbered and says 二百, not 两百: "216号", "213路".
NUMBERED = re.compile(r"号(?!人)|號(?!人)|路|室|[栋棟幢]|[楼樓]|期|[届屆]|次列[车車]")
# Before these words "2月" are two months: "连降2月".
MONTHS = re.compile(r"(?:[连連][降涨漲跌升增减減续續]?|[近共已]|持[续續]|[长長][达達])$")
# Kinds of batteries: "18650电池".
CELLS = {"14500", "16340", "18350", "18650", "20700", "21700", "26650", "32650", "32700"}
# Names said digit by digit: "360网站".
BRANDS = {"360": r"[网網]站|安全|[浏瀏][览覽]器|[杀殺]毒|[卫衛]士|手[机機]|搜索|公司|云|雲|游[戏戲]|遊戲"}
YEARS = re.compile(r"年(?!前|期|[历歷]史|的[历歷]史|[来來]|[间間]|以[上来來前]|之[久前]|多|左右|的[时時][间間光])")


class Rules(east_asian.Rules):
    to, score, times, minus, point, zero, pause = "到", "比", "乘", "负", "点", "零", "，"
    hyphen = "杠"
    sums: ClassVar[dict[str, str]] = {"+": "加", "-": "减", "×": "乘", "÷": "除以", "=": "等于"}
    squared, cubed, plus, hash_word = "的平方", "的立方", "加", "井号"
    codes = r"[验驗][证證][码碼]|校[验驗][码碼]|[动動][态態][码碼]|取件[码碼]|提取[码碼]|密[码碼]|尾[号號]"
    pressure = ("血[压壓]", "，")
    whole_and = "又"
    plus_minus = "正负"
    in_one: ClassVar[dict[str, str]] = {"2": "二合一", "3": "三合一", "4": "四合一"}
    formation = "[阵陣]型|[阵陣]容|[战戰]术|[战戰]術"
    counted = "个"
    calls = (
        r"[电電][话話]|[热熱][线線]|[传傳]真|手[机機][号號]|[帐账帳賬][号號]|[编編][号號]|ICP[备備证證]|[邮郵][编編]"
        r"|尾[号號]|QQ群?|微信|TEL|Tel|tel|FAX|[号號][码碼]|[证證][号號]|端口"
    )
    parts = r"[个個杯寸处處强強量部以左的]|比例|[决決][赛賽]|多|[页頁]|包|大?匙|步"
    about = r"[约約近的占佔达達过過]|[评評]分|步[骤驟]|[页頁]"
    cold = r"[度点點元倍级級层層楼樓]|[万億亿萬]"
    since = "起|今天|今日|目前|[现現]在|至今"
    spaced = (
        "[个個人名位元块塊条條只隻件年月日号號点點分小秒米公斤克吨噸岁歲次家辆輛张張本篇层層楼樓页頁倍万萬亿億百千台部种種天周週期度级級届屆"
        "集章回篇款项項场場间間起例把套支片瓶杯盒包所座组組倍折%]"
    )
    seasons = r"[赛賽]季|[财財][报報年]|[学學]年"
    ratio = r"的?(?:比例|[宽寬][高屏]|[画畫]面)"
    numbered = r"号|號|[歼轰运直辽苏图]|米格|[东東][风風]"
    short_years = True
    zero_of_minutes = True
    names_by_digits = True
    per = "{}每{}"
    glued = r"[点點]|[周週]年|小[时時]|平[米方]|年(?![级級])|月|日(?!本)|[元岁歲%]|分[钟鐘]|[万亿萬億]"
    scales = "百千万亿萬億"
    scored = (
        r"比分|[战戰][胜勝平]|[击擊][败敗]|[负負]于|[负負]於|取[胜勝]|大[胜勝]|小[胜勝]"
        r"|[险險][胜勝]|不[敌敵]|[总總]比分|[逼战戰]平|完[胜勝]|横[扫掃]"
        r"|落后|落後|[领領]先|半[场場]|全[场場]|首[节節]"
    )
    padded = r"[月日时時点點分秒号號]"
    books = (
        r"福音|[创創]世[记記]|出埃及[记記]|利未[记記]|民[数數][记記]|申命[记記]|[诗詩]篇|箴言|以[赛賽][亚亞][书書]|耶利米[书書]|但以理[书書]|使徒行[传傳]"
        r"|[罗羅][马馬][书書]|哥林多[前后後][书書]|加拉太[书書]|以弗所[书書]|腓立比[书書]|[启啟]示[录錄]|希伯[来來][书書]|彼得[前后後][书書]"
    )
    verse = ("章", "节")
    parts_of_day = "上午|下午|晚上|中午|早上|凌晨|次日"
    units: ClassVar[dict[str, str]] = {
        "concentr-percent": "百分之{}",
        "concentr-permille": "千分之{}",
        "mass-tonne": "吨",
        "duration-second": "秒",
        "power-watt": "瓦",
        "power-megawatt": "兆瓦",
        "electric-volt": "伏",
        "energy-calorie": "卡",
        "digital-kilobyte": "KB",
        "digital-megabyte": "兆",
        "digital-gigabyte": "G",
        "digital-terabyte": "T",
        "pressure-hectopascal": "百帕",
        "pressure-megapascal": "兆帕",
        "speed-kilometer-per-hour": "公里每小时",
        "speed-meter-per-second": "米每秒",
        "power-horsepower": "马力",
        "length-mile": "英里",
        "x-milliampere-hour": "毫安时",
        "x-ohm": "欧",
        "x-pascal": "帕",
        "x-decibel": "分贝",
        "x-megabit": "兆",
        "x-gigabit": "G",
        "x-percentage-point": "{}个百分点",
        "x-gigawatt-hour": "吉瓦时",
        "x-cc": "毫升",
        "x-millimole": "毫摩尔",
    }
    money: ClassVar[dict[str, str]] = {
        "¥": "元",
        "￥": "元",
        "RMB": "元",
        "CNY": "元",
        "$": "美元",
        "US$": "美元",
        "USD": "美元",
        "€": "欧元",
        "EUR": "欧元",
        "£": "英镑",
        "GBP": "英镑",
        "HK$": "港元",
        "HKD": "港元",
        "NT$": "新台币{}元",
        "NTD": "新台币{}元",
        "₩": "韩元",
        "JPY": "日元",
    }

    def prepare(self, text: str) -> str:
        text = self._names(text)
        text = re.sub(r"(?<![\d-])(1[3-9]\d) (\d{4}) (\d{4})(?![\d-])", r"\1-\2-\3", text)
        text = re.sub(r"(?<![A-Za-z])(?:No|NO|no)[.．] ?(?=\d)", "第", super().prepare(text))
        if TRADITIONAL.search(text):
            text = text.replace("正负", "正負")
        # "7k7k" is a name.
        text = re.sub(
            r"(?<![A-Za-z\d])\d[a-z]\d[a-z](?![A-Za-z\d])",
            lambda m: re.sub(r"\d", lambda d: self.digits(d[0]), m[0]),
            text,
        )
        text = re.sub(r"(?<![\d-])([12]\d{3}-[01]\d-[0-3]\d)(?=[0-2]\d:[0-5]\d)", r"\1 ", text)
        text = re.sub(r"(?<![\d:])([0-2]?\d:[0-5]\d)(?=(?:1[0-2]|[1-9])月)", r"\1 ", text)
        text = re.sub(r"(?<!\d)(\d\d)(?=[xX×*]{2}年)", lambda m: self.digits(m[1]), text)
        # "9·11事件", "5·12地震", "10·28暴恐案"
        text = re.sub(r"(?<![\d·])([1-9])[·•](\d\d)(?![\d·%])", lambda m: self.digits(m[1] + m[2]), text)
        text = re.sub(
            r"(?<![\d·])(1[0-2])[·•]([0-3]\d)(?![\d·%])",
            lambda m: self.count(int(m[1]), m[1], "", "") + self.digits(m[2]),
            text,
        )
        # Web pages write days as "18-12-22" and "20190420".
        text = re.sub(r"(?<![\d./:-])([12]\d)-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])(?![\d/:-])", r"20\1-\2-\3", text)
        text = re.sub(
            r"(?<![\w.-])(19[89]\d|20[0-3]\d)(0[1-9]|1[0-2])(0[1-9]|[12]\d|3[01])(?![\w.-])",
            lambda m: (
                m[0]
                if re.search(
                    rf"(?:{self.calls}|[号號]|[码碼]|[单單])[:：\s]*$", m.string[max(0, m.start() - 8) : m.start()]
                )
                else f"{m[1]}年{int(m[2])}月{int(m[3])}日"
            ),
            text,
            flags=re.ASCII,
        )
        # Hours of opening without a colon: "营业时间：午1130-1530".
        text = re.sub(
            r"(?<![\d.:])([01]\d|2[0-3])([0-5]\d) ?([-~～至到]) ?([01]\d|2[0-3])([0-5]\d)(?![\d.:])", self._hours, text
        )
        text = re.sub(r"第[(（]?(\d+)/(\d+)[)）]?([页頁])", r"第\1\3，共\2\3", text)
        # "最大生命+75"; but "+86 138 0000 0000" is a telephone and "T+0" a name.
        text = re.sub(r"(?<![A-Za-z\d+])\+(?=\d{1,3}(?:\.\d+)?(?!\d|[ -]\d))", "加", text)
        text = re.sub(r"(?<=\d)\+(?=[位例家人个個名种種款件台项項篇])", "多", text)
        # "2+1" and "100000+".
        text = re.sub(r"(?<=\d)\+(?![A-Za-z+])", "加", text)
        # "280元/人", "100公里/小时", "108/年" and "100光年/时"
        return re.sub(
            r"(\d ?[a-zA-Z$%²³一-鿿]{0,3})/"
            r"(?=[人天日月年次件吨噸斤个個只張张米盎小公平千克份晚位台秒周週]|[时時](?![间間]))",
            self._per,
            text,
        )

    def _names(self, text: str) -> str:
        """Numbers said digit by digit or in a way of their own: "转806", "9.5折", "9秒97", "买2送1", "RTX 4060"."""
        for what in (
            r"(?<=\d)()[转轉](\d{2,6})(?!\d)",
            r"(?<![A-Za-z])((?:RTX|GTX|RX) ?)(\d{3,4})(?!\d)",
            r"(?<=\d)(秒)(\d\d)(?!\d|[.:]\d)",
        ):
            text = re.sub(what, lambda m: m[0][: -len(m[2])] + self.digits(m[2]), text)
        text = re.sub(r"(?<![\d.])([1-9])\.([1-9])(?=折)", lambda m: self.digits(m[1] + m[2]), text)
        text = re.sub(r"([买買滿满])([1-9])([送减減赠贈])([1-9])(?!\d)", self._gift, text)
        # "18:00" after "周五" would be "五十八点".
        text = re.sub(r"((?:[周週]|星期)[一二三四五六日天]) ?(?=\d{1,2}[:：]\d\d)", r"\1，", text)
        text = re.sub(r"(体重[^\d\n]{0,4}\d+(?:\.\d+)?) ?(?:kg|KG|Kg)(?![A-Za-z/])", r"\1公斤", text)
        return re.sub(r"(?<=\d)\.00(?=元)", "", text)

    def _gift(self, m: re.Match[str]) -> str:
        return f"{m[1]}{self.digits(m[2])}{m[3]}{self.digits(m[4])}"

    def code(self, found: re.Match[str]) -> str:
        """As in "G4" and "CA1831航班". Trains, flights and roads say 幺 for 1."""
        letters, digits = found.groups()
        if found.string[: found.start()].endswith("第"):
            return found[0]
        if len(digits) < 3 and digits[0] != "0":
            return letters + self._said(digits)
        said = self.digits(digits)
        travels = re.match(r"次|航班|班机|班機|列[车車]|高[速铁鐵]|[动動][车車]|国道|國道", found.string[found.end() :])
        return letters + (said.replace("一", "幺") if travels else said)

    @staticmethod
    def _per(m: re.Match[str]) -> str:
        before, after = m[1], m.string[m.end() : m.end() + 2]
        if before.endswith(("月", "日")) or (before.endswith("年") and not before.endswith("光年")):
            return m[0]
        # "12/月" and "2020/年度" are no rate.
        if before[-1].isdigit() and (re.match(r"[月日]|年[度级級]", after) or re.match(r"\d", after[1:])):
            return m[0]
        return f"{before}每"

    def _hours(self, m: re.Match[str]) -> str:
        """The hours "1130-1530" are times only with a word for them before: "营业时间", "午", "晚"."""
        before = m.string[max(0, m.start() - 10) : m.start()]
        first, last = int(m[1] + m[2]), int(m[4] + m[5])
        word = re.search(r"[营營]业|[营營]業|[时時][间間]|[开開]放|[午晚早]", before)
        years = first // 100 in {19, 20} and last // 100 in {19, 20} and not re.search(r"[午晚早] ?$", before)
        if not word or years or first >= last:
            return m[0]
        return f"{m[1]}:{m[2]}{m[3]}{m[4]}:{m[5]}"

    def fixed(self, text: str) -> list[Found]:
        out = super().fixed(text)
        if TRADITIONAL.search(text):
            out = [place._replace(said=place.said.translate(TO_TRADITIONAL)) for place in out]
        return out

    def count(self, number: int, digits: str, before: str, after: str) -> str:
        if self._by_digits(number, digits, before, after):
            return self.digits(digits)
        if number >= 10**12:
            whole, rest = divmod(number, 10**8)
            less = "零" if 0 < rest < 10**7 else ""
            return f"{self.count(whole, '', '', '亿')}亿{less}{self.count(rest, '', '', '') if rest else ''}"
        if number == 2:
            if re.match(r"月(?!份)", after) and MONTHS.search(before):
                return "两个"
            two = re.match(OTHER, after) and not re.match(r"[，。！？；：）」』】》、…\s丨｜│|]", after)
            named = NAMED.search(before) and not re.match(r"[个個次天小名位倍]", after)
            return (
                "两"
                if two and not named and not re.search(r"第[\d、,，和至到~-]*$", before) and not SECOND.match(after)
                else "二"
            )
        if re.search(r"第[\d、,，和至到~-]*$", before) or number == 200 or NUMBERED.match(after):
            return self.language.say("%spellout-cardinal", number)
        return self.language.say("%spellout-cardinal-alternate2", number)

    def digits(self, digits: str) -> str:
        return "".join("零一二三四五六七八九"[int(d)] for d in digits)

    @staticmethod
    def _by_digits(number: int, digits: str, before: str, after: str) -> bool:
        """Years, birth years such as "90后" and numbers for calling."""
        if (
            digits.isdecimal()
            and re.match(r"期", after)
            and re.fullmatch(r"20\d{5}|[12]\d{4}", digits)
            and number % 100
        ):
            # An issue of a lottery has the year in front: "2020116期".
            return True
        if not digits.isdecimal() or re.search(r"第 ?$", before):
            return False
        if digits in CELLS and re.match(r"(?:[锂鋰]|充)?[电電]", after):
            return True
        # "教四楼204信息化室", "到11402会计实验室"
        if (
            number % 100
            and re.match(r"[^\s\d，。、；,.的个個]{1,12}(?:室|教室)", after)
            and (
                (len(digits) in {3, 4} and re.search(r"[楼樓层層栋棟]$", before))
                or (len(digits) in {4, 5} and re.search(r"[到在]$", before))
            )
        ):
            return True
        if len(digits) in {3, 4} and re.search(r"\d[栋棟幢]$", before) and re.match(r"室|号|號|\W|$", after):
            return True
        if re.search(r"公元前?$", before) and len(digits) > 2 and re.match(r"年|至|到|$|[-~～]", after):
            return True
        # A price is a count, but "房价2022新楼盘" has a year.
        if re.search(r"(?:[价價]值?|售|[仅僅只]需|只要)$", before) and not re.match(rf"{OTHER}(?<!元)", after):
            return False
        if (len(digits) == 2 and digits[1] != "0" and after.startswith("折")) or (
            digits in {"211", "985"}
            and re.match(r"(?:[、和与與/]\d{3})*(?:工程|[高院名]校|大[学學]|重[点點]|院校)", after)
        ):
            return True
        if digits in BRANDS and re.match(BRANDS[digits], after):
            return True
        if len(digits) in {3, 4} and re.match(r"[pP](?![A-Za-z])", after):
            return True
        # A room: "1709室"; an alarm number: "911呼叫".
        # (but "酒店有300室" is a count: a building, floor or letter must stand before it.)
        if len(digits) in {3, 4} and re.match(r"室|号房|號房", after):
            return bool(re.search(r"[栋棟幢座楼樓层層元厦廈院区區]$|[A-Za-z][- ]?$|\d-$", before)) or after[0] != "室"
        if digits == "911" and re.match(r"呼叫|报警|報警|事件|恐[怖袭襲]", after):
            return True
        if len(digits) == 4 and COPY.search(before) and 1900 <= number <= 2100:
            return True
        if len(digits) == 4 and 2100 < number < 5000 and number % 100 and YEARS.match(after):
            # A year of the future: "来到了3002年的高科技时代".
            return True
        if len(digits) == 4 and 1000 <= number <= 2100:
            if after.startswith("年"):
                year = not re.match(r"年[级級]", after) and (
                    (number > 1900 and number != 2000) or bool(YEARS.match(after))
                )
                # How long something takes is a count: "连续工作1000年".
                last = re.search(r"[工作活等待熬]$", before)
                # "工作2015年开始" is a year, "工作2015年了" is how long.
                if last and 1900 <= number <= 2100 and not re.match(r"年[了多个個]", after):
                    last = None
                return year and not last and not (number % 1000 == 0 and not YEARS.match(after))
            return number >= 1900 and bool(
                re.match(r"[款版届屆]|[赛賽]季|[财財]年|[-–—~～至到/] ?(?:19|20)?\d\d(?:年|[赛賽]季)", after)
                or (number % 100 and not COUNTED.match(after))
            )
        if len(digits) == 2 and re.match(r"[级級届屆]", after):
            return 70 <= number <= 99
        if len(digits) == 2 and after.startswith("年") and not re.search(r"(?:[民建][国國]|公元前?) ?$", before):
            return (
                70 <= number <= 99
                and YEARS.match(after) is not None
                and not after.startswith(("年代", "年的"))
                and not LONG.search(before)
            )
        if len(digits) == 3 and re.match(r" ?[国國省县縣]道", after):
            return True
        if len(digits) == 2 and re.match(r"(?:[、和与與/]\d[05])*[后後](?!来|來|天|年)", after):
            return digits[1] in "05" and (number >= 50 or number < 20)
        # 12306 needs a word of calling near it, or brackets alone: "价格是12306元" is a count.
        if digits == "12306":
            return bool(
                re.search(r"[电電][话話]|[热熱][线線]|[拨撥]打?|打|[网網]站|客服|[报報]警$", before[-8:] + after[:6])
                or (re.search(r"[(（\[【]$", before) and re.match(r"[)）\]】]", after))
            )
        return digits in {"110", "119", "120", "122", "12315", "12345"} and bool(
            re.search(r"[拨撥]打?|打|[报報]警|[热熱][线線]|[电電][话話]", before)
        )

    def half_of_day(self, hour: int) -> str:
        return next(
            name for end, name in ((5, "凌晨"), (12, "上午"), (13, "中午"), (18, "下午"), (24, "晚上")) if hour < end
        )

    def season(self, a: str, b: str) -> str:
        return self.digits(a) + self.digits(b)

    def _range(self, m: re.Match[str], before: str, after: str, first: str, last: str) -> str:
        a, b = m["a"], m["b"]
        if (
            not (first or last or NAMED_COUNT.match(after))
            and all(re.fullmatch(r"19\d\d|20[0-4]\d", n) for n in (a, b))
            and a < b
        ) or (
            # The life of a person in brackets: "（Tyrus Cobb, 1886-1961）".
            re.fullmatch(r"1[0-8]\d\d", a)
            and re.fullmatch(r"1\d\d\d|20[0-4]\d", b)
            and 0 < int(b) - int(a) < 120
            and re.match(r" ?[)）]", after)
            and re.search(r"[(（,，] ?$", before)
        ):
            return self.digits(a) + self.to + self.digits(b)
        if not last and m["to"] in DASH and re.search(r"第$", before) and a[0] != "0" and float(b) < float(a):
            return f"{super().count(int(a), a, '', '')}{self.hyphen}{super().count(int(b), b, '', '')}"
        return super()._range(m, before, after, first, last)

    def _scored(self, m: re.Match[str], after: str) -> bool:
        # "领先2-3个百分点" is a range.
        return super()._scored(m, after) and not COUNTED.match(after)

    def below_zero(self, said: str, unit: str) -> str:
        return ("零下" if unit in {"°C", "°", "°F"} else self.minus) + said

    def time(self, hour: int, minute: int, second: str | None) -> str:
        said = f"{self.count(hour, '', '', '点')}点"
        if minute or second:
            said += f"{'零' if 0 < minute < 10 else ''}{self.count(minute, '', '', '月')}分"
        return said + (f"{self.count(int(second), '', '', '月')}秒" if second else "")

    def fraction(self, a: int, b: int) -> str:
        return f"{self.count(b, '', '', '')}分之{self.count(a, '', '', '')}"
