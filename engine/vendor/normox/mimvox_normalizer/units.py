"""Units that CLDR has no words for: a kilovolt is built from a volt, a terawatt-hour from a kilowatt-hour."""

PREFIXES = {
    "": {
        "kilo": "kilo", "mega": "mega", "giga": "giga", "tera": "tera",
        "milli": "milli", "micro": "micro", "nano": "nano", "pico": "pico",
    },
    "cs": {"milli": "mili", "micro": "mikro", "pico": "piko"},
    "de": {"micro": "mikro", "pico": "piko"},
    "es": {"milli": "mili"},
    "fr": {"mega": "méga", "tera": "téra"},
    "it": {"kilo": "chilo"},
    "pl": {"milli": "mili", "micro": "mikro", "pico": "piko"},
    "pt": {"kilo": "quilo", "milli": "mili"},
    "tr": {"milli": "mili", "micro": "mikro", "pico": "piko"},
    "ru": {
        "kilo": "кило", "mega": "мега", "giga": "гига", "tera": "тера",
        "milli": "милли", "micro": "микро", "nano": "нано", "pico": "пико",
    },
    "uk": {
        "kilo": "кіло", "mega": "мега", "giga": "гіга", "tera": "тера",
        "milli": "мілі", "micro": "мікро", "nano": "нано", "pico": "піко",
    },
}  # fmt: skip
# New unit: the unit it is built from, the prefix that one has, the new prefix, and how people write it.
BUILT = {
    "electric-kilovolt": ("electric-volt", "", "kilo", ("kV", "KV", "кВ")),
    "electric-millivolt": ("electric-volt", "", "milli", ("mV", "мВ")),
    "electric-microfarad": ("electric-farad", "", "micro", ("µF", "uF", "мкФ")),
    "electric-nanofarad": ("electric-farad", "", "nano", ("nF", "нФ")),
    "electric-picofarad": ("electric-farad", "", "pico", ("pF", "пФ")),
    "electric-kilohm": ("electric-ohm", "", "kilo", ("kΩ", "кОм")),
    "energy-megajoule": ("energy-kilojoule", "kilo", "mega", ("MJ", "МДж")),
    "energy-megawatt-hour": ("energy-kilowatt-hour", "kilo", "mega", ("MWh", "МВт·год", "МВт·ч")),
    "energy-gigawatt-hour": ("energy-kilowatt-hour", "kilo", "giga", ("GWh", "ГВт·год", "ГВт·ч")),
    "energy-terawatt-hour": ("energy-kilowatt-hour", "kilo", "tera", ("TWh", "ТВт·год", "ТВт·ч")),
    "mass-nanogram": ("mass-gram", "", "nano", ("ng", "нг")),
    "volume-microliter": ("volume-milliliter", "milli", "micro", ("µl", "µL", "мкл")),
    "concentr-millimole": ("concentr-mole", "", "milli", ("mmol", "ммоль")),
}
# More ways to write the units that CLDR has.
WRITTEN = {
    "frequency-hertz": ("hz", "гц"),
    "torque-newton-meter": ("Nm", "Нм", "Н·м"),
    "energy-kilowatt-hour": ("кВт·год", "кВт*год", "кВт·ч", "кВт*ч"),
    "mass-microgram": ("µg",),
    "length-micrometer": ("µm",),
    "duration-microsecond": ("µs",),
}
# Cyrillic texts have Latin short forms too. One letter alone is too often something else.
LATIN = {
    "length-millimeter": ("mm",), "length-centimeter": ("cm",), "length-kilometer": ("km",),
    "length-nanometer": ("nm",), "area-square-centimeter": ("cm²",), "area-square-meter": ("m²",),
    "area-square-kilometer": ("km²",), "volume-cubic-meter": ("m³",), "volume-cubic-centimeter": ("cm³",),
    "volume-milliliter": ("ml",), "mass-kilogram": ("kg",), "mass-milligram": ("mg",),
    "electric-milliampere": ("mA",), "electric-ohm": ("Ω",), "power-kilowatt": ("kW",), "power-megawatt": ("MW",),
    "energy-kilowatt-hour": ("kWh",), "energy-kilojoule": ("kJ",), "energy-kilocalorie": ("kcal",),
    "pressure-kilopascal": ("kPa",), "pressure-megapascal": ("MPa",), "pressure-hectopascal": ("hPa",),
    "frequency-hertz": ("Hz", "hz"), "frequency-kilohertz": ("kHz",), "frequency-megahertz": ("MHz",),
    "frequency-gigahertz": ("GHz",), "digital-kilobyte": ("KB", "kB"), "digital-megabyte": ("MB",),
    "digital-gigabyte": ("GB",), "digital-terabyte": ("TB",), "speed-kilometer-per-hour": ("km/h",),
    "speed-meter-per-second": ("m/s",), "graphics-megapixel": ("Mpx", "MP"), "graphics-pixel": ("px",),
    "duration-millisecond": ("ms",),
}  # fmt: skip
# CLDR knows only four forms of the farad. It has the endings of the volt.
FARAD = {"cs": ("volt", "farad"), "pl": ("wolt", "farad"), "ru": ("вольт", "фарад"), "tr": ("volt", "farad"),
         "uk": ("вольт", "фарад")}  # fmt: skip


def _with(prefix: str, before: str, form: str) -> str:
    """Put the prefix in place of the one before, and keep the capital letter of a German noun."""
    if not form.lower().startswith(before):
        return ""
    said = prefix + form[len(before) :].lower()
    return said[0].upper() + said[1:] if form[0].isupper() else said


def built(code: str, units: dict[str, dict]) -> dict[str, dict]:
    """The units of BUILT in one language, in the form of `Language.units`."""
    if code != "en" and code not in PREFIXES:
        return {}
    prefixes = PREFIXES[""] | PREFIXES.get(code, {})
    cyrillic = code in {"ru", "uk"}
    out = {}
    for name, (base, had, prefix, shorts) in BUILT.items():
        unit = units.get("electric-volt" if base == "electric-farad" and code in FARAD else base)
        if name in units or not unit:
            continue
        forms = unit["forms"]
        if base == "electric-farad" and code in FARAD:
            old, new = FARAD[code]
            forms = {count: form.replace(old, new) for count, form in forms.items()}
        # Italian has "chilowattora" and "kilojoule".
        first = next(iter(forms.values())).lower()
        before = next((said for said in (prefixes.get(had, ""), had) if first.startswith(said)), had)
        forms = {count: _with(prefixes[prefix], before, form) for count, form in forms.items()}
        if all(forms.values()):
            gender = unit["gender"] or units["electric-volt"]["gender"]
            written = [short for short in shorts if cyrillic or short.isascii() or short[0] in "µk"]
            out[name] = {"gender": gender, "short": written, "forms": forms}
    return out


def written(code: str, units: dict[str, dict]) -> dict[str, list[str]]:
    """More short forms: short form -> names of units."""
    if code != "en" and code not in PREFIXES:
        return {}
    tables = (WRITTEN, LATIN) if code in {"ru", "uk"} else (WRITTEN,)
    return {short: [name] for table in tables for name, shorts in table.items() if name in units for short in shorts}
