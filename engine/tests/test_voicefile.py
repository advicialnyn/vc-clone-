import json
import pickle
from pathlib import Path

import numpy as np
import pytest
from mimvox_engine import voicefile
from mimvox_engine.voicefile import CENTROIDS, VECTORS, NotAVoice

CONFIG = [1025, 32, 192, 192, 768, 2, 6, 3, 0, "1", [3, 7, 11], [[1, 3, 5]] * 3, [10, 8, 2, 2], 512, [16, 16, 4, 4]]
CONFIG += [109, 256, 40000]
ABOUT = {"config": CONFIG, "f0": 1, "version": "v2", "vocoder": "HiFi-GAN", "nprobe": 1}


def voice(path: Path, about=ABOUT, **more) -> Path:
    rng = np.random.default_rng(1)
    model = {"dec.conv.weight": rng.random((3, 4, 5)).astype(np.float16), "emb_g.weight": np.ones((1, 2), np.float32)}
    index = {VECTORS: rng.random((9, 768)).astype(np.float32), CENTROIDS: rng.random((2, 768)).astype(np.float32)}
    voicefile.write(path, model, {**index, **more}, about)
    return path


def with_header(path: Path, change) -> Path:
    raw = path.read_bytes()
    length = int.from_bytes(raw[:8], "little")
    header = json.loads(raw[8 : 8 + length])
    change(header)
    head = json.dumps(header).encode()
    path.write_bytes(len(head).to_bytes(8, "little") + head + raw[8 + length :])
    return path


def test_the_numbers_come_back_as_they_were(tmp_path):
    path = voice(tmp_path / "a.voice")
    model, about = voicefile.read(path)
    index, _ = voicefile.read(path, index=True)
    assert about == ABOUT
    assert sorted(model) == ["dec.conv.weight", "emb_g.weight"]
    assert sorted(index) == [CENTROIDS, VECTORS]
    expected = np.random.default_rng(1).random((3, 4, 5)).astype(np.float16)
    assert model["dec.conv.weight"].dtype == np.float16
    assert np.array_equal(model["dec.conv.weight"], expected)
    again = voice(tmp_path / "b.voice")
    assert again.read_bytes() == path.read_bytes(), "the same voice would be sent twice"


class Payload:
    def __init__(self, mark: Path):
        self.mark = mark

    def __reduce__(self):
        return Path.touch, (self.mark,)


@pytest.mark.parametrize("before", [b"", (64).to_bytes(8, "little")])
def test_a_pickle_does_not_run(tmp_path, before):
    mark, path = tmp_path / "ran", tmp_path / "a.voice"
    path.write_bytes(before + pickle.dumps(Payload(mark)) * 9)
    with pytest.raises(NotAVoice):
        voicefile.read(path)
    assert not mark.exists()


@pytest.mark.parametrize(
    "change",
    [
        lambda h: h.pop("__metadata__"),
        lambda h: h["emb_g.weight"].update(dtype="O"),
        lambda h: h["emb_g.weight"].update(data_offsets=[0, 1 << 40]),
        lambda h: h["emb_g.weight"].update(data_offsets=[-8, 0]),
        lambda h: h["emb_g.weight"].update(shape=[1 << 40, 2]),
        lambda h: h["emb_g.weight"].update(shape=[1, 1, 1, 1, 2]),
        lambda h: h["emb_g.weight"].update(shape="12"),
        lambda h: h.update({f"x{n}": h["emb_g.weight"] for n in range(5000)}),
    ],
)
def test_a_list_that_does_not_fit_the_file_is_refused(tmp_path, change):
    path = with_header(voice(tmp_path / "a.voice"), change)
    with pytest.raises(NotAVoice):
        voicefile.read(path)


@pytest.mark.parametrize(
    "about",
    [
        {**ABOUT, "config": CONFIG[:-1]},
        {**ABOUT, "config": [1 << 40, *CONFIG[1:]]},
        {**ABOUT, "config": [*CONFIG[:-1], 40001]},
        {**ABOUT, "config": [*CONFIG[:9], "os.system", *CONFIG[10:]]},
        {**ABOUT, "version": "v3"},
        {**ABOUT, "vocoder": "eval"},
        {**ABOUT, "nprobe": 0},
        {**ABOUT, "nprobe": True},
        {**ABOUT, "path": "/etc/passwd"},
        [],
    ],
)
def test_settings_no_voice_has_are_refused_on_both_sides(tmp_path, about):
    with pytest.raises(NotAVoice):
        voice(tmp_path / "a.voice", about)
    path = with_header(voice(tmp_path / "b.voice"), lambda h: h["__metadata__"].update(voice=json.dumps(about)))
    with pytest.raises(NotAVoice):
        voicefile.read(path)


@pytest.mark.parametrize(
    "index",
    [
        {VECTORS: np.ones((9, 5), np.float32)},
        {VECTORS: np.full((9, 768), np.nan, np.float32)},
        {CENTROIDS: np.ones((2, 5), np.float32)},
    ],
)
def test_an_index_of_another_width_or_without_numbers_is_refused(tmp_path, index):
    path = voice(tmp_path / "a.voice", **index)
    with pytest.raises(NotAVoice):
        voicefile.read(path, index=True)


def test_one_cut_short_is_refused(tmp_path):
    path = voice(tmp_path / "a.voice")
    path.write_bytes(path.read_bytes()[:-5000])
    with pytest.raises(NotAVoice):
        voicefile.read(path, index=True)
