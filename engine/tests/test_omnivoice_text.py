import importlib.util
from pathlib import Path

import pytest

_path = Path(__file__).resolve().parents[1] / "src" / "mimvox_engine" / "backends" / "omnivoice_text.py"
_spec = importlib.util.spec_from_file_location("omnivoice_text_under_test", _path)
text = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(text)


@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("8–15 people", "en", "8 to 15 people"),
        ("8 — 15", "en", "8 to 15"),
        ("8–15 людей", "uk", "від 8 до 15 людей"),
        ("8–15 Personen", "de", "8 bis 15 Personen"),
        ("8–15", "ja", "8–15"),
        ("2024-11-29", "en", "2024-11-29"),
    ],
)
def test_a_range_of_numbers_is_read_as_a_range(raw, lang, spoken):
    assert text._ranges(raw, lang) == spoken


@pytest.mark.skipif(text._n2w is None, reason="num2words is not installed")
def test_spelled_numbers_have_no_commas():
    assert text.normalize("at 8,850 metres, 8–15 people", "en") == (
        "at eight thousand eight hundred and fifty metres, eight to fifteen people"
    )


needs_num2words = pytest.mark.skipif(text._n2w is None, reason="num2words is not installed")


@needs_num2words
@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("V roce 2026. Potom", "cs", "V roce dva tisíce dvacet šest. Potom"),
        ("Es war 28. Dann", "de", "Es war achtundzwanzig. Dann"),
        ("Fue en 2026. Luego", "es", "Fue en dos mil veintiséis. Luego"),
        ("C'était en 1998. Puis", "fr", "C'était en mille neuf cent quatre-vingt-dix-huit. Puis"),
        ("Это 2026. Потом", "ru", "Это две тысячи двадцать шесть. Потом"),
        ("번호는 28. A", "ko", "번호는 이십팔. A"),
    ],
)
def test_a_number_that_ends_a_sentence_is_read_whole(raw, lang, spoken):
    assert text.normalize(raw, lang) == spoken


@needs_num2words
@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("28. října 1918", "cs", "dvacátého osmého října tisíc devětset osmnáct"),
        ("28.10.2026", "cs", "dvacátého osmého října dva tisíce dvacet šest"),
        ("2026-10-21", "sk", "dvadsiateho prvého októbra dvetisícdvadsaťšesť"),
        ("28 października 1918 roku", "pl", "dwudziestego ósmego października tysiąc dziewięćset osiemnastego roku"),
        ("w 2026 r. Potem", "pl", "w dwa tysiące dwudziestym szóstym roku. Potem"),
        ("28 октября 1918 г.", "ru", "двадцать восьмого октября тысяча девятьсот восемнадцатого года."),
        ("28.10.2026", "uk", "двадцять восьмого жовтня дві тисячі двадцять шостого року"),
        ("am 28. Oktober 1918", "de", "am achtundzwanzigsten Oktober neunzehnhundertachtzehn"),
        ("vom 3. bis 5. Mai", "de", "vom dritten bis fünften Mai"),
        ("1er janvier", "fr", "premier janvier"),
        ("2026. október 28-án", "hu", "kétezer-huszonhat október huszonnyolcadikán"),
        ("28 oktober 1918", "sv", "tjugoåttonde oktober nittonhundraarton"),
        ("28/10/2026", "ca", "vint-i-vuit d'octubre de dos mil vint-i-sis"),
        ("10/28/2026", "en", "October twenty-eighth, twenty twenty-six"),
        ("28/10/2026", "bg", "28/10/2026"),
    ],
)
def test_a_date_is_read_as_a_date(raw, lang, spoken):
    assert text.normalize(raw, lang) == spoken


@needs_num2words
@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("v 17:45 a v 9:00", "cs", "v sedmnáct čtyřicet pět a v devět hodin"),
        ("um 17:45 Uhr", "de", "um siebzehn Uhr fünfundvierzig"),
        ("à 1h05", "fr", "à une heure cinq"),
        ("o 17:45", "pl", "o siedemnastej czterdzieści pięć"),
        ("17:45", "ja", "十七時四十五分"),
        ("о 0:39", "uk", "о нуль тридцять дев'ять"),
        ("3:2", "cs", "tři dva"),
    ],
)
def test_a_time_is_read_without_the_colon(raw, lang, spoken):
    assert text.normalize(raw, lang) == spoken


@needs_num2words
@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("4,5", "cs", "čtyři celé pět"),
        ("2,05", "tr", "iki virgül sıfır beş"),
        ("4,5", "vi", "bốn phẩy năm"),
        ("1.250.000", "de", "eine Million zweihundertfünfzigtausend"),
        ("3.500", "es", "tres mil quinientos"),
        ("2.0.1", "cs", "dva nula jedna"),
        ("10–20 людей", "uk", "від десяти до двадцяти людей"),
        ("10–21 osób", "pl", "od dziesięciu do dwudziestu jeden osób"),
        ("the 1990s", "en", "the nineteen nineties"),
    ],
)
def test_decimals_groups_and_ranges(raw, lang, spoken):
    assert text.normalize(raw, lang) == spoken


@needs_num2words
@pytest.mark.parametrize(
    ("raw", "lang", "spoken"),
    [
        ("ve 20. století", "cs", "ve dvacátém století"),
        ("v 19. a 20. století", "cs", "v devatenáctém a dvacátém století"),
        ("ve 3. patře", "cs", "ve třetím patře"),
        ("do 9. třídy", "cs", "do deváté třídy"),
        ("7. kapitolu", "cs", "sedmou kapitolu"),
        ("po 2. světové válce", "cs", "po druhé světové válce"),
        ("5.–7. května", "cs", "pátého–sedmého května"),
        ("do 9. triedy", "sk", "do deviatej triedy"),
        ("do 3. klasy", "pl", "do trzeciej klasy"),
        ("im 20. Jahrhundert", "de", "im zwanzigsten Jahrhundert"),
        ("det 20. århundrede", "da", "det tyvende århundrede"),
        ("le 20e siècle", "fr", "le vingtième siècle"),
        ("3-я глава", "ru", "третья глава"),
        ("0. abc", "pl", "zero. abc"),
    ],
)
def test_an_ordinal_agrees_with_its_noun(raw, lang, spoken):
    assert text.normalize(raw, lang) == spoken
