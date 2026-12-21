"""``voices.design``: a take in a new voice made from a description, kept as a voice with ``voices.import``."""

from __future__ import annotations

import asyncio
import difflib
import itertools
import json
import logging
import math
import re
import time
from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from . import accent, aio, backends, config, dubmix, licence, pathcheck, reflang, tts, voices, watermark
from .backends import SynthParams, names, native
from .backends.clone import DOTS
from .backends.holos import HOLOS
from .backends.omnivoice import OMNIVOICE
from .dataset import reference, store
from .dataset._audio import read_audio
from .i18n import t
from .redub import langs
from .registry import Context, EngineError, failure, method

log = logging.getLogger("mimvox.design")

KEEP = 40
TRIES = 3
CLEAR = 0.6
HOLOS_WAIT_S = 120.0
HEARD_MIN = 30
HEAR_S = 12.0
DESCRIPTION_MAX = 400
# VoxCPM2 takes came out anywhere from -30 to -42 LUFS, OmniVoice ones at -23 to -25.
LOUDNESS = -23.0
LOUDNESS_RANGE = (-40.0, -10.0)
PEAK_DBFS = -1.0
# What a voice says in English before dots.tts speaks another language in it.
TIMBRE_TEXT = (
    "Every morning I walk down to the harbour and watch the boats come in. The air smells of salt and fresh bread, and "
    "for a little while nothing else matters."
)
# Where no recording is bundled, a designer reads the first in a voice of its own for the pronunciation, and dots.tts
# the second in the voice: reading the same text as its prompt, it garbled the first words.
SENTENCES = {
    "de": (
        (
            "Jeden Morgen gehe ich hinunter zum Hafen und sehe zu, wie die Boote hereinkommen. Die Luft riecht nach "
            "Salz und frischem Brot."
        ),
        (
            "Als der Regen endlich aufhörte, öffneten wir alle Fenster, kochten eine Kanne Tee und redeten, bis es "
            "draußen dunkel war."
        ),
    ),
    "en": (
        "Every morning I walk down to the harbour and watch the boats come in. The air smells of salt and fresh bread.",
        (
            "When the rain finally stopped, we opened all the windows, made a pot of tea and talked until it was dark "
            "outside."
        ),
    ),
    "es": (
        "Cada mañana bajo al puerto y miro cómo llegan los barcos. El aire huele a sal y a pan recién hecho.",
        (
            "Cuando por fin dejó de llover, abrimos todas las ventanas, preparamos una tetera y hablamos hasta que se "
            "hizo de noche."
        ),
    ),
    "fr": (
        "Chaque matin, je descends au port et je regarde les bateaux rentrer. L'air sent le sel et le pain frais.",
        (
            "Quand la pluie s'est enfin arrêtée, nous avons ouvert toutes les fenêtres, préparé du thé et parlé "
            "jusqu'à la tombée de la nuit."
        ),
    ),
    "it": (
        (
            "Ogni mattina scendo al porto e guardo le barche che rientrano. L'aria profuma di sale e di pane appena "
            "sfornato."
        ),
        (
            "Quando finalmente smise di piovere, aprimmo tutte le finestre, preparammo del tè e parlammo finché fuori "
            "non fu buio."
        ),
    ),
    "ja": (
        "毎朝、私は港まで歩いて、船が戻ってくるのを眺めます。空気は潮と焼きたてのパンの香りがします。",
        "雨がやっとやんだので、私たちは窓を全部開けて、お茶をいれ、外が暗くなるまで話し続けました。",
    ),
    "ko": (
        "매일 아침 나는 항구로 걸어 내려가 배들이 들어오는 것을 바라봅니다. 공기에서 소금과 갓 구운 빵 냄새가 납니다.",
        "마침내 비가 그치자 우리는 창문을 모두 열고 차를 끓인 뒤, 밖이 어두워질 때까지 이야기를 나눴습니다.",
    ),
    "pt": (
        "Todas as manhãs desço até o porto e vejo os barcos chegarem. O ar cheira a sal e a pão fresco.",
        (
            "Quando a chuva finalmente parou, abrimos todas as janelas, fizemos um bule de chá e conversamos até "
            "escurecer lá fora."
        ),
    ),
    "ru": (
        "Каждое утро я спускаюсь к гавани и смотрю, как возвращаются лодки. Воздух пахнет солью и свежим хлебом.",
        "Когда дождь наконец закончился, мы открыли все окна, заварили чай и разговаривали, пока на улице не стемнело.",
    ),
    "zh": (
        "每天早上，我都会走到港口，看着渔船一艘艘回来。空气里有海盐和新鲜面包的味道。",
        "雨终于停了，我们打开所有的窗户，泡了一壶茶，一直聊到外面天黑。",
    ),
}
# VoxCPM2's hum stood 11-15 dB over the neighbouring bands in 3 takes of 11; the other 8 at most 8 dB.
HUM_DB = 10.0

_running: list[asyncio.Task[dict[str, Any]] | None] = [None]


def _designer(model: Any, lang: str, exact: bool = True) -> backends.TtsBackend:
    if model in (None, "", "auto"):
        found = [b for b in backends.selectable() if not backends.missing_designers(b, lang, exact)]
        if best := backends.best_designers(found, lang):
            return best[0]
        raise EngineError(
            "not_ready",
            backends.commercial_advice(lang, design=True)
            or t("design.no_model_for_language", language=names.name(lang)),
        )
    backend = tts.named_model(model, lang, design=True)
    if not backend.designs:
        labels = " or ".join(b.label for b in backends.all_backends() if b.designs and not b.blocked())
        raise EngineError("bad_request", t("design.model_cannot_design", model=backend.label, models=labels))
    if missing := backends.missing_designers(backend, lang, exact):
        raise EngineError("not_ready", t("tts.model_not_installed", model=missing[0].label))
    return backend


def _text(params: dict[str, Any], key: str, limit: int | None, required: bool) -> str:
    value = params.get(key) or ""
    if not isinstance(value, str):
        raise EngineError("bad_request", f"'{key}' must be a string")
    value = " ".join(value.split())
    if required and not value:
        raise EngineError("bad_request", f"'{key}' must be a non-empty string")
    if limit is not None and len(value) > limit:
        raise EngineError("bad_request", t("design.description_too_long", limit=limit))
    return value


def folder(data: config.DataDir) -> Path:
    return data.root / "design"


TAKE_ID = re.compile(r"\d{8}-\d{6}-\d{9}")


def _new_take(root: Path) -> Path:
    now = time.time_ns()
    take = root / f"{time.strftime('%Y%m%d-%H%M%S', time.localtime(now / 1e9))}-{now % 10**9:09d}"
    take.mkdir(parents=True)
    return take


def _prune(root: Path) -> None:
    takes = sorted((p for p in root.iterdir() if p.is_dir()), key=lambda p: p.name, reverse=True)
    for old in takes[KEEP:]:
        pathcheck.remove_tree(old, ignore_errors=True)


def _read(take: Path) -> dict[str, Any] | None:
    try:
        meta = json.loads((take / "take.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    paths = {k: take / meta[k] for k in ("path", "reference") if isinstance(meta.get(k), str)}
    if "path" not in paths or "reference" not in paths or not all(p.is_file() for p in paths.values()):
        return None
    d = take.name
    when = f"{d[0:4]}-{d[4:6]}-{d[6:8]} {d[9:11]}:{d[11:13]}:{d[13:15]}"
    return {
        **meta,
        "id": d,
        "when": when,
        **{k: str(p) for k, p in paths.items()},
        "not_commercial": licence.not_commercial(meta.get("model")),
        "licence": licence.read_label(meta.get("licence")),
    }


def designer(data: config.DataDir, path: Path) -> str | None:
    """Blocking. The model that designed ``path``, a take's ``reference``; ``unknown`` for HolosTTS's reading of it.
    None: the file itself has to tell."""
    root = folder(data)
    take = next((p for p in path.parents if pathcheck.same(p.parent, root)), None) if root.is_dir() else None
    if take is None:
        return None
    try:
        meta = json.loads((take / "take.json").read_text(encoding="utf-8"))
        model, reference, exact = meta.get("model"), take / meta["reference"], meta.get("exact_stress")
    except (OSError, ValueError, AttributeError, KeyError, TypeError):
        return licence.UNKNOWN
    if pathcheck.same(path, reference):
        return model if isinstance(model, str) else licence.UNKNOWN
    spoken = isinstance(meta.get("path"), str) and pathcheck.same(path, take / meta["path"])
    return licence.UNKNOWN if exact and spoken else None


def _save(take: Path, meta: dict[str, Any]) -> dict[str, Any]:
    (take / "take.json").write_text(json.dumps(meta, ensure_ascii=False, indent=1), encoding="utf-8")
    _prune(take.parent)
    out = _read(take)
    if out is None:
        raise EngineError("internal", t("design.take_not_kept"))
    return out


def said(text: str, heard: str) -> float:
    """How well what Whisper heard matches ``text`` (0..1), letters and digits only. Whisper hears one stretch of a
    long take, so the stretch is matched against the part of the text it fits best; less than HEARD_MIN letters heard
    counts for less."""
    norm = lambda s: "".join(ch for ch in s.casefold() if ch.isalnum())  # noqa: E731
    a, b = norm(text), norm(heard)
    if not a or not b:
        return 0.0
    n = len(b)
    if len(a) <= n * 5 // 4:
        return difflib.SequenceMatcher(None, a, b, autojunk=False).ratio()
    step = max(1, n // 4)
    best = max(
        difflib.SequenceMatcher(None, a[i : i + n], b, autojunk=False).ratio()
        for i in range(0, len(a) - n + step, step)
    )
    return best * min(1.0, n / min(len(a), HEARD_MIN))


async def _hear(path: Path) -> str:
    """Whisper's transcript of the first HEAR_S of a take ("" when it heard no speech): the whole of a long take took
    28 s on the CPU, where Whisper goes when the card is full."""
    head = path.with_name("heard.wav")
    await aio.run_io(_head, path, head)
    try:
        await OMNIVOICE.inspect(str(head), detect=False)
        side = await aio.run_io(reflang.read_sidecar, head)
        return str((side or {}).get("text") or "")
    finally:
        await aio.run_io(_drop_heard, head)


def _head(src: Path, dst: Path) -> None:
    info = sf.info(src)
    x, sr = sf.read(src, frames=int(HEAR_S * info.samplerate), dtype="float32")
    sf.write(dst, x, sr)


def _drop_heard(head: Path) -> None:
    for p in head.parent.glob(head.stem + ".*"):
        p.unlink(missing_ok=True)


async def _exact_stress(ctx: Context, data: config.DataDir, text: str, designed: Path, out: Path) -> bool:
    """Ukrainian read by HolosTTS in the designed voice, as Speak reads it; False without HolosTTS."""
    waited = 0.0
    while HOLOS.status() == "loading" and waited < HOLOS_WAIT_S:
        await asyncio.sleep(0.5)
        waited += 0.5
    if not HOLOS.available():
        return False
    await HOLOS.synthesize(text, "uk", str(designed), SynthParams(out_path=out))
    return True


@method("voices.design")
async def voices_design(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """``{"model", "language", "text", "description"?, "exact_stress"?}`` -> a take as in ``voices.design_takes``."""
    lang = params.get("language")
    if not isinstance(lang, str) or not lang.strip():
        raise EngineError("bad_request", "'language' must be a language code such as \"en\"")
    lang = lang.strip().lower()
    exact = params.get("exact_stress", True)
    if not isinstance(exact, bool):
        raise EngineError("bad_request", "'exact_stress' must be true or false")
    backend = _designer(params.get("model"), lang, exact)
    text = _text(params, "text", None, required=True)
    description = _text(params, "description", DESCRIPTION_MAX, required=False)
    loudness = params.get("loudness", LOUDNESS)
    low, high = LOUDNESS_RANGE
    if isinstance(loudness, bool) or not isinstance(loudness, (int, float)) or not low <= loudness <= high:
        raise EngineError("bad_request", f"'loudness' must be a number of LUFS from {low:.0f} to {high:.0f}")
    tts.check_backend_ready(backend)
    with tts.holding("design", t("busy.another_generation")):
        task = asyncio.ensure_future(_make(ctx, backend, lang, text, description, exact, float(loudness)))
        _running[0] = task
        try:
            return await task
        except asyncio.CancelledError:
            current = asyncio.current_task()
            if current is not None and current.cancelling():
                raise
            raise EngineError("cancelled", t("design.cancelled")) from None
        finally:
            _running[0] = None


@method("voices.design_cancel")
async def voices_design_cancel(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """``{}`` -> ``{"cancelled"}``: stops the take ``voices.design`` is making (it answers ``cancelled``)."""
    task = _running[0]
    if task is None or task.done():
        return {"cancelled": False}
    task.cancel()
    return {"cancelled": True}


def level(path: Path, target: float) -> float | None:
    """Brings the clip to ``target`` LUFS, less where its peak would pass ``PEAK_DBFS``; its loudness before."""
    y, sr = sf.read(path, dtype="float32")
    if y.size == 0:
        return None
    before = dubmix.lufs(y.T, sr)
    peak = float(np.max(np.abs(y)))
    if not math.isfinite(before) or peak <= 0:
        return None
    gain_db = min(target - before, PEAK_DBFS - 20 * math.log10(peak))
    sf.write(path, y * np.float32(10 ** (gain_db / 20)), sr, subtype=sf.info(path).subtype)
    return before


def hum_db(path: Path) -> float:
    """How far the strongest third-octave band (150 Hz-2.4 kHz) of the pauses stands over its neighbours."""
    from scipy.signal import stft

    y, sr = sf.read(path, dtype="float32")
    if y.ndim > 1:
        y = y.mean(axis=1)
    f, _, z = stft(y, sr, nperseg=4096, noverlap=2048)
    p = np.abs(z) ** 2
    frames = 10 * np.log10(p.sum(axis=0) + 1e-12)
    pauses = frames <= np.percentile(frames, 15)
    edges = 150 * 2 ** (np.arange(13) / 3)
    bands = np.array(
        [10 * np.log10(p[(f >= a) & (f < b)][:, pauses].mean() + 1e-16) for a, b in itertools.pairwise(edges)]
    )
    over = [bands[i] - np.median(np.r_[bands[max(i - 3, 0) : i], bands[i + 1 : i + 4]]) for i in range(len(bands))]
    return float(max(over))


def _read_by_holos_only(backend: backends.TtsBackend, lang: str) -> bool:
    return DOTS in backend.designers(lang) and DOTS.status() == "missing"


async def _speak(backend: backends.TtsBackend, text: str, lang: str, description: str, out: Path) -> str:
    if DOTS not in backend.designers(lang):
        return await backend.design(text, lang, description, out)
    if _read_by_holos_only(backend, lang):
        return await backend.design(TIMBRE_TEXT, "en", description, out)
    timbre = Path(await backend.design(TIMBRE_TEXT, "en", description, out.with_name("timbre.wav")))
    try:
        await aio.run_io(level, timbre, LOUDNESS)
        return await _read_natively(text, lang, timbre, out)
    finally:
        await aio.run_io(timbre.unlink, missing_ok=True)


async def _read_natively(text: str, lang: str, timbre: Path, out: Path, clip: native.Clip | None = None) -> str:
    """dots.tts reads ``text`` in the voice of ``timbre`` with the pronunciation of ``clip``, by default the bundled
    recording nearest in pitch."""
    clip = clip or native.nearest(lang, await aio.run_io(accent.clip_f0, timbre))
    params = SynthParams(out_path=out, reference_text=clip.text, timbre=timbre)
    return await DOTS.synthesize(text, lang, str(clip.path), params)


async def _make(
    ctx: Context,
    backend: backends.TtsBackend,
    lang: str,
    text: str,
    description: str,
    exact: bool,
    loudness: float,
) -> dict[str, Any]:
    data = config.data_dir(ctx)
    take = await aio.run_io(_new_take, folder(data))
    try:
        # OmniVoice now and then makes only hiss (seen with whisper), VoxCPM2 a hum under the speech: such a take is
        # made again. Whisper checks only OmniVoice: beside VoxCPM2 it finds no room on a 12 GB card.
        score = None
        for attempt in range(1, TRIES + 1):
            designed = Path(await _speak(backend, text, lang, description, take / "voice.wav"))
            if backend is OMNIVOICE:
                score = said(text, await _hear(designed))
                if score >= CLEAR:
                    break
                log.warning("design take %d of %d is not clear (%.2f of the text heard)", attempt, TRIES, score)
                continue
            if DOTS in backend.designers(lang) and not _read_by_holos_only(backend, lang):
                break
            hum = await aio.run_io(hum_db, designed)
            if hum < HUM_DB:
                break
            log.warning(
                "design take %d of %d hums (a band %.1f dB over its neighbours in the pauses)", attempt, TRIES, hum
            )
        await aio.run_io(level, designed, loudness)
        await watermark.mark(designed)
        heard = designed
        stressed = lang == "uk" and exact and await _exact_stress(ctx, data, text, designed, take / "speech.wav")
        if not stressed and _read_by_holos_only(backend, lang):
            raise EngineError("not_ready", t("tts.model_not_installed", model=DOTS.label))
        if stressed:
            heard = take / "speech.wav"
            await aio.run_io(level, heard, loudness)
            await watermark.mark(heard)
        info = await aio.run_io(sf.info, heard)
        meta = {
            "path": heard.name,
            "reference": designed.name,
            "duration_s": round(float(info.duration), 2),
            "model": backend.name,
            "licence": licence.label(licence.number()) if licence.commercial() else None,
            "language": lang,
            "reference_language": "en" if _read_by_holos_only(backend, lang) else lang,
            "description": description,
            "text": text,
            "exact_stress": bool(stressed),
            "clear": None if score is None else score >= CLEAR,
            "created": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        }
        return await aio.run_io(_save, take, meta)
    except BaseException:
        await aio.run_io(pathcheck.remove_tree, take, ignore_errors=True)
        raise


def _takes(data: config.DataDir) -> list[dict[str, Any]]:
    root = folder(data)
    if not root.is_dir():
        return []
    takes = sorted((p for p in root.iterdir() if p.is_dir()), key=lambda p: p.name, reverse=True)
    return [t for t in (_read(p) for p in takes[:KEEP]) if t is not None]


@method("voices.design_delete")
def voices_design_delete(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """``{"id"}`` deletes one take, ``{"all": true}`` every take -> ``{"takes": [...]}`` left; kept voices stay."""
    data = config.data_dir(ctx)
    root = folder(data)
    if params.get("all") is True:
        # A take still being made has no take.json yet; it stays.
        doomed = [p for p in root.iterdir() if (p / "take.json").is_file()] if root.is_dir() else []
    else:
        take = params.get("id")
        if not isinstance(take, str) or not TAKE_ID.fullmatch(take) or not (root / take).is_dir():
            raise EngineError("not_found", t("design.take_gone"), f"no design take {take!r}")
        doomed = [root / take]
    for p in doomed:
        pathcheck.remove_tree(p, ignore_errors=True)
    return {"takes": _takes(data)}


@method("voices.design_takes")
def voices_design_takes(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """``{}`` -> ``{"takes": [...]}``, newest first."""
    return {"takes": _takes(config.data_dir(ctx))}


def clip_languages() -> list[str]:
    """What ``voices.make_reference`` speaks, dots.tts installed or not."""
    return sorted(lang for lang in DOTS.languages if lang in native.clips() or lang in SENTENCES)


def _native_speaker(lang: str) -> backends.TtsBackend | None:
    """The designer that reads ``lang`` for the pronunciation; None where a recording is bundled."""
    if lang in native.clips():
        return None
    found = [b for b in backends.selectable() if b.designs and lang in b.languages]
    # A model for non-commercial use only makes the clip, and so the voice, one too.
    if best := sorted(backends.best_designers(found, lang), key=lambda b: licence.not_commercial(b.name)):
        return best[0]
    raise EngineError(
        "not_ready",
        backends.commercial_advice(lang, design=True) or t("design.no_model_for_language", language=names.name(lang)),
    )


async def _native_take(lang: str, timbre: Path, speaker: backends.TtsBackend | None, tmp: Path) -> Path:
    f0 = await aio.run_io(accent.clip_f0, timbre)
    if speaker is None:
        clip = native.nearest(lang, f0)
        text = next(c.text for c in native.clips()[lang] if c is not clip)
    else:
        said, text = SENTENCES[lang]
        native_ref = accent.pick_native(f0)
        gender = native_ref.gender if native_ref else "male"
        clip = native.Clip(Path(await speaker.design(said, lang, gender, tmp / "native.wav")), said, f0 or 0.0)
    return Path(await _read_natively(text, lang, timbre, tmp / "take.wav", clip))


def _keep(data: config.DataDir, vid: str, lang: str, take: Path, made_by: list[str | None]) -> dict[str, Any]:
    vdir = data.voice(vid)
    y, sr = read_audio(take)
    origin = voices.shared_origin([voices.origin(data, data.reference(vid)), *made_by])
    duration = reference.keep_language_clip(vdir, lang, y, sr, origin)
    return {
        "id": vid,
        "language": lang,
        "duration_s": round(duration, 2),
        "references": reference.language_references(vdir),
    }


async def _make_clip(
    ctx: Context, job: str, data: config.DataDir, vid: str, lang: str, speaker: backends.TtsBackend | None
) -> None:
    tmp = data.tmp / job
    event, out = "voices.make_reference.done", {}
    try:
        await aio.run_io(tmp.mkdir, parents=True, exist_ok=True)
        take = await _native_take(lang, data.reference(vid), speaker, tmp)
        made_by = [DOTS.name, *([speaker.name] if speaker else [])]
        out = await aio.run_io(_keep, data, vid, lang, take, made_by)
        tts.forget_reference()
    except asyncio.CancelledError:
        event, out = "voices.make_reference.error", {"code": "cancelled", "message": t("reference.make_cancelled")}
    except Exception as exc:
        event, out = "voices.make_reference.error", failure(exc, t("reference.not_made", language=names.name(lang)))
    finally:
        await aio.run_io(pathcheck.remove_tree, tmp, ignore_errors=True)
    tts.release_job(job)
    ctx.emit(event, out, job=job)


@method("voices.make_reference")
async def voices_make_reference(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    """``{"id", "language"}`` -> ``{"job"}``: a clip in the voice that dots.tts reads with a native pronunciation,
    kept as its ``reference_<language>.wav``."""
    vdir = await aio.run_io(store._voice_dir, ctx, {"voice_id": params.get("id")})
    vid, data = vdir.name, config.data_dir(ctx)
    raw = params.get("language")
    lang = langs.norm(raw) if isinstance(raw, str) else ""
    if not lang:
        raise EngineError("bad_request", "'language' must be a language code such as \"ru\"")
    if lang not in clip_languages():
        raise EngineError("bad_request", t("reference.cannot_make", language=names.name(lang)))
    DOTS.check_allowed()
    if DOTS.status() == "missing":
        raise EngineError("not_ready", t("tts.model_not_installed", model=DOTS.label))
    speaker = _native_speaker(lang)
    if not await aio.run_io(data.reference(vid).is_file):
        raise EngineError("not_found", t("tts.no_recording"))
    await voices.check_commercial(data, vid)
    return {
        "job": tts.start_exclusive(
            ctx, lambda job: _make_clip(ctx, job, data, vid, lang, speaker), t("busy.make_reference")
        )
    }
