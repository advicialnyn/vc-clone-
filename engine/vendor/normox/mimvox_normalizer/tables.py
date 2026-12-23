"""Reads the parts of Unicode CLDR that a language needs into one small file, languages/<code>/cldr.json."""

import json
import re
import urllib.request
import xml.etree.ElementTree as ET
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from pathlib import Path

CLDR = "release-49"
SOURCE = f"https://raw.githubusercontent.com/unicode-org/cldr/{CLDR}/common"
INHERITED = "↑↑↑"
RULE = re.compile(r"(-x|x[.,]x|0[.,]x|Inf|NaN|[\d,]+)(?:/(\d+))?(>*): ?(.*);$")


def clean(text: str) -> str:
    """One kind of apostrophe and of space, without stress marks and soft hyphens."""
    text = text.replace("ʼ", "'").replace("’", "'").replace("­", "").replace("́", "")
    return re.sub(r"\s+", " ", text).strip()


def fetch(code: str, folder: Path) -> None:
    """Download the three CLDR files of a language."""
    for part, name in (("rbnf", code), ("main", code), ("main", "root"), ("supplemental", "plurals")):
        target = folder / part / f"{name}.xml"
        if not target.exists():
            target.parent.mkdir(parents=True, exist_ok=True)
            with urllib.request.urlopen(f"{SOURCE}/{part}/{name}.xml", timeout=60) as reply:
                target.write_bytes(reply.read())


def number_rules(path: Path) -> dict[str, dict]:
    """The rules that write numbers: name -> {"int": [[from, divisor, text]], "dec": text}."""
    sets: dict[str, dict] = {}
    current: dict | None = None
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if re.fullmatch(r"%%?[\w-]+:", line):
            current = sets.setdefault(line[:-1], {"int": []})
        elif current is not None and (found := RULE.match(line)):
            start, radix, lower, body = found.groups()
            body = body.removeprefix("'")
            if start in {"x.x", "x,x"}:
                current["dec"] = body
            elif start[0].isdigit() and "x" not in start:
                first, base, power = int(start.replace(",", "")), int(radix or 10), 0
                while first and base ** (power + 1) <= first:
                    power += 1
                current["int"].append([first, base ** max(0, power - len(lower)), body])
    for rules in sets.values():
        rules["int"].sort()
    return sets


def plural_rules(path: Path, code: str) -> dict[str, str]:
    for group in ET.parse(path).getroot().iter("pluralRules"):  # noqa: S314
        if code in (group.get("locales") or "").split():
            return {
                rule.get("count", ""): (rule.text or "").split("@")[0].strip()
                for rule in group.iter("pluralRule")
                if rule.get("count") != "other"
            }
    return {}


def units(root: ET.Element, base: ET.Element | None = None) -> dict[str, dict]:
    """Name -> {"gender", "short": [...], "forms": {"count|case": text}}.

    "↑↑↑" inherits: a long pattern from the long one without a case, then from the short one; a short pattern from the
    root file. Words come only from the language's own file; the root file gives symbols such as "h".
    """
    long: dict[str, dict[tuple[str, str], str]] = {}
    short: dict[str, dict[str, str]] = {}
    gender: dict[str, str] = {}
    for length in root.iter("unitLength"):
        width = length.get("type")
        for unit in length.iter("unit"):
            name = unit.get("type", "")
            if width == "long" and (found := unit.find("gender")) is not None:
                gender[name] = found.text or ""
            for pattern in unit.iter("unitPattern"):
                if width == "long":
                    long.setdefault(name, {})[pattern.get("count", ""), pattern.get("case") or ""] = pattern.text or ""
                elif width == "short":
                    short.setdefault(name, {})[pattern.get("count", "")] = pattern.text or ""
    symbols: dict[str, dict[str, str]] = {}
    for length in base.iter("unitLength") if base is not None else ():
        if length.get("type") == "short":
            for unit in length.iter("unit"):
                for pattern in unit.iter("unitPattern"):
                    symbols.setdefault(unit.get("type", ""), {})[pattern.get("count", "")] = pattern.text or ""

    def symbol(name: str, count: str) -> str:
        own = short.get(name, {}).get(count, INHERITED)
        if own != INHERITED:
            return own
        root_forms = symbols.get(name, {})
        return root_forms.get(count) or root_forms.get("other", "")

    out: dict[str, dict] = {}
    for name, patterns in sorted(long.items()):
        forms = {}
        for (count, case), own in patterns.items():
            text = patterns.get((count, ""), INHERITED) if own == INHERITED and case else own
            if text == INHERITED:
                text = short.get(name, {}).get(count, "")
            if text.startswith("{0}"):
                forms[f"{count}|{case}"] = clean(text.replace("{0}", ""))
        shorts = []
        for count in short.get(name, {}) or symbols.get(name, {}):
            text = symbol(name, count)
            if "{0}" in text and (written := clean(text.replace("{0}", ""))) not in shorts:
                shorts.append(written)
        if forms and shorts:
            out[name] = {"gender": gender.get(name, ""), "short": shorts, "forms": forms}
    return out


def scales(root: ET.Element) -> dict[str, int]:
    """Short words for thousands and millions."""
    out = {}
    for length in root.iter("decimalFormatLength"):
        if length.get("type") == "short":
            for pattern in length.iter("pattern"):
                text = clean(re.sub(r"'(.*?)'", r"\1", pattern.text or ""))
                if re.fullmatch(r"0 \D+", text):
                    out[text[2:].rstrip(".")] = int(pattern.get("type", "0"))
    return out


def calendar(root: ET.Element) -> dict:
    gregorian = next(c for c in root.iter("calendar") if c.get("type") == "gregorian")
    months = {
        int(month.get("type", "0")): clean(month.text or "")
        for context in gregorian.iter("monthContext")
        if context.get("type") == "format"
        for width in context.iter("monthWidth")
        if width.get("type") == "wide"
        for month in width.iter("month")
    }
    date = next(
        pattern.text or ""
        for length in gregorian.iter("dateFormatLength")
        if length.get("type") == "long"
        for pattern in length.iter("pattern")
    )
    return {"months": [months[m] for m in range(1, 13)], "date": clean(date.replace("'", ""))}


def read(code: str, folder: Path) -> dict:
    root = ET.parse(folder / "main" / f"{code}.xml").getroot()  # noqa: S314
    plurals = folder / "supplemental" / "plurals.xml"
    comma = next(
        mark.text
        for symbols in root.iter("symbols")
        if symbols.get("numberSystem") == "latn"
        for mark in symbols.iter("decimal")
    )
    return {
        "numbers": number_rules(folder / "rbnf" / f"{code}.xml"),
        "plurals": plural_rules(plurals, code) if plurals.exists() else {},
        "units": units(root, ET.parse(base).getroot() if (base := folder / "main" / "root.xml").exists() else None),  # noqa: S314
        "scales": scales(root),
        "decimal": comma,
        **calendar(root),
    }


def write(code: str, folder: Path, target: Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(read(code, folder), ensure_ascii=False, indent=1)
    target.write_text(re.sub(r"\[\n\s+(\d+),\n\s+(\d+),\n\s+(\".*\")\n\s+\]", r"[\1, \2, \3]", text) + "\n", "utf-8")
