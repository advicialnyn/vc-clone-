//! Speak screen: type text, press Generate, hear it in your voice while it is still being made.

use super::components::{
    Button, Slider, TextArea, Tone, badge, dropdown_chip, empty_state, glass_card, glass_edge, glass_panel,
    icon_button, icon_button_if, icon_el, icons, play_button, progress_bar, section_panel, segmented_fill,
    segmented_help, status_dot,
};
use super::lang;
use super::licence::{self, Item};
use super::playbar;
use super::queue::{self, QueueState, listen};
use super::shell::{self, EngineStatus, VoiceInfo};
use super::theme::{self, Palette, motion, ty};
use super::trash;
use crate::engine::EngineMsg;
use crate::engine::protocol::{self, EngineError, EngineEvent, NativeVoice, Quality, TtsChunk, TtsStarted};
use crate::i18n::{Said, t, tf, tn};
use crate::state::{AppState, Screen};
use rune::{Align, Color, Cx, El, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[cfg(not(target_os = "macos"))]
use crate::engine::path;
use crate::engine::path::{FullPath, Refused};

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Take {
    pub id: u64,
    /// For a result saved before sidecars: its file name.
    pub text: String,
    pub voice: String,
    pub path: PathBuf,
    /// A WAV of it to play. A loaded result in another format has none until its play button asks `outputs.play`
    /// (this is the saved file meanwhile).
    pub play: PathBuf,
    pub duration_s: f32,
    /// `None` for a result saved before sidecars.
    pub elapsed_s: Option<f32>,
    /// Unix seconds.
    pub created: f64,
    pub personal: bool,
}

impl Take {
    pub fn from_entry(id: u64, e: protocol::OutputEntry) -> Take {
        let personal = e.personal();
        let text = e.text.filter(|t| !t.trim().is_empty() && !e.legacy).unwrap_or_else(|| e.name.clone());
        let play = e.path_play.filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| e.path.clone());
        Take {
            id,
            text,
            voice: e.voice_name.unwrap_or_default(),
            path: e.path,
            play,
            duration_s: e.duration_s.unwrap_or(0.0),
            elapsed_s: e.elapsed_s,
            created: e.created,
            personal,
        }
    }
}

#[derive(Clone, Debug)]
struct Active {
    /// The queue's item this job makes.
    item: u64,
    /// The `tts.generate` request; its answer carries the job id.
    req: u64,
    job: Option<String>,
    /// The model that makes it, once the engine has said.
    model: Option<String>,
    started: f64,
    chunks: usize,
    /// Segments expected: the engine's number when it tells us (`exact`), else an estimate from the text.
    total: usize,
    exact: bool,
    /// Characters per segment from `tts.generate`: the weights for progress and the buffering estimate.
    seg_chars: Vec<u32>,
    audio_s: f32,
    /// Generation seconds per audio second from the latest chunk; 0 = unknown.
    rtf: f32,
    /// The files of the chunks so far.
    parts: Vec<PathBuf>,
    text: String,
    voice: String,
    /// The voice id and the language spoken (to record the detected reference language from `tts.done`).
    voice_id: String,
    lang: String,
    /// `book::preset` when it started: its timing counts only for that preset.
    preset: String,
    /// The foreign-reference warning was shown already (from the answer; the end event then stays quiet).
    warned: bool,
    /// Stop pressed before the job id arrived: cancel as soon as it does.
    cancel: bool,
}

impl Active {
    fn new(req: u64, now: f64, text: String, voice: String) -> Active {
        Active {
            item: 0,
            req,
            job: None,
            model: None,
            started: now,
            chunks: 0,
            total: estimate_segments(&text),
            exact: false,
            seg_chars: Vec::new(),
            audio_s: 0.0,
            rtf: 0.0,
            parts: Vec::new(),
            text,
            voice,
            voice_id: String::new(),
            preset: String::new(),
            lang: String::new(),
            warned: false,
            cancel: false,
        }
    }
}

/// Whether playback can start with `buffered_s` of audio ready while the `remaining_s` segments are still being
/// generated at `rtf`: true when every remaining segment is done before the audio before it has played out.
fn can_start(buffered_s: f32, rtf: f32, remaining_s: &[f32]) -> bool {
    let (mut need, mut audio) = (0.0f32, buffered_s);
    for d in remaining_s {
        need += rtf * 1.1 * d;
        if need > audio {
            return false;
        }
        audio += d;
    }
    true
}

/// The part of the text generated so far, weighted by characters when the segments are known.
fn generated(a: &Active) -> Option<f32> {
    let total_chars: u32 = a.seg_chars.iter().sum();
    if a.seg_chars.len() == a.total && total_chars > 0 {
        Some((a.seg_chars.iter().take(a.chunks).sum::<u32>() as f32 / total_chars as f32).max(0.03))
    } else {
        (a.total > 1).then(|| (a.chunks as f32 / a.total as f32).max(0.03))
    }
}

fn should_start(a: &Active) -> bool {
    if a.chunks >= a.total || a.rtf <= 0.0 || a.audio_s <= 0.0 {
        return true;
    }
    let done_chars: u32 = a.seg_chars.iter().take(a.chunks).sum();
    let remaining: Vec<f32> = if a.seg_chars.len() == a.total && done_chars > 0 {
        let per_char = a.audio_s / done_chars as f32;
        a.seg_chars[a.chunks..].iter().map(|c| *c as f32 * per_char).collect()
    } else {
        vec![a.audio_s / a.chunks.max(1) as f32; a.total - a.chunks]
    };
    can_start(a.audio_s, a.rtf, &remaining)
}

/// The running item: its id, its chunk files so far, the part made, and whether enough is buffered to start.
pub(super) fn live_parts(s: &AppState) -> Option<(u64, &[PathBuf], Option<f32>, bool)> {
    let Gen::Active(a) = &s.speak.gen_ else { return None };
    Some((a.item, &a.parts, generated(a), !a.parts.is_empty() && should_start(a)))
}

#[cfg(test)]
pub(super) fn making(s: &mut AppState, item: u64, parts: &[PathBuf]) {
    let mut a = Active::new(1, 0.0, "Hello.".into(), "a".into());
    (a.item, a.parts) = (item, parts.to_vec());
    s.speak.gen_ = Gen::Active(a);
}

#[allow(clippy::large_enum_variant)] // one value in the app state: boxing it saves nothing
#[derive(Clone, Debug, Default)]
enum Gen {
    #[default]
    Idle,
    Active(Active),
}

pub struct SpeakState {
    pub text: TextEdit,
    /// 0.4..=1.0, maps to OmniVoice's sampling temperatures.
    pub expressiveness: f32,
    /// 0.3..=1.0, maps to the RVC index rate.
    pub voice_match: f32,
    /// Best (32 decoding steps) or Fast (16).
    pub quality: Quality,
    /// 0.8..=1.3; the engine's `duration_factor = 1 / speed`.
    pub speed: f32,
    /// Ukrainian through HolosTTS when it is installed; off reads Ukrainian with OmniVoice like other languages.
    pub exact_stress: bool,
    pub model: String,
    model_dirty: bool,
    pub(crate) model_menu: bool,
    pub(crate) marks_menu: bool,
    pub(crate) guide: bool,
    speed_loaded: bool,
    /// What `speak-text.txt` holds, so the text is written only when it changed.
    text_saved: Option<String>,
    speed_dirty: bool,
    /// Per voice id, only when it is not the voice's own language.
    pub languages: HashMap<String, String>,
    languages_dirty: bool,
    /// Native (American) accent for English from a voice recorded in another language. Shared with Redub.
    pub native_accent: bool,
    /// `Auto` picks by the voice's pitch.
    pub native_voice: NativeVoice,
    accent_dirty: bool,
    /// The text last sent to `text.language` and that request, then the language the engine found in it.
    lang_asked: Option<String>,
    lang_req: Option<u64>,
    pub(crate) text_language: Option<String>,
    /// An item opened from the queue that waits for the list of voices.
    unlisted: Option<queue::Item>,
    gen_: Gen,
    pub takes: Vec<Take>,
    next_take: u64,
}

impl Default for SpeakState {
    fn default() -> Self {
        let mut text = TextEdit::new("");
        text.focused = true;
        SpeakState {
            text,
            expressiveness: 0.8,
            voice_match: 1.0,
            quality: Quality::Best,
            speed: 1.0,
            exact_stress: super::onboarding::setting("exact_stress").and_then(|v| v.as_bool()).unwrap_or(true),
            model: super::onboarding::setting("speak_model")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "auto".into()),
            model_dirty: false,
            model_menu: false,
            marks_menu: false,
            guide: false,
            speed_loaded: false,
            text_saved: None,
            speed_dirty: false,
            languages: HashMap::new(),
            languages_dirty: false,
            native_accent: true,
            native_voice: NativeVoice::Auto,
            accent_dirty: false,
            lang_asked: None,
            lang_req: None,
            text_language: None,
            unlisted: None,
            gen_: Gen::Idle,
            takes: Vec::new(),
            next_take: 0,
        }
    }
}

impl SpeakState {
    pub fn is_generating(&self) -> bool {
        matches!(self.gen_, Gen::Active(_))
    }

    pub fn new_take_id(&mut self) -> u64 {
        self.next_take += 1;
        self.next_take
    }
}

pub fn language(s: &AppState) -> String {
    match shell::active_voice(s) {
        Some(v) => s.speak.languages.get(&v.id).cloned().unwrap_or_else(|| v.lang().to_owned()),
        None => "en".to_owned(),
    }
}

/// The voice's own language is stored as "no choice".
pub fn set_language(s: &mut AppState, code: &str) {
    if s.book.shown
        && let Some(d) = s.book.draft.as_mut()
    {
        d.file.language = code.to_owned();
        return;
    }
    let Some(v) = shell::active_voice(s).cloned() else { return };
    if code == v.lang() {
        s.speak.languages.remove(&v.id);
    } else {
        s.speak.languages.insert(v.id, code.to_owned());
    }
    s.speak.languages_dirty = true;
}

/// English output with no English reference clip, so the voice's clip in another language would lend English
/// its accent.
pub fn accent_applies(s: &AppState, lang: &str) -> bool {
    copies_accent(s, lang)
        && shell::active_voice(s).is_some_and(|v| lang::base(lang) == "en" && !v.has_reference_in("en"))
}

/// Trained (its RVC model gives the timbre), or the engine has the zero-shot converter (timbre from the clip).
pub fn native_possible(s: &AppState) -> bool {
    shell::active_voice(s).is_some_and(|v| (v.trained && super::setuprun::has(s, "training")) || s.shell.zero_shot_vc)
}

/// `None` (the voice's own reference) unless the native accent applies, is chosen and is possible: an untrained
/// voice without the zero-shot converter would lose its timbre.
pub fn accent_param(s: &AppState, lang: &str) -> Option<NativeVoice> {
    (accent_applies(s, lang) && native_possible(s) && s.speak.native_accent).then_some(s.speak.native_voice)
}

/// Native when chosen and possible and the voice has no English reference clip (its English output would use it).
pub fn warm_accent(s: &AppState) -> Option<NativeVoice> {
    (accent_applies(s, "en") && native_possible(s) && s.speak.native_accent).then_some(s.speak.native_voice)
}

pub fn add_reference(s: &mut AppState, code: &str) {
    super::refclip::start_language(s, code);
    shell::set_screen(s, Screen::Voices);
}

/// True when the reference warning was part of the toast.
pub(crate) fn job_notes(s: &mut AppState, accent_note: Option<&str>, reference_note: Option<&str>) -> bool {
    let notes: Vec<&str> = [accent_note, reference_note].into_iter().flatten().filter(|n| !n.is_empty()).collect();
    if !notes.is_empty() {
        shell::toast(s, Tone::Warning, notes.join(" "));
    }
    reference_note.is_some_and(|n| !n.is_empty())
}

/// Records the detected language of `reference.wav` when that clip spoke (not the native clip, not a
/// `reference_<lang>.wav`).
pub(crate) fn note_reference(s: &mut AppState, voice_id: &str, lang: &str, used: &protocol::ReferenceUse) {
    if used.accent.as_deref() == Some("native-us") || used.reference_language.is_none() {
        return;
    }
    let own_clip = s
        .shell
        .voices
        .iter()
        .find(|v| v.id == voice_id)
        .is_some_and(|v| !v.references.iter().any(|r| lang::base(r) == lang::base(lang)));
    if own_clip {
        let value = json!(used.reference_language);
        shell::set_reference_language(s, voice_id, &value);
    }
}

pub(crate) fn active_is_greyed(s: &AppState) -> bool {
    shell::active_voice(s).is_some_and(|v| licence::personal_only(s, Item::Voice(v)).is_some())
}

fn cannot_add(s: &AppState) -> Option<String> {
    if matches!(s.shell.engine, EngineStatus::Stopped { .. } | EngineStatus::Unavailable { .. }) {
        return Some(shell::engine_down(s, t("speak.engine_not_running")));
    }
    if shell::active_voice(s).is_none() {
        let voices_unknown = matches!(s.shell.engine, EngineStatus::Idle | EngineStatus::Starting { .. });
        return Some(if voices_unknown { t("speak.wait_engine") } else { t("speak.add_voice_first") });
    }
    active_is_greyed(s).then(|| t("licence.choose_voice"))
}

pub fn generate(s: &mut AppState) {
    let text = s.speak.text.text.trim().to_owned();
    if text.is_empty() {
        return;
    }
    if let Some(why) = cannot_add(s) {
        shell::toast(s, Tone::Warning, why);
        return;
    }
    if licence::asks_origin_of_active(s) {
        return;
    }
    let Some(voice) = shell::active_voice(s).cloned() else { return };
    if super::normox::first(s) {
        return;
    }
    let lang = language(s);
    let out = super::formats::output_format(s);
    let accent = accent_param(s, &lang);
    let (_, mut params) = protocol::tts_generate(
        &voice.id,
        &text,
        s.speak.expressiveness,
        s.speak.voice_match,
        s.speak.quality,
        s.speak.speed,
        &lang,
        &out,
        accent,
        exact_stress(s),
        &model(s),
    );
    if let Some(spoken) = s.normox.spoken(&s.speak.text.text) {
        params["spoken"] = json!(spoken.trim());
    }
    let preset = super::book::preset(s, super::book::Job::Speak);
    let choice = queue::Accent { native: s.speak.native_accent, speaker: s.speak.native_voice };
    queue::add(
        s,
        queue::New { text, voice_id: voice.id, voice: voice.name, lang, preset, params, accent: Some(choice) },
    );
}

/// Puts the item's text and settings back into Speak; the queue does not change.
pub(super) fn load_item(s: &mut AppState, item: &queue::Item) {
    shell::set_screen(s, Screen::Speak);
    super::book::set_mode(s, false);
    take_text(s, &item.text);
    take_choices(s, &item.params);
    s.speak.expressiveness =
        item.params["expressiveness"].as_f64().map_or(s.speak.expressiveness, |liveliness| liveliness as f32);
    if let Some(format) = item.params["output_format"].as_str() {
        super::formats::pick_output(s, format);
    }
    s.speak.unlisted = Some(item.clone());
    if shell::voices_listed(s) {
        voices_listed(s);
    }
}

/// Applies what depends on the voice of the item opened last. True when there was one.
pub(super) fn voices_listed(s: &mut AppState) -> bool {
    let Some(item) = s.speak.unlisted.take() else { return false };
    let its_voice = load_voice(s, &item);
    let active = s.shell.active_voice.clone();
    if its_voice {
        // The question about its origin can still be open: these settings are that voice's, not the active one's.
        s.shell.active_voice = Some(item.voice_id.clone());
    }
    // What the settings are of is read from the screen that is shown.
    let shown = (std::mem::replace(&mut s.screen, Screen::Speak), std::mem::take(&mut s.book.shown));
    set_language(s, &item.lang);
    if let Some(accent) = item.accent {
        (s.speak.native_accent, s.speak.native_voice, s.speak.accent_dirty) = (accent.native, accent.speaker, true);
    } else {
        take_accent(s, &item.params);
        if item.params["accent"] == "native-us" {
            s.speak.native_voice = NativeVoice::from_str(item.params["native_voice"].as_str().unwrap_or_default());
        }
    }
    set_exact_stress(s, item.params["exact_stress"] == true);
    (s.screen, s.book.shown) = shown;
    s.shell.active_voice = active;
    true
}

pub(super) fn voice_picked(s: &mut AppState) {
    s.speak.unlisted = None;
}

/// False when the item's voice cannot be used.
fn load_voice(s: &mut AppState, item: &queue::Item) -> bool {
    let id = item.voice_id.as_str();
    let Some(voice) = s.shell.voices.iter().find(|v| v.id == id) else {
        shell::toast(s, Tone::Warning, tf("queue.speak_keeps_voice", &[("voice", &item.voice)]));
        return false;
    };
    if let Some(why) = licence::personal_only(s, Item::Voice(voice)) {
        shell::toast(s, Tone::Warning, why);
        return false;
    }
    super::voices::select(s, id);
    true
}

/// False when there is no engine to ask.
pub(super) fn start(s: &mut AppState, item: &queue::Item) -> bool {
    let Some(req) = shell::request(s, "tts.generate", item.params.clone()) else { return false };
    let mut a = Active::new(req, shell::clock_now(s), item.text.clone(), item.voice.clone());
    a.item = item.id;
    (a.voice_id, a.lang, a.preset) = (item.voice_id.clone(), item.lang.clone(), item.preset.clone());
    s.speak.gen_ = Gen::Active(a);
    super::receivers::begin(s);
    true
}

/// The engine takes the item's request later. Its status shows a pause for a training until that ends; a model can load
/// without the app knowing, or never.
pub(super) fn engine_not_free(s: &mut AppState, item: u64, e: &EngineError) -> bool {
    let paused = matches!(&s.shell.engine, EngineStatus::Ready { tts, rvc, .. }
        if [tts, rvc].iter().any(|status| status.as_deref() == Some("paused")));
    match e.code.as_str() {
        "busy" => true,
        "not_ready" if e.reason_is("paused") && paused => true,
        "not_ready" if e.reason_is("paused") || e.reason_is("loading") => {
            let now = shell::clock_now(s);
            s.queue.still_loads(item, now)
        }
        _ => false,
    }
}

/// Ends the job's item, unless the item ended already.
fn end_item(s: &mut AppState, id: u64, end: impl FnOnce(&mut QueueState)) {
    if s.queue.running() == Some(id) {
        end(&mut s.queue);
        if !s.settings.autoplay {
            s.queue.pass(id);
        }
    }
}

fn not_made(s: &mut AppState, a: &Active, e: &EngineError) {
    let (id, why) = (a.item, friendly_error(e));
    // The protocol's one code for RAM and the graphics card's memory.
    if e.code == "no_memory" && queue::models::others_need_its_model(s, id, a.model.as_deref()) {
        end_item(s, id, |q| q.out_of_memory(id, why.clone()));
    } else {
        end_item(s, id, |q| q.failed(id, why.clone()));
    }
    shell::toast(s, Tone::Danger, why);
}

pub fn cancel(s: &mut AppState) {
    let Gen::Active(a) = &mut s.speak.gen_ else { return };
    let Some(job) = a.job.clone() else {
        a.cancel = true;
        return;
    };
    let item = a.item;
    shell::request(s, "tts.cancel", json!({ "job": job }));
    if playbar::live_item(s) == Some(item) {
        shell::stop_audio(s);
    }
    s.speak.gen_ = Gen::Idle;
    end_item(s, item, |q| q.stopped(item));
}

pub(crate) fn toggle_take(s: &mut AppState, id: u64) {
    let Some(take) = s.speak.takes.iter().find(|t| t.id == id) else { return };
    let (file, play) = (take.path.clone(), take.play.clone());
    if super::history::fetch_play(s, trash::Kind::Speak, id, &file, &play) {
        return;
    }
    let Some(take) = s.speak.takes.iter().find(|t| t.id == id) else { return };
    let (path, title) = (take.play.clone(), one_line(&take.text));
    match playbar::toggle(s, &path, title, Said::key("speak.playbar_result"), playbar::Source::Speak) {
        Ok(()) => listen::card_plays(s, &file, &path),
        Err(e) => shell::toast(s, Tone::Danger, e),
    }
}

pub fn remove_take(s: &mut AppState, id: u64) {
    s.speak.takes.retain(|t| t.id != id);
}

/// A rough segment count: sentences packed up to ~120 tokens (about 4 characters each).
fn estimate_segments(text: &str) -> usize {
    let (mut segments, mut tokens) = (1usize, 0usize);
    for sentence in text.split_inclusive(['.', '!', '?', '\n']) {
        let t = sentence.trim().chars().count().div_ceil(4);
        if tokens > 0 && tokens + t > 120 {
            segments += 1;
            tokens = 0;
        }
        tokens += t;
    }
    segments
}

fn friendly_error(e: &EngineError) -> String {
    match e.code.as_str() {
        "not_ready" if e.message.is_empty() || e.reason_is("loading") => t("speak.still_loading"),
        "busy" if e.reason_is("book") || e.reason_is("cast") => t("speak.book_reading"),
        "busy" => t("speak.engine_busy"),
        "not_found" => super::errors::say_or(e, &t("speak.voice_not_found")),
        _ => super::errors::say_or(e, &t("speak.generation_failed")),
    }
}

fn ask_language(s: &mut AppState) {
    if s.speak.lang_req.is_some() || s.speak.lang_asked.as_deref() == Some(s.speak.text.text.as_str()) {
        return;
    }
    let text = s.speak.text.text.clone();
    s.speak.lang_req = shell::request(s, "text.language", json!({ "text": text }));
    if s.speak.lang_req.is_some() {
        s.speak.lang_asked = Some(text);
    }
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.speak.lang_req == Some(*id) => {
            s.speak.lang_req = None;
            s.speak.text_language = result.as_ref().ok().and_then(|v| v["language"].as_str()).map(str::to_owned);
            return;
        }
        EngineMsg::Ready(_) | EngineMsg::Exited { .. } => (s.speak.lang_asked, s.speak.lang_req) = (None, None),
        _ => {}
    }
    let Gen::Active(mut a) = s.speak.gen_.clone() else { return };
    match msg {
        EngineMsg::Response { id, result } if *id == a.req => match result {
            Ok(v) => {
                let mut notes = (None, None);
                a.model = v["model"].as_str().map(str::to_owned);
                if let Ok(TtsStarted { job, segments, segment_chars, accent_note, reference_note, .. }) =
                    protocol::parse_result(v.clone())
                {
                    a.job = Some(job);
                    if segments > 0 {
                        a.total = segments as usize;
                        a.exact = true;
                    }
                    a.seg_chars = segment_chars;
                    notes = (accent_note, reference_note);
                }
                let stop = a.cancel;
                a.warned = job_notes(s, notes.0.as_deref(), notes.1.as_deref());
                s.speak.gen_ = Gen::Active(a);
                if stop {
                    cancel(s);
                }
            }
            Err(e) => {
                s.speak.gen_ = Gen::Idle;
                if a.cancel {
                    end_item(s, a.item, |q| q.stopped(a.item));
                } else if engine_not_free(s, a.item, e) {
                    end_item(s, a.item, |q| q.refuse(a.item));
                } else {
                    not_made(s, &a, e);
                }
            }
        },
        EngineMsg::Event(ev) if a.job.is_some() && ev.job == a.job => match ev.parse() {
            EngineEvent::TtsChunk { chunk, .. } => on_chunk(s, a, chunk),
            EngineEvent::TtsDone { done, .. } => {
                let play = done.play_path();
                let take = Take {
                    id: s.speak.new_take_id(),
                    text: a.text.clone(),
                    voice: a.voice.clone(),
                    path: done.path.clone(),
                    play,
                    duration_s: done.duration_s,
                    elapsed_s: Some(if ev.data.get("elapsed_s").is_some() {
                        done.elapsed_s
                    } else {
                        (s.shell.now - a.started) as f32
                    }),
                    created: super::history::now_unix(),
                    personal: licence::makes_personal(s),
                };
                if let Some(e) = take.elapsed_s.filter(|_| done.duration_s >= SPEED_SAMPLE_S) {
                    super::book::note_speed(s, a.preset.clone(), e / done.duration_s);
                }
                if playbar::live_item(s) == Some(a.item) {
                    playbar::finish_live(s, Some((&take.play, one_line(&take.text))));
                }
                let made = queue::Made {
                    path: take.path.clone(),
                    play: take.play.clone(),
                    duration_s: take.duration_s,
                    elapsed_s: take.elapsed_s,
                    personal: take.personal,
                    made_by: ev.data["model"].as_str().map(str::to_owned),
                };
                s.speak.takes.insert(0, take);
                s.speak.gen_ = Gen::Idle;
                end_item(s, a.item, |q| q.done(a.item, made));
                // A clip transcribed for the first time by this job: its language is known only now.
                note_reference(s, &a.voice_id, &a.lang, &done.reference);
                if !a.warned
                    && let Some(n) = done.reference.reference_note.clone().filter(|n| !n.is_empty())
                {
                    shell::toast(s, Tone::Warning, n);
                }
                listen::advance(s);
            }
            EngineEvent::TtsError { error, .. } | EngineEvent::JobError { error, .. } => {
                if error.code == "cancelled" {
                    end_item(s, a.item, |q| q.stopped(a.item));
                } else {
                    not_made(s, &a, &error);
                }
                s.speak.gen_ = Gen::Idle;
                if playbar::live_item(s) == Some(a.item) {
                    playbar::finish_live(s, None);
                }
            }
            _ => {}
        },
        EngineMsg::Exited { .. } => {
            s.speak.gen_ = Gen::Idle;
            end_item(s, a.item, |q| {
                if a.cancel { q.stopped(a.item) } else { q.interrupted(a.item, t("queue.engine_stopped")) }
            });
            if playbar::live_item(s) == Some(a.item) {
                playbar::finish_live(s, None);
            }
        }
        _ => {}
    }
}

fn on_chunk(s: &mut AppState, mut a: Active, chunk: TtsChunk) {
    a.chunks += 1;
    if chunk.segments > 0 {
        a.total = chunk.segments as usize;
        a.exact = true;
    }
    a.total = a.total.max(a.chunks);
    a.audio_s += chunk.duration_s;
    a.rtf = if chunk.rtf > 0.0 {
        chunk.rtf
    } else if chunk.ready_s > 0.0 && a.audio_s > 0.0 {
        chunk.ready_s / a.audio_s
    } else {
        0.0
    };
    a.parts.push(chunk.path.clone());
    let (item, made) = (a.item, generated(&a));
    s.speak.gen_ = Gen::Active(a);
    if playbar::live_item(s) == Some(item) {
        let _ = playbar::enqueue(s, &chunk.path);
        playbar::loading(s, made);
    } else {
        listen::advance(s);
    }
}

fn kept_file(name: &'static str) -> Option<FullPath> {
    super::onboarding::data_dir_in_use().map(|dir| dir.join(name))
}

const TEXT_FILE: &str = "speak-text.txt";
/// What Normox changed in `speak-text.txt`.
const NORMOX_FILE: &str = "speak-normox.json";

/// The text survives a restart: read once at start, written in the background when it changes.
fn keep_text(s: &mut AppState) -> bool {
    let Some(saved) = s.speak.text_saved.as_ref() else {
        let text = kept_file(TEXT_FILE).and_then(|path| path.read_to_string().ok()).unwrap_or_default();
        let restore = s.speak.text.text.is_empty() && !text.is_empty();
        if restore {
            s.speak.text = TextEdit::new(&text);
            s.speak.text.focused = true;
            if let Some(marks) = kept_file(NORMOX_FILE).and_then(|path| path.read_to_string().ok()) {
                s.normox.restore(&marks, &text);
            }
        }
        s.speak.text_saved = Some(if restore { text } else { s.speak.text.text.clone() });
        return restore;
    };
    if !s.normox.take_unsaved() && *saved == s.speak.text.text {
        return false;
    }
    let text = s.speak.text.text.clone();
    s.speak.text_saved = Some(text.clone());
    let marks = s.normox.saved();
    std::thread::spawn(move || {
        let (Some(path), Some(beside)) = (kept_file(TEXT_FILE), kept_file(NORMOX_FILE)) else { return };
        let _ = match marks {
            Some(marks) => beside.write_whole(marks),
            None => beside.remove_file(),
        };
        if text.is_empty() {
            let _ = path.remove_file();
            return;
        }
        let _ = path.write_whole(text);
    });
    false
}

pub fn settle(s: &mut AppState) -> bool {
    let mut changed = false;
    if !s.shell.scripted() {
        ask_language(s);
        changed |= keep_text(s);
        if !s.speak.speed_loaded {
            s.speak.speed_loaded = true;
            s.speak.speed = super::onboarding::saved_speed();
            if let Some(Value::Object(m)) = super::onboarding::setting("speak_languages") {
                s.speak.languages = m.into_iter().filter_map(|(k, v)| v.as_str().map(|c| (k, c.to_owned()))).collect();
            }
            if let Some(a) = super::onboarding::setting("accent") {
                s.speak.native_accent = a.as_str() != Some("own");
            }
            if let Some(v) = super::onboarding::setting("native_voice") {
                s.speak.native_voice = NativeVoice::from_str(v.as_str().unwrap_or(""));
            }
            changed = true;
        } else {
            if s.speak.speed_dirty {
                s.speak.speed_dirty = false;
                super::onboarding::save_speed(s.speak.speed);
            }
            if s.speak.languages_dirty {
                s.speak.languages_dirty = false;
                super::onboarding::save_setting("speak_languages", json!(s.speak.languages));
            }
            if s.speak.model_dirty {
                s.speak.model_dirty = false;
                super::onboarding::save_setting("speak_model", json!(s.speak.model));
            }
            if s.speak.accent_dirty {
                s.speak.accent_dirty = false;
                super::onboarding::save_setting(
                    "accent",
                    json!(if s.speak.native_accent { "native-us" } else { "own" }),
                );
                super::onboarding::save_setting("native_voice", json!(s.speak.native_voice.as_str()));
            }
        }
    }
    changed
}

pub fn clock_origin(s: &AppState) -> Option<f64> {
    match &s.speak.gen_ {
        Gen::Active(a) => Some(a.started),
        Gen::Idle => None,
    }
}

pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.screen == Screen::Speak && ev.key == Key::Enter && ev.mods.cmd {
        if !tx.key_repeat() {
            generate(s);
        }
        return true;
    }
    false
}

#[cfg(not(target_os = "macos"))]
fn spawn(mut cmd: std::process::Command) -> Result<(), String> {
    cmd.spawn().map(|_| ()).map_err(|e| super::errors::logged(&t("speak.open_failed"), e))
}

fn not_handed(refused: Refused) -> String {
    super::errors::logged(&t("speak.open_failed"), refused)
}

/// The App Store build's sandbox does not let it start `open`; NSWorkspace works in both builds.
#[cfg(target_os = "macos")]
fn workspace(path: &FullPath, reveal: bool) -> Result<(), String> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSArray, NSString, NSURL};
    let plain = path.plain().map_err(not_handed)?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(&plain.to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    if reveal {
        workspace.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        return Ok(());
    }
    if workspace.openURL(&url) {
        Ok(())
    } else {
        Err(super::errors::logged(&t("speak.open_failed"), format!("NSWorkspace did not open {}", plain.display())))
    }
}

#[cfg(target_os = "macos")]
pub fn open_file(path: &Path) -> Result<(), String> {
    workspace(&FullPath::full(path).map_err(not_handed)?, false)
}

#[cfg(not(target_os = "macos"))]
pub fn open_file(path: &Path) -> Result<(), String> {
    let path = FullPath::full(path).map_err(not_handed)?;
    #[cfg(target_os = "windows")]
    let mut c = path::program("explorer");
    #[cfg(not(target_os = "windows"))]
    let mut c = path::program("xdg-open");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Explorer splits its command line at commas unless the path is in quotes.
        c.raw_arg(format!("\"{}\"", path.plain().map_err(not_handed)?.display()));
    }
    #[cfg(not(target_os = "windows"))]
    path::PathArgs::path_arg(&mut c, &path).map_err(not_handed)?;
    spawn(c)
}

pub fn reveal_file(path: &Path) -> Result<(), String> {
    let path = FullPath::full(path).map_err(not_handed)?;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut c = path::program("explorer");
        // Quoted by Rust as a whole, "/select,..." is not read as /select (rust-lang/rust#29494).
        c.raw_arg(format!("/select,\"{}\"", path.plain().map_err(not_handed)?.display()));
        spawn(c)
    }
    #[cfg(target_os = "macos")]
    {
        workspace(&path, true)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut c = path::program("xdg-open");
        path::PathArgs::path_arg(&mut c, &path.parent().unwrap_or_else(|| path.clone())).map_err(not_handed)?;
        spawn(c)
    }
}

pub(super) fn fmt_time(secs: f32) -> String {
    let t = secs.max(0.0).round() as u32;
    format!("{}:{:02}", t / 60, t % 60)
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = theme::palette(s, cx);
    let r = row().key("speak").w_full().h_full().px(16.0).pb(16.0).gap(16.0);
    if s.book.shown {
        return r
            .child(super::book::panel(s, p))
            .child(side_column(s, p, cx, |own_scroll| super::book::side_panel(s, p, own_scroll)));
    }
    r.child(text_panel(s, p, cx)).child(side_column(s, p, cx, |own_scroll| results_panel(s, p, own_scroll)))
}

const RESULTS_MIN_H: f32 = 240.0;

/// With `own_scroll` the Results list scrolls inside its panel; without it the whole column scrolls (one scroller,
/// so the wheel works anywhere over it).
pub(crate) fn side_column(s: &AppState, p: Palette, cx: &mut Cx<AppState>, results: impl Fn(bool) -> El) -> El {
    let side_h = cx.layout_with("side", |r| r[3]);
    let show_style = !super::redub::no_style(s);
    let style_h = if show_style { cx.layout_with("side-style", |r| r[3]).unwrap_or(0.0) } else { 0.0 };
    let cramped = side_h.is_some_and(|h| h < style_h + 16.0 + RESULTS_MIN_H);
    let normox = (s.screen == Screen::Speak).then(|| super::normox::panel(s, p, &style_language(s))).flatten();
    let style =
        show_style.then(|| col().key("side-style").w_full().gap(16.0).child(style_panel(s, p)).children(normox));
    // One tree in both layouts: switching while the window resizes only changes sizes and the scroll, and nothing
    // remounts (it blinked).
    let list = col().key("side-results").w_full();
    let list = if cramped { list.min_h(RESULTS_MIN_H) } else { list.grow(1.0).min_h(0.0) };
    let inner = col().key("side-inner").w_full().gap(16.0).children(style).child(list.child(results(!cramped)));
    let side = col().key("side").w(320.0).h_full();
    if cramped { side.scroll(ScrollSpec { stick_bottom: false }).child(inner) } else { side.child(inner.h_full()) }
}

pub(super) const UNDO_KEYS: &str = if cfg!(target_os = "macos") { "Cmd+Z" } else { "Ctrl+Z" };
const REDO_KEYS: &str = if cfg!(target_os = "macos") { "Cmd+Shift+Z" } else { "Ctrl+Shift+Z" };

// Rune keeps the undo history but has no can_undo: try it on a copy (the history's snapshots are shared).
fn can_undo(t: &TextEdit) -> bool {
    let mut probe = t.clone();
    probe.undo();
    probe.text != t.text
}

fn can_redo(t: &TextEdit) -> bool {
    let mut probe = t.clone();
    probe.redo();
    probe.text != t.text
}

/// Replaces the whole text as one undo step, so a clear or an opened file can be undone.
pub fn replace_text(t: &mut TextEdit, text: &str) {
    t.undo_group(|t| {
        t.set_selection(0, t.text.len());
        t.insert(text);
    });
    t.focused = true;
}

/// Puts another text in the place of the one in Speak.
pub fn take_text(s: &mut AppState, text: &str) {
    s.normox.leave();
    replace_text(&mut s.speak.text, text);
}

pub(super) const WORDS_PER_S: f32 = 2.6;
/// A take shorter than this is mostly start-up time: it says little about the speed.
const SPEED_SAMPLE_S: f32 = 30.0;
/// Speech shorter than this is made in seconds on any computer that has a measured speed.
const MAKE_HINT_S: f32 = 60.0;

/// The word count and about how long reading the text takes.
pub fn speech_estimate(text: &str) -> Option<String> {
    let words = text.split_whitespace().count();
    (words > 0)
        .then(|| tn("speak.estimate", words as u64, &[("time", &fmt_time((words as f32 / WORDS_PER_S).round()))]))
}

fn speech_s(text: &str, speed: f32) -> f32 {
    super::design::speech_seconds(text) / speed.max(0.5)
}

/// How long the queue's items take, with what is left of the one being made.
pub(super) fn queue_time(s: &AppState) -> Option<String> {
    let work: Vec<_> = s
        .queue
        .items
        .iter()
        .filter_map(|i| {
            if i.book.is_some() {
                let open = matches!(i.status, queue::Status::Waiting | queue::Status::Running);
                return open.then(|| (super::book::rate_of(s, &i.preset), super::book::turn::left_s(s, i)));
            }
            if let Some(maker) = queue::jobs::maker(i.kind) {
                let open = matches!(i.status, queue::Status::Waiting | queue::Status::Running);
                return open.then(|| (maker.left)(s, i));
            }
            let left = match i.status {
                queue::Status::Waiting => 1.0,
                queue::Status::Running if item_made(s) == Some(i.id) => 1.0 - progress(s)?.2?,
                _ => return None,
            };
            let speed = i.params["speed"].as_f64().unwrap_or(1.0) as f32;
            Some((super::book::rate_of(s, &i.preset), left * speech_s(&i.text, speed)))
        })
        .collect();
    super::speed::time_for(&work)
}

fn make_estimate(s: &AppState) -> Option<String> {
    let speech_s = speech_s(&s.speak.text.text, s.speak.speed);
    let rate = super::book::make_rate(s, super::book::Job::Speak).filter(|_| speech_s >= MAKE_HINT_S)?;
    Some(tf("speak.estimate_make", &[("time", &rate.label(speech_s))]))
}

fn text_panel(s: &AppState, p: Palette, cx: &mut Cx<AppState>) -> El {
    // An icon like the others: with a label the head row ran past the panel in longer languages.
    let open_help = format!("{}: {}", t("speak.open_file").trim_end_matches(['…', '.']), t("speak.open_file_help"));
    let open =
        icon_button_if(p, "speak-open-file", &icons::FILE, &open_help, true, |s| super::book::choose_file(s, false));
    let undo = icon_button_if(
        p,
        "speak-undo",
        &icons::UNDO,
        &tf("speak.undo", &[("keys", &UNDO_KEYS)]),
        can_undo(&s.speak.text) || s.normox.can_step(true),
        |s| super::normox::step(s, true),
    );
    let redo = icon_button_if(
        p,
        "speak-redo",
        &icons::REDO,
        &tf("speak.redo", &[("keys", &REDO_KEYS)]),
        can_redo(&s.speak.text) || s.normox.can_step(false),
        |s| super::normox::step(s, false),
    );
    let clear =
        icon_button_if(p, "speak-clear", &icons::TRASH, &t("speak.clear"), !s.speak.text.text.is_empty(), |s| {
            take_text(s, "")
        });
    // The head is pinned over the panel's top edge: in a narrow window it stops short of the title.
    let width = |key: &str| cx.layout_with(key, |r| r[2]);
    let (panel_w, title_w) = (width("text-panel"), width("text-panel-title"));
    let others = [title_w, width("speak-marks"), width("speak-mode")].into_iter().sum::<Option<f32>>();
    // Beside them: the panel's padding, four round buttons and the gaps.
    let room = panel_w.zip(others).map_or(0.0, |(panel, others)| panel - others - 262.0);
    let head = row()
        .key("speak-head")
        .pin(None, Some(14.5), Some(22.0), None)
        .gap(if room > 0.0 { 16.0 } else { 13.0 })
        .center_y()
        .instant_changes()
        .child(row().gap(8.0).center_y().child(undo).child(redo))
        .child(row().gap(8.0).center_y().child(clear).child(open))
        .child(super::marks::button(p))
        .child(super::book::mode_switch(s, p));
    let head = match (panel_w, title_w) {
        (Some(panel), Some(title)) => head.max_w((panel - 2.0 * 22.0 - title - 16.0).max(0.0)),
        _ => head,
    };
    let editor = TextArea::new("speak-text", &s.speak.text, |s| &mut s.speak.text)
        .placeholder(tf("speak.placeholder", &[("lang", &lang::name(&language(s)))]))
        .on_submit(generate)
        .on_step(super::normox::step)
        .on_menu(super::normox::ask_selected)
        .spans([super::marks::spans(s, p), super::normox::spans(s, p)].concat())
        .links(super::normox::links(s), super::normox::open)
        .build(p);
    let note = super::marks::note(s).map(|n| super::marks::warning(p, "speak-marks-note", n));
    glass_panel(p)
        .padding(22.0)
        .key("text-panel")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .gap(12.0)
        .child(row().child(text(t("speak.title")).key("text-panel-title").font(ty::TITLE).color(p.text)))
        .child(head)
        .child(editor)
        .children(note)
        .child(action_bar(s, p))
}

pub(super) fn item_made(s: &AppState) -> Option<u64> {
    match &s.speak.gen_ {
        Gen::Active(a) => Some(a.item),
        Gen::Idle => None,
    }
}

/// The active job's part, how many there are, and how much of the text is made.
pub(super) fn progress(s: &AppState) -> Option<(usize, usize, Option<f32>)> {
    let Gen::Active(a) = &s.speak.gen_ else { return None };
    Some(((a.chunks + 1).min(a.total), a.total, generated(a)))
}

fn action_bar(s: &AppState, p: Palette) -> El {
    let empty = s.speak.text.text.trim().is_empty();
    match (&s.speak.gen_, progress(s)) {
        (Gen::Active(a), Some((k, total, frac))) => {
            let elapsed = (s.shell.now - a.started).max(0.0) as f32;
            let of = if a.exact { format!("{total}") } else { format!("~{total}") };
            let heard = playbar::live_item(s) == Some(a.item);
            let silent = !s.settings.autoplay && !heard;
            // Its sound starts by itself: nothing else plays, and it has not played yet.
            let starts = listen::follows(s) && playbar::free(s) && s.queue.cursor != Some(a.item);
            let (label, sub) = if starts && !a.parts.is_empty() {
                (tf("speak.getting_ahead", &[("k", &k), ("total", &of)]), Some(t("speak.getting_ahead_sub")))
            } else if a.chunks == 0 {
                (
                    if total > 1 {
                        tf("speak.generating_part", &[("k", &k), ("total", &of)])
                    } else {
                        t("speak.generating")
                    },
                    starts.then(|| t("speak.first_words")),
                )
            } else if a.chunks >= total {
                (t("speak.finishing"), Some(t("speak.almost_done")))
            } else {
                (
                    tf("speak.generating_part", &[("k", &k), ("total", &of)]),
                    heard.then(|| t("speak.playing_as_arrives")),
                )
            };
            let sub = if silent { Some(t("speak.made_silently")) } else { sub };
            let info = col()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.0)
                        .child(text(label).font(ty::LABEL).color(p.text).grow(1.0).min_w(0.0).wrap())
                        .child(text(super::receivers::beside(s, fmt_time(elapsed))).font(ty::NUM).color(p.text_dim)),
                )
                .child(progress_bar(p, frac))
                .children(sub.map(|sub| text(sub).font(ty::CAPTION).color(p.text_faint).wrap()));
            let controls = row()
                .w_full()
                .gap(12.0)
                .center_y()
                .children((starts && s.playbar.now.is_none()).then(|| playbar::volume(s, p)))
                .child(el().grow(1.0))
                .child(playbar::autoplay_button(s, p))
                .child(
                    Button::new(t("speak.add_to_queue"))
                        .large()
                        .key("add-to-queue")
                        .disabled(empty)
                        .on_press(generate)
                        .build(p),
                )
                .child(Button::new(t("speak.stop")).large().icon(&icons::STOP).key("stop").on_press(cancel).build(p));
            col().key("bar-active").w_full().gap(12.0).child(info).child(controls)
        }
        _ => {
            let block = cannot_add(s);
            let voice_line = match shell::active_voice(s) {
                Some(v) => col()
                    .w_full()
                    .gap(2.0)
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(tf("speak.speaking_as", &[("voice", &v.name)]))
                                    .key("speaking-as-name")
                                    .font(ty::LABEL)
                                    .color(p.text)
                                    .help(v.name.clone())
                                    .truncate(),
                            )
                            .child(badge(
                                p,
                                &if v.trained { t("voice.trained") } else { t("voice.zero_shot") },
                                if v.trained { Tone::Success } else { Tone::Accent },
                            ))
                            .child(
                                Button::new(t("speak.more_recordings"))
                                    .ghost()
                                    .small()
                                    .icon(&icons::PLUS)
                                    .key("speak-ref-media")
                                    .on_press(|s| {
                                        shell::set_screen(s, Screen::Voices);
                                        super::refmedia::pick_files(s);
                                    })
                                    .build(p),
                            ),
                    )
                    .child(hint_line(s, p, block.as_deref())),
                None => col()
                    .gap(2.0)
                    .child(text(t("speak.no_voice")).font(ty::LABEL).color(p.text))
                    .child(text(block.clone().unwrap_or_default()).font(ty::CAPTION).color(p.warn).wrap()),
            };
            let go = if s.queue.open() > 0 { t("speak.add_to_queue") } else { t("speak.generate") };
            let go = Button::new(go)
                .primary()
                .large()
                .icon(&icons::SPARKLE)
                .key("generate")
                .disabled(empty || block.is_some())
                .on_press(generate)
                .build(p);
            let mut r =
                row().key("bar-idle").w_full().gap(20.0).center_y().child(col().grow(1.0).min_w(0.0).child(voice_line));
            if block.is_some()
                && shell::active_voice(s).is_none()
                && matches!(s.shell.engine, EngineStatus::Ready { .. })
            {
                r = r.child(
                    Button::new(t("speak.add_voice"))
                        .key("go-record")
                        .on_press(super::record::start_new_voice)
                        .build(p),
                );
            }
            r.child(playbar::autoplay_button(s, p)).child(go)
        }
    }
}

fn hint_line(s: &AppState, p: Palette, block: Option<&str>) -> El {
    if let Some(b) = block {
        return text(b).font(ty::CAPTION).color(p.warn).wrap();
    }
    if let Some(why) = queue::view::paused_note(s).filter(|_| s.queue.paused_why().is_some()) {
        return text(why).key("speak-queue-paused").font(ty::CAPTION).color(p.warn).wrap();
    }
    if s.shell.preparing_voice() {
        return row()
            .key("preparing")
            .gap(6.0)
            .center_y()
            .child(status_dot(p, Tone::Accent, true))
            .child(text(t("speak.preparing")).font(ty::CAPTION).color(p.text_dim));
    }
    // Here, not in the head row: the head's buttons left it no room in a window of the default size.
    let hint = match (speech_estimate(&s.speak.text.text), make_estimate(s)) {
        (Some(meta), Some(make)) => format!("{} · {meta} · {make}", t("speak.shortcut_hint")),
        (Some(meta), None) => format!("{} · {meta}", t("speak.shortcut_hint")),
        (None, _) => t("speak.shortcut_hint"),
    };
    text(hint).font(ty::CAPTION).color(p.text_faint).wrap()
}

/// The language the Style panel is for: the book's in Book mode, else the text's.
pub(crate) fn style_language(s: &AppState) -> String {
    if s.screen == Screen::Speak && s.book.shown { super::book::book_language(s) } else { language(s) }
}

/// The saved choice, off where HolosTTS cannot be used.
pub(crate) fn exact_stress(s: &AppState) -> bool {
    s.speak.exact_stress && licence::personal_only(s, Item::Model("holos")).is_none()
}

pub(crate) fn exact_ukrainian(s: &AppState) -> bool {
    let lang = style_language(s);
    holos_reads(s, &lang, &model_for(s, &lang), s.speak.exact_stress)
}

fn holos_reads(s: &AppState, code: &str, model: &str, exact_stress: bool) -> bool {
    usable(s, "holos") && holos_chosen(s, code, model, exact_stress)
}

/// The choice is HolosTTS, whatever the mode allows: Ukrainian with exact stress, and a model that hands it over (Auto
/// or OmniVoice).
pub(super) fn holos_chosen(s: &AppState, code: &str, model: &str, exact_stress: bool) -> bool {
    exact_stress && holos_speaks(s, code) && matches!(model, "auto" | "omnivoice")
}

/// VoxCPM2 and dots.tts have nothing to set the liveliness with; HolosTTS reads like a narrator.
fn takes_expressiveness(s: &AppState) -> bool {
    let holos = s.screen == Screen::Speak && exact_ukrainian(s);
    !holos && model_language(s).is_none_or(|l| !matches!(reads(s, &l).as_str(), "voxcpm" | "dots"))
}

/// Only these models have decoding steps; the converter for the native accent of an untrained voice has its own.
fn takes_quality(s: &AppState) -> bool {
    if s.screen == Screen::Speak && exact_ukrainian(s) {
        return false;
    }
    model_language(s).is_none_or(|l| {
        matches!(reads(s, &l).as_str(), "auto" | "omnivoice" | "voxcpm")
            || (accent_param(s, &l).is_some() && shell::active_voice(s).is_some_and(|v| !v.trained))
    })
}

pub(crate) fn style_panel(s: &AppState, p: Palette) -> El {
    let trained = shell::active_voice(s).is_some_and(|v: &VoiceInfo| v.trained);
    let speed = Slider::new("speed", t("speak.speed"), s.speak.speed, 0.8, 1.3)
        .step(0.05)
        .decimals(2)
        .unit("×")
        .ends(t("speak.speed_slower"), t("speak.speed_faster"))
        .on_change(|s, v| {
            s.speak.speed = (v * 100.0).round() / 100.0;
            s.speak.speed_dirty = true;
        })
        .build(p);
    // Book mode keeps its own, calmer expressiveness.
    let book = s.screen == Screen::Speak && s.book.shown;
    let expr = Slider::new(
        "expr",
        t("speak.expressiveness"),
        if book { s.book.expressiveness } else { s.speak.expressiveness },
        0.4,
        1.0,
    )
    .step(0.05)
    .ends(t("speak.expressiveness_steady"), t("speak.expressiveness_lively"))
    .on_change(move |s, v| {
        if book {
            s.book.expressiveness = v;
            s.book.settings_dirty = true;
        } else {
            s.speak.expressiveness = v;
        }
    })
    .build(p);
    let m = Slider::new("match", t("speak.voice_match"), s.speak.voice_match, 0.3, 1.0)
        .step(0.05)
        .ends(t("speak.voice_match_natural"), t("speak.voice_match_closest"))
        .on_change(|s, v| s.speak.voice_match = v)
        .build(p);
    // The captions and the help name OmniVoice's steps.
    let omnivoice = model_language(s).is_none_or(|l| matches!(reads(s, &l).as_str(), "auto" | "omnivoice"));
    let mut about = col().grow(1.0).min_w(0.0).gap(1.0).child(text(t("speak.quality")).font(ty::LABEL).color(p.text));
    let mut helps = Vec::new();
    if omnivoice {
        let caption = if s.speak.quality == Quality::Best {
            t("speak.quality_best_caption")
        } else {
            t("speak.quality_fast_caption")
        };
        about = about.child(text(caption).font(ty::CAPTION).color(p.text_faint).wrap());
        helps = vec![t("speak.quality_best_help"), t("speak.quality_fast_help")];
    }
    let quality =
        row().key("quality").w_full().center_y().justify_between().gap(10.0).child(about).child(segmented_help(
            p,
            "quality-pick",
            &[&t("speak.quality_best"), &t("speak.quality_fast")],
            &helps.iter().map(String::as_str).collect::<Vec<_>>(),
            usize::from(s.speak.quality == Quality::Fast),
            |s, i| s.speak.quality = if i == 1 { Quality::Fast } else { Quality::Best },
        ));
    let mut c = section_panel(p, &t("speak.style")).key("style-panel").w_full().gap(14.0);
    // Redub shares this panel but chooses its languages itself.
    if s.screen == Screen::Speak {
        c = c.child(language_row(s, p));
    }
    if let Some(row) = model_row(s, p) {
        c = c.child(row);
    }
    if s.screen == Screen::Redub
        && let Some(row) = super::redub::speech_language(s).and_then(|lang| super::normox::style_row(s, p, &lang))
    {
        c = c.child(row);
    }
    if s.screen == Screen::Speak && accent_applies(s, &style_language(s)) {
        c = c.child(accent_block(s, p, "speak-accent"));
    }
    // Voice match needs a trained voice: what does not apply is not shown.
    if !super::redub::converting(s) {
        c = c.child(speed);
        if takes_expressiveness(s) {
            c = c.child(expr);
        }
    }
    if trained {
        c = c.child(m);
    }
    if !super::redub::converting(s) && takes_quality(s) {
        c = c.child(quality);
    }
    if trained && !super::setuprun::has(s, "training") {
        c = c.child(super::setuprun::install_line(s, p, "training", &t("speak.voice_match")));
    }
    c
}

pub fn model(s: &AppState) -> String {
    model_for(s, &style_language(s))
}

pub(super) fn usable(s: &AppState, id: &str) -> bool {
    licence::personal_only(s, Item::Model(id)).is_none()
}

/// The Model choice for text in `code`: Auto when the chosen model does not speak it or is for personal use only.
pub fn model_for(s: &AppState, code: &str) -> String {
    let ok = s.shell.speech_models.iter().any(|m| m.id == s.speak.model && m.languages.iter().any(|l| l == code))
        && usable(s, &s.speak.model);
    if ok { s.speak.model.clone() } else { "auto".into() }
}

/// The id of the model that reads `code`: the one Auto takes, when Auto is chosen.
pub fn reads(s: &AppState, code: &str) -> String {
    read_by(s, code, &model_for(s, code), false)
}

pub(super) fn read_by(s: &AppState, code: &str, model: &str, exact_stress: bool) -> String {
    if holos_reads(s, code, model, exact_stress) {
        return "holos".into();
    }
    let auto = s.shell.speech_models.iter().find(|m| m.auto.iter().any(|l| l == code) && usable(s, &m.id));
    auto.filter(|_| model == "auto").map_or_else(|| model.to_owned(), |m| m.id.clone())
}

/// Whether another model than `short`, which just ran out of memory, reads the text: the engine's Auto then takes any
/// other one that speaks the language.
pub(super) fn read_without(s: &AppState, code: &str, model: &str, exact_stress: bool, short: &str) -> bool {
    let reads = read_by(s, code, model, exact_stress);
    let mut others = s.shell.speech_models.iter().filter(|m| m.id != short && usable(s, &m.id));
    reads != short || model == "auto" && reads != "holos" && others.any(|m| m.languages.iter().any(|l| l == code))
}

/// ZONOS3-Mini takes only the timbre from the reference clip, and reads every language with its own accent.
pub fn copies_accent(s: &AppState, code: &str) -> bool {
    reads(s, code) != "zonos"
}

/// How clearly `code` sounds in the model that reads it: `good`, `fair` or `weak`.
pub fn clarity<'a>(s: &'a AppState, code: &str) -> Option<&'a str> {
    if exact_stress(s) && holos_offered(s, code) && matches!(model_for(s, code).as_str(), "auto" | "omnivoice") {
        return None;
    }
    let id = reads(s, code);
    s.shell.speech_models.iter().find(|m| m.id == id)?.quality.get(code).map(String::as_str)
}

/// `of` is the language or the model it stands beside.
pub fn clarity_badge(p: Palette, of: &str, status: &str) -> Option<El> {
    let (label, help, tone) = match status {
        "good" => (t("speak.quality_good"), t("speak.quality_good_help"), Tone::Success),
        "fair" => (t("speak.quality_fair"), t("speak.quality_fair_help"), Tone::Warning),
        "weak" => (t("speak.quality_weak"), t("speak.quality_weak_help"), Tone::Danger),
        _ => return None,
    };
    Some(badge(p, &label, tone).key(format!("clarity-{of}")).help(help))
}

/// Speak's language, or the language Redub speaks (none in Convert voice).
fn model_language(s: &AppState) -> Option<String> {
    match s.screen {
        Screen::Speak => Some(style_language(s)),
        Screen::Redub => super::redub::speech_language(s),
        _ => None,
    }
}

fn model_help(id: &str) -> String {
    match id {
        "omnivoice" => t("speak.model_omnivoice"),
        "voxcpm" => t("speak.model_voxcpm"),
        "chatterbox" => t("speak.model_chatterbox"),
        "zonos" => t("speak.model_zonos"),
        "dots" => t("speak.model_dots"),
        "qwen" => t("speak.model_qwen"),
        _ => String::new(),
    }
}

pub(super) fn model_label(s: &AppState, id: &str) -> String {
    if id == "auto" {
        return t("speak.model_auto");
    }
    if id == "holos" {
        return "HolosTTS".to_owned();
    }
    let installed = s.shell.speech_models.iter().find(|m| m.id == id).map(|m| m.name.clone());
    installed.or_else(|| Some(super::setuprun::component(id)?.label())).unwrap_or_else(|| id.to_owned())
}

fn holos_offered(s: &AppState, code: &str) -> bool {
    s.screen == Screen::Speak && holos_speaks(s, code)
}

/// HolosTTS is offered for Ukrainian when it is installed: it is picked as a model, not a checkbox.
pub(super) fn holos_speaks(s: &AppState, code: &str) -> bool {
    code == "uk" && super::setuprun::has(s, "ukrainian")
}

/// One model alone is no choice.
pub(super) fn has_model_choice(s: &AppState, holos_offered: bool) -> bool {
    s.shell.speech_models.len() > 1 || holos_offered
}

fn model_row(s: &AppState, p: Palette) -> Option<El> {
    let code = model_language(s)?;
    if !has_model_choice(s, holos_offered(s, &code)) {
        return None;
    }
    let chosen = if exact_ukrainian(s) { "holos".to_owned() } else { model_for(s, &code) };
    let unsupported = (s.speak.model != "auto" && chosen == "auto" && usable(s, &s.speak.model))
        .then(|| s.shell.speech_models.iter().find(|m| m.id == s.speak.model))
        .flatten()
        .map(|m| tf("speak.model_unsupported", &[("model", &m.name), ("lang", &lang::name(&code))]));
    let label = model_label(s, &chosen);
    let head = row()
        .key("speak-model")
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .gap(1.0)
                .min_w(0.0)
                .child(text(t("speak.model")).font(ty::LABEL).color(p.text))
                .child(text(t("speak.model_caption")).font(ty::CAPTION).color(p.text_faint).wrap()),
        )
        .child(dropdown_chip(
            p,
            "speak-model-chip",
            &icons::SPARKLE,
            &label,
            tf("speak.model_chip", &[("model", &label)]),
            true,
            |s: &mut AppState| s.speak.model_menu = !s.speak.model_menu,
        ));
    let mut c = col().w_full().gap(8.0).child(head);
    if let Some(note) = unsupported {
        c = c.child(text(note).font(ty::CAPTION).color(p.text_faint).wrap());
    }
    Some(c)
}

fn model_ids(s: &AppState, code: &str) -> Vec<String> {
    offered_models(s, holos_offered(s, code))
}

/// A Model menu's items: HolosTTS first when it is offered, then Auto and the installed models; those for personal
/// use only are last.
pub(super) fn offered_models(s: &AppState, holos_offered: bool) -> Vec<String> {
    let holos = holos_offered.then(|| "holos".to_owned());
    let all = holos.into_iter().chain(["auto".to_owned()]).chain(s.shell.speech_models.iter().map(|m| m.id.clone()));
    let (usable, greyed): (Vec<_>, Vec<_>) = all.partition(|id| usable(s, id));
    [usable, greyed].concat()
}

pub fn model_overlay(s: &AppState, p: Palette) -> Option<El> {
    if !s.speak.model_menu {
        return None;
    }
    let code = model_language(s)?;
    let chosen = if exact_ukrainian(s) { "holos".to_owned() } else { model_for(s, &code) };
    let rows = model_ids(s, &code).into_iter().map(|id| {
        let (key, on, picked) = (format!("speak-model-{id}"), chosen == id, id.clone());
        let pick = move |s: &mut AppState| {
            s.speak.model_menu = false;
            pick_model(s, &picked);
        };
        let pick = licence::personal_only(s, Item::Model(&id)).map_or(Ok(pick), Err);
        model_item(s, p, key, &id, &code, on, pick)
    });
    Some(model_menu(p, "speak-model", "speak-model-chip".into(), |s| s.speak.model_menu = false, rows))
}

/// A menu of models at the element `anchor`, over a layer that calls `close`; its parts' keys start with `key`.
pub(super) fn model_menu(
    p: Palette,
    key: &str,
    anchor: String,
    close: fn(&mut AppState),
    rows: impl Iterator<Item = El>,
) -> El {
    let scrim = el().key(format!("{key}-scrim")).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).on_press(close);
    let panel = col()
        .key(format!("{key}-menu"))
        .w(340.0)
        .padding(10.0)
        .radius(theme::radius::PANEL + 4.0)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.97))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .backdrop_blur(28.0)
        .min_h(0.0)
        // A press on a greyed model stays here: it would reach the scrim and close the menu.
        .on_press(|_: &mut AppState| {})
        .anchored_fit(anchor, Side::Bottom, Align::End, 8.0)
        .transition(rune::Transition::scale(0.98))
        .child(
            col()
                .key(format!("{key}-list"))
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(12.0)
                .child(col().w_full().gap(2.0).children(rows)),
        );
    el().key(format!("{key}-layer"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(scrim)
        .child(glass_edge(p, panel))
}

/// One row of a menu of models; `pick` can be why it cannot be picked.
pub(super) fn model_item(
    s: &AppState,
    p: Palette,
    key: String,
    id: &str,
    code: &str,
    on: bool,
    pick: Result<impl Fn(&mut AppState) + 'static, String>,
) -> El {
    let why = pick.as_ref().err().cloned();
    let help = match id {
        "auto" => t("speak.model_auto_help"),
        "holos" => t("speak.model_holos"),
        _ => model_help(id),
    };
    let label = model_label(s, id);
    let model = s.shell.speech_models.iter().find(|m| m.id == id).filter(|_| why.is_none());
    let clear = model.and_then(|m| m.quality.get(code)).and_then(|status| clarity_badge(p, id, status));
    let speed = model.filter(|m| m.speed > 0.0).map(|m| {
        badge(p, &format!("{}×", m.speed), Tone::Neutral)
            .key(format!("speed-{id}"))
            .help(tf("speak.model_speed_help", &[("x", &m.speed)]))
    });
    let name = text(label.clone()).font(ty::LABEL).color(p.text).a11y_hidden();
    let said = text(why.clone().unwrap_or(help)).font(ty::CAPTION).color(p.text_faint).wrap().a11y_hidden();
    let item = row()
        .key(key)
        .role("button")
        .label(label)
        .checked(on)
        .w_full()
        .min_h(40.0)
        .px(12.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(16.0)
        .fill(if on { p.accent.alpha(0.16) } else { Color::TRANSPARENT })
        .motion(motion::UI)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(name.opacity(if why.is_some() { licence::GREYED } else { 1.0 }))
                        .children(clear)
                        .children(speed),
                )
                .child(said),
        )
        .child(el().w(16.0).children(on.then(|| icon_el(&icons::CHECK, 14.0, p.accent))));
    match pick {
        Ok(pick) => item.hover(p.glass_hover).focusable(true).on_press(pick),
        Err(why) => item.aria_disabled(true).focusable(true).help(why),
    }
}

pub fn model_languages(s: &AppState) -> Option<&[String]> {
    s.shell.speech_models.iter().find(|m| m.id == s.speak.model && usable(s, &m.id)).map(|m| m.languages.as_slice())
}

pub(super) fn take_settings(s: &mut AppState, was: &Value) {
    take_choices(s, was);
    take_accent(s, was);
}

/// The settings that are the same for every voice.
fn take_choices(s: &mut AppState, was: &Value) {
    let number = |key: &str| was[key].as_f64().map(|n| n as f32);
    if let Some(speed) = number("speed") {
        (s.speak.speed, s.speak.speed_dirty) = (speed, true);
    }
    s.speak.voice_match = number("voice_match").unwrap_or(s.speak.voice_match);
    match was["quality"].as_str() {
        Some("fast") => s.speak.quality = Quality::Fast,
        Some("best") => s.speak.quality = Quality::Best,
        _ => {}
    }
    let model = was["model"].as_str().filter(|id| usable(s, id)).unwrap_or("auto").to_owned();
    // A greyed choice reads as Auto already, and comes back in Personal mode.
    if model != "auto" || usable(s, &s.speak.model) {
        (s.speak.model, s.speak.model_dirty) = (model, true);
    }
}

fn take_accent(s: &mut AppState, was: &Value) {
    // "own" is also what the engine keeps where the accent is no choice.
    let native = was["accent"] == "native-us";
    if native || accent_param(s, was["language"].as_str().unwrap_or_default()).is_some() {
        (s.speak.native_accent, s.speak.accent_dirty) = (native, true);
    }
}

fn set_exact_stress(s: &mut AppState, on: bool) {
    if s.speak.exact_stress != on && usable(s, "holos") && holos_offered(s, &style_language(s)) {
        s.speak.exact_stress = on;
        if !s.shell.scripted() {
            super::onboarding::save_setting("exact_stress", serde_json::json!(on));
        }
    }
}

/// The model and the exact stress that a menu's item stands for: HolosTTS is OmniVoice's place with exact stress on,
/// and where it is offered another model turns exact stress off.
pub(super) fn picked_model<'a>(s: &AppState, id: &'a str, holos_offered: bool, exact_stress: bool) -> (&'a str, bool) {
    let holos = id == "holos";
    let exact_stress = if holos_offered && usable(s, "holos") { holos } else { exact_stress };
    (if holos { "omnivoice" } else { id }, exact_stress)
}

fn pick_model(s: &mut AppState, id: &str) {
    let (id, exact_stress) = picked_model(s, id, holos_offered(s, &style_language(s)), s.speak.exact_stress);
    set_exact_stress(s, exact_stress);
    s.speak.model = id.to_owned();
    s.speak.model_dirty = true;
    // A book keeps its language: a model that does not speak it gives way to Auto, as the note under Model says.
    if s.screen != Screen::Speak || s.book.shown {
        return;
    }
    let Some(langs) = model_languages(s).map(<[String]>::to_vec) else { return };
    if langs.contains(&style_language(s)) {
        return;
    }
    let own = shell::active_voice(s).map(|v| v.lang().to_owned());
    let next = own
        .filter(|v| langs.contains(v))
        .or_else(|| langs.iter().find(|l| *l == "en").cloned())
        .or_else(|| langs.first().cloned());
    if let Some(next) = next {
        set_language(s, &next);
    }
}

fn language_row(s: &AppState, p: Palette) -> El {
    let code = style_language(s);
    let voice = shell::active_voice(s);
    let head = row()
        .key("speak-lang")
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(
            col()
                .grow(1.0)
                .gap(1.0)
                .min_w(0.0)
                .child(text(t("speak.language")).font(ty::LABEL).color(p.text))
                .child(text(t("speak.language_caption")).font(ty::CAPTION).color(p.text_faint).wrap()),
        )
        .child(lang::chip(&p, "speak-lang-chip", &lang::label(&code), lang::Target::Speak, voice.is_some()));
    let mut c = col().w_full().gap(8.0).child(head);
    if let Some(found) = s
        .speak
        .text_language
        .clone()
        .filter(|f| !(s.screen == Screen::Speak && s.book.shown) && !code.starts_with(f.as_str()))
    {
        let note = tf("speak.text_language", &[("lang", &lang::name(&found)), ("picked", &lang::name(&code))]);
        c = c.child(
            col()
                .key("speak-text-lang")
                .w_full()
                .gap(8.0)
                .padding(10.0)
                .radius(super::theme::radius::CONTROL)
                .fill(p.warn.alpha(0.08))
                .border(1.0, p.warn.alpha(0.25))
                .child(text(note).font(ty::CAPTION).color(p.warn).wrap())
                .child(
                    row().child(
                        Button::new(t("speak.switch_language"))
                            .small()
                            .icon(&lang::GLOBE)
                            .key("speak-text-lang-switch")
                            .on_press(move |s| set_language(s, &found))
                            .build(p),
                    ),
                ),
        );
    }
    if exact_ukrainian(s) {
        c = c.child(text(t("speak.stress_exact")).font(ty::CAPTION).color(p.text_faint).wrap());
    } else if code == "uk" {
        c = c.child(
            text(tf("speak.stress_hint", &[("word", &"співак+ом")])).font(ty::CAPTION).color(p.text_faint).wrap(),
        );
        if !super::setuprun::has(s, "ukrainian") && usable(s, "holos") {
            c = c.child(super::setuprun::install_line(s, p, "ukrainian", &t("speak.exact_stress")));
        }
    } else if code == "ru" {
        c = c.child(text(tf("speak.stress_hint", &[("word", &"м+ука")])).font(ty::CAPTION).color(p.text_faint).wrap());
    }
    // The voice is copied from its clip and the clip's words, which Whisper writes down badly in these languages.
    if let Some(clip) = voice.map(|v| if v.references.contains(&code) { code.as_str() } else { v.lang() })
        && super::setuprun::OMNIASR_LANGUAGES.contains(&clip)
        && !super::setuprun::has(s, "omniasr")
    {
        c = c.child(super::setuprun::install_line(
            s,
            p,
            "omniasr",
            &tf("components.omniasr.need", &[("language", &lang::name(clip))]),
        ));
    }
    // HolosTTS takes only the timbre from the reference clip, never its accent: a clip in another language is fine.
    if let Some(v) = voice.filter(|v| v.lang() != code && !exact_ukrainian(s) && copies_accent(s, &code)) {
        let (rec, target) = (lang::name(v.lang()), lang::name(&code));
        let has_ref = v.references.contains(&code);
        if accent_applies(s, &code) {
            // The Accent choice below says what happens and offers the English clip.
            return c;
        }
        let hint = if has_ref && v.designed {
            tf("speak.designed_has_ref", &[("recorded", &rec), ("lang", &target)])
        } else if has_ref {
            tf("speak.recorded_in_has_ref", &[("recorded", &rec), ("lang", &target)])
        } else if v.designed {
            tf("speak.designed_no_ref", &[("recorded", &rec), ("lang", &target)])
        } else {
            tf("speak.recorded_in_no_ref", &[("recorded", &rec), ("lang", &target)])
        };
        let mut box_ = col()
            .key("speak-lang-hint")
            .w_full()
            .gap(8.0)
            .padding(10.0)
            .radius(super::theme::radius::CONTROL)
            .fill(p.accent.alpha(0.07))
            .border(1.0, p.accent.alpha(0.2))
            .child(text(hint).font(ty::CAPTION).color(p.text_dim).wrap());
        if !has_ref && v.designed {
            if super::refclip::can_make(s, v, &code) {
                box_ = box_.child(super::refclip::make_offer(s, p, "speak-lang-make", &code));
            }
        } else if !has_ref {
            let c2 = code.clone();
            box_ = box_.child(
                row().child(
                    Button::new(tf("speak.record_reference", &[("lang", &target)]))
                        .small()
                        .icon(&icons::MIC)
                        .key("speak-lang-ref")
                        .on_press(move |s| {
                            super::refclip::start_language(s, &c2);
                            shell::set_screen(s, Screen::Voices);
                        })
                        .build(p),
                ),
            );
        }
        c = c.child(box_);
    }
    c
}

pub(crate) fn accent_summary(s: &AppState) -> String {
    if !native_possible(s) {
        return t("speak.summary_own_not_set_up");
    }
    if !s.speak.native_accent {
        return t("speak.summary_own");
    }
    match s.speak.native_voice {
        NativeVoice::Auto => t("speak.summary_native_closest"),
        NativeVoice::Male => t("speak.summary_native_male"),
        NativeVoice::Female => t("speak.summary_native_female"),
    }
}

pub(crate) fn accent_block(s: &AppState, p: Palette, key: &str) -> El {
    let voice = shell::active_voice(s);
    let trained = voice.is_some_and(|v| v.trained);
    let possible = native_possible(s);
    let rec = voice.map(|v| lang::name(v.reference_lang())).unwrap_or_default();
    let detected = voice.is_some_and(|v| v.reference_language.is_some());
    let native = possible && s.speak.native_accent;
    let pick = segmented_fill(
        p,
        &format!("{key}-pick"),
        &[&t("speak.accent_native"), &t("speak.accent_own")],
        &[
            &if trained && !s.shell.zero_shot_vc {
                t("speak.accent_native_help_trained")
            } else if possible {
                t("speak.accent_native_help_zero_shot")
            } else {
                t("speak.accent_native_help_missing")
            },
            &t("speak.accent_own_help"),
        ],
        usize::from(!native),
        possible,
        |s, i| {
            s.speak.native_accent = i == 0;
            s.speak.accent_dirty = true;
        },
    );
    let caption = if native && trained && !s.shell.zero_shot_vc {
        t("speak.accent_caption_trained")
    } else if native {
        t("speak.accent_caption_zero_shot")
    } else if detected {
        tf("speak.accent_caption_clip", &[("lang", &rec)])
    } else {
        tf("speak.accent_caption_recordings", &[("lang", &rec)])
    };
    let mut c = col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(text(t("speak.accent")).font(ty::LABEL).color(p.text))
        .child(pick)
        .child(text(caption).font(ty::CAPTION).color(p.text_faint).wrap());
    if !native {
        let hint = if possible { t("speak.accent_hint") } else { t("speak.accent_hint_missing") };
        c = c.child(
            col()
                .key(format!("{key}-hint"))
                .w_full()
                .gap(8.0)
                .padding(10.0)
                .radius(theme::radius::CONTROL)
                .fill(p.warn.alpha(0.08))
                .border(1.0, p.warn.alpha(0.25))
                .child(text(hint).font(ty::CAPTION).color(if possible { p.text_dim } else { p.warn }).wrap())
                .child(
                    row().gap(8.0).child(
                        Button::new(t("speak.add_english_clip"))
                            .small()
                            .icon(&icons::MIC)
                            .key(format!("{key}-add-en"))
                            .on_press(|s| add_reference(s, "en"))
                            .build(p),
                    ),
                )
                .children(
                    (!s.shell.zero_shot_vc)
                        .then(|| super::setuprun::install_line(s, p, "native_accent", &t("speak.native_accent"))),
                ),
        );
    }
    // A book's voices each get the native speaker closest to their own pitch.
    if native && !(s.screen == Screen::Speak && s.book.shown) {
        let v = s.speak.native_voice;
        let sel = match v {
            NativeVoice::Auto => 0,
            NativeVoice::Male => 1,
            NativeVoice::Female => 2,
        };
        let pick = segmented_fill(
            p,
            &format!("{key}-speaker-pick"),
            &[&t("speak.speaker_auto"), &t("speak.speaker_male"), &t("speak.speaker_female")],
            &[&t("speak.speaker_auto_help"), &t("speak.speaker_male_help"), &t("speak.speaker_female_help")],
            sel,
            true,
            |s, i| {
                s.speak.native_voice = [NativeVoice::Auto, NativeVoice::Male, NativeVoice::Female][i.min(2)];
                s.speak.accent_dirty = true;
            },
        );
        c = c.child(
            row()
                .key(format!("{key}-speaker"))
                .w_full()
                .center_y()
                .gap(10.0)
                .child(text(t("speak.speaker")).font(ty::LABEL).color(p.text))
                .child(el().grow(1.0).min_w(0.0).child(pick)),
        );
    }
    c
}

pub(crate) fn results_head(
    s: &AppState,
    p: Palette,
    kind: trash::Kind,
    count: usize,
    more: bool,
    chip_key: &str,
) -> El {
    row()
        .key(format!("{chip_key}-head"))
        .pin(None, Some(16.5), Some(22.0), None)
        .gap(8.0)
        .center_y()
        .children((count > 0).then(|| badge(p, &format!("{count}{}", if more { "+" } else { "" }), Tone::Neutral)))
        .child(super::history::refresh_button(s, p, kind))
        .child(super::formats::output_chip(s, p, chip_key))
}

fn results_panel(s: &AppState, p: Palette, own_scroll: bool) -> El {
    let more = super::history::has_older(s, trash::Kind::Speak);
    let head = results_head(s, p, trash::Kind::Speak, s.speak.takes.len(), more, "speak-outfmt");
    let body = if s.speak.takes.is_empty() {
        col().key("takes-empty").w_full().grow(1.0).justify_center().child(empty_state(
            p,
            &icons::WAVE,
            &t("speak.results_empty"),
            &t("speak.results_empty_sub"),
        ))
    } else {
        let list = col()
            .w_full()
            .gap(8.0)
            .children(s.speak.takes.iter().map(|t| take_row(s, p, t)))
            .children(more.then(|| super::history::older_button(s, p, trash::Kind::Speak)));
        if own_scroll {
            col()
                .key("takes")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(14.0)
                .child(list)
        } else {
            col().key("takes").w_full().child(list)
        }
    };
    section_panel(p, &t("speak.results"))
        .key("results-panel")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(10.0)
        .child(head)
        .child(body)
}

/// Line breaks would make the truncated label as tall as the paragraph.
pub(super) fn one_line(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(140) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

fn take_row(s: &AppState, p: Palette, take: &Take) -> El {
    let id = take.id;
    let on = playbar::playing(s, &take.play);
    let label = if on { t("speak.pause") } else { t("speak.play") };
    let play = play_button(p, format!("play{id}"), label, on, move |s| toggle_take(s, id));
    let path = take.path.clone();
    let path2 = take.path.clone();
    let reveal = icon_button(p, &format!("reveal{id}"), &icons::FOLDER, &t("speak.show_in_folder"), move |s| {
        if let Err(e) = reveal_file(&path) {
            shell::toast(s, Tone::Danger, e);
        }
    });
    let open = icon_button(p, &format!("open{id}"), &icons::OPEN, &t("speak.open_take"), move |s| {
        if let Err(e) = open_file(&path2) {
            shell::toast(s, Tone::Danger, e);
        }
    });
    let meta = match take.elapsed_s {
        Some(e) => tf("speak.take_meta", &[("length", &fmt_time(take.duration_s)), ("secs", &format!("{e:.1}"))]),
        None => fmt_time(take.duration_s),
    };
    let menu = super::formats::Menu {
        anchor: format!("export-take{id}"),
        src: take.path.clone(),
        audio: take.play.clone(),
        duration_s: take.duration_s,
        ..Default::default()
    };
    let why = licence::personal_only(s, Item::Result { personal: take.personal });
    let export = super::formats::export_button(p, menu, true, why.clone());
    glass_card(p)
        .key(format!("take{id}"))
        .w_full()
        .padding(10.0)
        .gap(10.0)
        .child(
            row().w_full().gap(10.0).center_y().child(play).child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text(one_line(&take.text))
                            .key("take-name")
                            .font(ty::LABEL)
                            .color(p.text)
                            .opacity(if why.is_some() { licence::GREYED } else { 1.0 })
                            .truncate(),
                    )
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(8.0)
                            .center_y()
                            .child(text(meta).font(ty::CAPTION).color(p.text_faint))
                            .children(why.map(|why| licence::personal_note(p, format!("take-personal{id}"), why))),
                    ),
            ),
        )
        .child(if trash::confirming(s, trash::Kind::Speak, id) {
            trash::confirm_row(s, p, trash::Kind::Speak, id, &take.path, &take.play)
        } else {
            row().w_full().gap(8.0).center_y().child(export).child(reveal).child(open).child(trash::button(
                p,
                trash::Kind::Speak,
                id,
            ))
        })
}

const SAMPLE: &str = "Welcome back. In a few seconds this paragraph will be read in my own voice, one sentence after another, \
starting to play before the last sentence has even been generated.";

pub(super) fn demo_voice(s: &mut AppState, trained: bool) {
    s.screen = Screen::Speak;
    s.shell.voices = vec![
        VoiceInfo {
            id: "me".into(),
            name: "My voice".into(),
            preset: Some("standard".into()),
            dataset_minutes: 6.4,
            parts: 5,
            trained,
            trained_epochs: if trained { 300 } else { 0 },
            ..Default::default()
        },
        VoiceInfo {
            id: "pro".into(),
            name: "Studio take".into(),
            preset: Some("pro".into()),
            dataset_minutes: 15.0,
            parts: 12,
            trained: true,
            trained_epochs: 300,
            ..Default::default()
        },
    ];
    s.shell.active_voice = Some("me".into());
    s.shell.set_engine(EngineStatus::Ready {
        device: Some("NVIDIA GeForce RTX 4070".into()),
        tts: Some("ready".into()),
        rvc: Some("ready".into()),
    });
}

fn demo_takes(s: &mut AppState) {
    let mk = |id, text: &str, d, e| Take {
        id,
        text: text.into(),
        voice: "My voice".into(),
        path: format!("/tmp/out{id}.wav").into(),
        play: format!("/tmp/out{id}.wav").into(),
        duration_s: d,
        elapsed_s: Some(e),
        created: 0.0,
        personal: true,
    };
    s.speak.takes = vec![
        mk(
            3,
            "Welcome back. In a few seconds this paragraph will be read in my own voice.\n\nA second paragraph follows after an empty line, and a third one after it.\n\nThat is all.",
            14.2,
            9.1,
        ),
        mk(2, "The quick brown fox jumps over the lazy dog.", 3.8, 2.6),
        mk(1, "Hello, this is a test of my cloned voice.", 3.1, 2.2),
    ];
}

pub fn scene_idle(s: &mut AppState) {
    demo_voice(s, true);
}

pub fn scene_idle_long_name(s: &mut AppState) {
    scene_typed(s);
    s.shell.voices[0].name = "The narrator of the long winter evenings by the fire".into();
}

pub fn scene_typed(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE);
}

pub fn scene_idle_queue(s: &mut AppState) {
    scene_typed(s);
    s.queue.set_paused(true);
    queue::view::demo_waiting(s);
}

pub fn scene_paused_memory(s: &mut AppState) {
    queue::view::scene_paused_memory(s);
    scene_typed(s);
}

pub fn scene_opened_item(s: &mut AppState) {
    scene_idle_queue(s);
    let item = s.queue.items[1].clone();
    load_item(s, &item);
}

const SAMPLE_UK: &str = "Привіт! За хвилину цей абзац прозвучить моїм власним голосом, речення за реченням, і почне грати ще до того, як буде готове останнє.";

pub fn scene_language_uk(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE_UK);
    s.speak.languages.insert("me".into(), "uk".into());
}

pub fn scene_text_language(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE_UK);
    s.speak.text_language = Some("uk".into());
}

fn demo_status(id: &str, lang: &str) -> &'static str {
    match (id, lang) {
        ("voxcpm", "he") => "fair",
        (_, "he") => "weak",
        _ => "good",
    }
}

pub(crate) fn demo_models(s: &mut AppState) {
    use crate::engine::protocol::SpeechModel;
    let model = |id: &str, name: &str, langs: &[&str]| SpeechModel {
        id: id.into(),
        name: name.into(),
        languages: langs.iter().map(|c| (*c).to_owned()).collect(),
        auto: if id == "omnivoice" { langs.iter().map(|c| (*c).to_owned()).collect() } else { Vec::new() },
        quality: langs.iter().map(|c| ((*c).to_owned(), demo_status(id, c).to_owned())).collect(),
        speed: match id {
            "omnivoice" => 7.8,
            "voxcpm" => 1.1,
            "chatterbox" => 2.8,
            "zonos" => 13.7,
            "qwen" => 3.6,
            _ => 5.0,
        },
        design: matches!(id, "omnivoice" | "voxcpm" | "qwen"),
        design_languages: match id {
            "omnivoice" | "voxcpm" | "qwen" => langs.iter().map(|c| (*c).to_owned()).collect(),
            _ => Vec::new(),
        },
        design_with: Default::default(),
        design_quality: Default::default(),
        marks: match id {
            "omnivoice" => ["laugh", "sigh", "oh", "ah", "hmm", "slow", "fast"].as_slice(),
            "voxcpm" | "zonos" => &["whisper", "shout", "sad", "happy", "angry", "slow", "fast"],
            _ => &["slow", "fast"],
        }
        .iter()
        .map(|m| (*m).to_owned())
        .collect(),
    };
    s.shell.speech_models = vec![
        model("omnivoice", "OmniVoice", &["en", "uk", "de", "pl", "he"]),
        model("voxcpm", "VoxCPM2", &["en", "de", "pl", "he"]),
        model("chatterbox", "Chatterbox", &["en", "de", "pl", "he"]),
        model("zonos", "ZONOS3-Mini", &["en", "uk", "de", "pl", "he"]),
        model("dots", "dots.tts", &["en", "uk", "de", "pl", "he"]),
        model("qwen", "Qwen3-TTS", &["en", "de"]),
    ];
}

pub fn scene_models(s: &mut AppState) {
    demo_voice(s, true);
    demo_models(s);
    s.speak.text = TextEdit::new(SAMPLE);
    s.speak.model = "voxcpm".into();
}

pub fn scene_model_menu(s: &mut AppState) {
    scene_models(s);
    s.speak.model_menu = true;
}

const SAMPLE_MARKS: &str = "Well [laugh] that went better than I thought. [whisper] Don't tell anyone yet. \
[slow] We start on Monday.";

pub fn scene_marks(s: &mut AppState) {
    scene_models(s);
    s.speak.model = "chatterbox".into();
    s.speak.text = TextEdit::new(SAMPLE_MARKS);
}

pub fn scene_normox(s: &mut AppState) {
    scene_typed(s);
    super::normox::demo(s);
}

pub fn scene_normox_downloading(s: &mut AppState) {
    scene_typed(s);
    super::normox::demo_fetch(s, 40, true);
}

pub fn scene_normox_updating(s: &mut AppState) {
    scene_typed(s);
    super::normox::demo_fetch(s, 65, false);
}

pub fn scene_normox_menu(s: &mut AppState) {
    scene_normox(s);
    super::normox::open(s, "1", Some([212.0, 139.0, 115.0, 22.0]));
}

pub fn scene_normox_selected(s: &mut AppState) {
    scene_typed(s);
    super::normox::demo_selected(s);
}

pub fn scene_marks_menu(s: &mut AppState) {
    scene_marks(s);
    s.speak.model = "omnivoice".into();
    s.speak.marks_menu = true;
}

pub fn scene_marks_menu_voxcpm(s: &mut AppState) {
    scene_marks_menu(s);
    s.speak.model = "voxcpm".into();
}

pub fn scene_marks_menu_chatterbox(s: &mut AppState) {
    scene_marks_menu(s);
    s.speak.model = "chatterbox".into();
}

pub fn scene_guide(s: &mut AppState) {
    scene_marks(s);
    s.speak.guide = true;
}

pub fn scene_model_unsupported(s: &mut AppState) {
    scene_language_uk(s);
    demo_models(s);
    s.speak.model = "chatterbox".into();
}

pub fn scene_language_uk_no_extension(s: &mut AppState) {
    scene_language_uk(s);
    s.shell.components = Some(
        ["speech", "omnivoice", "training", "translation", "native_accent", "music_removal"].map(String::from).to_vec(),
    );
}

pub fn scene_language_designed(s: &mut AppState) {
    demo_voice(s, false);
    s.shell.voices[0].designed = true;
    s.shell.clip_languages = vec!["ru".into(), "uk".into()];
    s.speak.languages.insert("me".into(), "ru".into());
}

pub fn scene_language_designed_making(s: &mut AppState) {
    scene_language_designed(s);
    s.voices.refclip.making = Some(super::refclip::Making::scene("me", "ru"));
}

pub fn scene_language_designed_no_dots(s: &mut AppState) {
    scene_language_designed(s);
    s.shell.components = Some(["speech", "omnivoice", "qwen"].map(String::from).to_vec());
}

pub fn scene_language_designed_made(s: &mut AppState) {
    scene_language_designed(s);
    s.shell.voices[0].references = vec!["ru".into()];
}

fn demo_voice_uk(s: &mut AppState, trained: bool) {
    demo_voice(s, trained);
    for v in &mut s.shell.voices {
        v.language = "uk".into();
    }
    s.speak.languages.insert("me".into(), "en".into());
    s.speak.text = TextEdit::new(SAMPLE);
}

pub fn scene_history(s: &mut AppState) {
    demo_voice(s, true);
    let id = s.speak.new_take_id();
    s.speak.takes.push(Take {
        id,
        text: "Good morning! This one was made just now, after the restart.".into(),
        voice: "My voice".into(),
        path: "/data/outputs/20261113_150102.mp3".into(),
        play: "/data/tmp/play/20261113_150102.wav".into(),
        duration_s: 4.2,
        elapsed_s: Some(3.1),
        created: 1_794_582_062.0,
        personal: true,
    });
    let page = json!({ "more": true, "results": [
        { "id": "20261113_141500", "kind": "speak", "legacy": false, "name": "20261113_141500.mp3", "created": 1_794_578_900.5,
          "path": "/data/outputs/20261113_141500.mp3", "path_play": null, "video_path": null, "duration_s": 14.2, "elapsed_s": 9.1,
          "format": "mp3", "voice_id": "me", "voice_name": "My voice", "language": "en", "accent": "own",
          "text": "Welcome back. In a few seconds this paragraph will be read in my own voice.\n\nA second paragraph follows." },
        { "id": "20261113_101010", "kind": "speak", "legacy": false, "name": "20261113_101010.wav", "created": 1_794_564_610.0,
          "path": "/data/outputs/20261113_101010.wav", "path_play": "/data/outputs/20261113_101010.wav", "video_path": null,
          "duration_s": 3.8, "elapsed_s": 2.6, "format": "wav", "voice_id": "me", "voice_name": "My voice", "language": "uk",
          "text": "Привіт! Це перевірка мого голосу." },
        { "id": "20261112_193613", "kind": "speak", "legacy": true, "name": "20261112_193613.mp3", "created": 1_794_512_173.0,
          "path": "/data/outputs/20261112_193613.mp3", "path_play": null, "video_path": null, "duration_s": 81.37, "elapsed_s": null, "format": "mp3" },
        { "id": "20261112_182807", "kind": "speak", "legacy": true, "name": "20261112_182807.mp3", "created": 1_794_508_087.0,
          "path": "/data/outputs/20261112_182807.mp3", "path_play": null, "video_path": null, "duration_s": 81.41, "elapsed_s": null, "format": "mp3" }
    ]});
    let page: protocol::OutputsPage = serde_json::from_value(page).expect("scene page");
    super::history::scene_page(s, trash::Kind::Speak, page.results, page.more);
}

pub fn scene_accent_native(s: &mut AppState) {
    demo_voice_uk(s, true);
    demo_takes(s);
}

pub fn scene_accent_own(s: &mut AppState) {
    demo_voice_uk(s, true);
    s.speak.native_accent = false;
}

pub fn scene_accent_untrained(s: &mut AppState) {
    demo_voice_uk(s, false);
}

pub fn scene_accent_zero_shot(s: &mut AppState) {
    demo_voice_uk(s, false);
    s.shell.zero_shot_vc = true;
    demo_takes(s);
}

pub fn scene_accent_foreign_ref(s: &mut AppState) {
    demo_voice(s, false);
    s.shell.voices[0].reference_language = Some("uk".into());
    s.shell.voices[0].references = vec!["uk".into()];
    s.speak.text = TextEdit::new(SAMPLE);
}

pub fn scene_accent_foreign_ref_zero_shot(s: &mut AppState) {
    scene_accent_foreign_ref(s);
    s.shell.zero_shot_vc = true;
}

pub fn scene_accent_foreign_ref_trained(s: &mut AppState) {
    scene_accent_foreign_ref(s);
    s.shell.voices[0].trained = true;
    s.shell.voices[0].trained_epochs = 300;
}

pub fn scene_language_picker(s: &mut AppState) {
    scene_language_uk(s);
    s.langpick.open = Some((lang::Target::Speak, "speak-lang-chip".into()));
}

pub fn scene_generating(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE);
    demo_takes(s);
    s.speak.takes.truncate(2);
    let mut a = Active::new(1, -6.6, SAMPLE.into(), "My voice".into());
    a.job = Some("job1".into());
    (a.chunks, a.total, a.exact, a.audio_s) = (1, 3, true, 9.0);
    a.seg_chars = vec![80, 70, 60];
    let loaded = generated(&a);
    s.speak.gen_ = Gen::Active(a);
    super::playbar::scene_live(s, &one_line(SAMPLE), 3.4, 9.0, loaded);
}

pub(super) fn demo_part(s: &mut AppState, item: u64, k: usize, total: usize) {
    let mut a = Active::new(1, -96.0, SAMPLE.into(), "Sage".into());
    a.job = Some("job1".into());
    (a.item, a.chunks, a.total, a.exact) = (item, k - 1, total, true);
    a.parts = vec!["/tmp/c0.wav".into(); k - 1];
    s.speak.gen_ = Gen::Active(a);
}

pub fn scene_generating_silent(s: &mut AppState) {
    scene_buffering(s);
    s.settings.autoplay = false;
}

pub fn scene_buffering(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE);
    demo_takes(s);
    s.speak.takes.truncate(2);
    let mut a = Active::new(1, -4.2, SAMPLE.into(), "My voice".into());
    a.job = Some("job1".into());
    (a.chunks, a.total, a.exact, a.audio_s, a.rtf) = (1, 4, true, 8.0, 1.2);
    a.seg_chars = vec![90, 80, 85, 70];
    a.parts = vec!["/tmp/c0.wav".into()];
    s.speak.gen_ = Gen::Active(a);
}

pub fn scene_preparing(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE);
    s.shell.preparing = Some("me".into());
}

pub fn scene_preparing_volume(s: &mut AppState) {
    scene_preparing(s);
    s.speak.gen_ = Gen::Active(Active::new(1, -1.0, SAMPLE.into(), "My voice".into()));
}

pub fn scene_done(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new(SAMPLE);
    demo_takes(s);
}

pub fn scene_trash_confirm(s: &mut AppState) {
    scene_done(s);
    trash::scene_confirm(s, trash::Kind::Speak, 2);
    let take = &s.speak.takes[0];
    let (path, title) = (take.play.to_string_lossy().into_owned(), one_line(&take.text));
    playbar::scene_now(
        s,
        &path,
        title,
        Said::key("speak.playbar_result"),
        playbar::Source::Speak,
        playbar::Status::Playing,
        4.0,
        14.2,
    );
}

pub fn scene_toast_long(s: &mut AppState) {
    scene_done(s);
    shell::toast(
        s,
        Tone::Warning,
        "The reference clip is Ukrainian speech, so the English carries that accent. Add an English clip under Other languages in Voices, or choose Native (American) in Accent.",
    );
}

pub fn scene_export_menu(s: &mut AppState) {
    demo_voice(s, true);
    s.formats.scene_ready();
    s.speak.text = TextEdit::new(SAMPLE);
    demo_takes(s);
    s.formats.menu = Some(super::formats::Menu {
        anchor: "export-take3".into(),
        src: "/tmp/out3.wav".into(),
        audio: "/tmp/out3.wav".into(),
        duration_s: 14.2,
        ..Default::default()
    });
    s.formats.format = "opus".into();
}

pub fn scene_export_video(s: &mut AppState) {
    scene_export_menu(s);
    super::formats::scene_video(s);
}

pub fn scene_output_menu(s: &mut AppState) {
    demo_voice(s, true);
    s.formats.scene_ready();
    s.speak.text = TextEdit::new(SAMPLE);
    demo_takes(s);
    s.formats.output = "mp3".into();
    s.formats.output_menu = Some("speak-outfmt".into());
}

pub fn scene_no_voice(s: &mut AppState) {
    s.screen = Screen::Speak;
    s.shell.set_engine(EngineStatus::Ready { device: None, tts: Some("ready".into()), rvc: Some("ready".into()) });
}

pub fn scene_engine_starting(s: &mut AppState) {
    s.screen = Screen::Speak;
    s.speak.text = TextEdit::new("Hello there.");
    s.shell.set_engine(EngineStatus::Starting { since: 0.0 });
}

pub fn scene_engine_stopped(s: &mut AppState) {
    s.screen = Screen::Speak;
    s.speak.text = TextEdit::new("Hello there.");
    s.shell.set_engine(EngineStatus::Stopped { code: Some(1), detail: Said::default() });
}

pub fn scene_error(s: &mut AppState) {
    scene_typed(s);
    let e =
        EngineError::new("bad_request", "No installed voice model speaks Polish. Install one in Settings > Modules.")
            .with_detail("no voice model speaks 'pl' (available: en, uk)");
    let text = friendly_error(&e);
    shell::toast(s, Tone::Danger, text);
}

pub fn models_missing() -> EngineStatus {
    EngineStatus::Ready {
        device: Some("NVIDIA GeForce RTX 4070".into()),
        tts: Some("missing".into()),
        rvc: Some("ready".into()),
    }
}

pub fn scene_engine_models_missing(s: &mut AppState) {
    demo_voice(s, true);
    s.speak.text = TextEdit::new("Hello there.");
    s.shell.set_engine(models_missing());
}

pub fn scene_engine_model_failed(s: &mut AppState) {
    scene_engine_models_missing(s);
    s.shell.components = Some(["omnivoice", "training"].map(str::to_owned).to_vec());
}

#[cfg(test)]
pub(super) const ASKED: &[shell::Asked] = &[
    shell::Asked {
        what: "speech",
        ask: |s| s.speak.gen_ = Gen::Active(Active::new(7, 0.0, "Hello.".into(), "a".into())),
        asks: |s| s.speak.is_generating(),
        waits: Some("modules.busy_speech"),
    },
    shell::Asked {
        what: "the language of the text",
        ask: |s| s.speak.lang_req = Some(7),
        asks: |s| s.speak.lang_req.is_some(),
        waits: None,
    },
];

#[cfg(test)]
mod autoplay_tests {
    use super::*;
    use crate::ui::settings;

    pub(super) fn chunk(name: &str) -> TtsChunk {
        TtsChunk { index: 0, path: name.into(), duration_s: 2.0, segments: 1, ready_s: 1.0, rtf: 0.5 }
    }

    /// A queue whose one item is being made in `segments` parts.
    pub(super) fn one_item(segments: usize) -> (AppState, Active) {
        let mut s = AppState::default();
        s.playbar.opened = Some(Vec::new());
        let id = s.queue.add(
            queue::New {
                text: "Hello.".into(),
                voice_id: String::new(),
                voice: String::new(),
                lang: String::new(),
                preset: String::new(),
                params: json!({}),
                accent: None,
            },
            0.0,
        );
        s.queue.started(id);
        let mut a = Active::new(1, 0.0, "Hello.".into(), "a".into());
        (a.item, a.job, a.total, a.exact) = (id, Some("job1".into()), segments, true);
        (s, a)
    }

    pub(super) fn active(s: &AppState) -> Active {
        let Gen::Active(a) = &s.speak.gen_ else { panic!() };
        a.clone()
    }

    #[test]
    fn autoplay_off_keeps_the_chunks_and_opens_no_player() {
        let (mut s, a) = one_item(1);
        s.settings.autoplay = false;
        on_chunk(&mut s, a, chunk("c0.wav"));
        assert_eq!(active(&s).parts.len(), 1);
        assert!(s.playbar.now.is_none() && s.shell.toasts.is_empty());
    }

    #[test]
    fn autoplay_on_plays_the_chunks() {
        let (mut s, a) = one_item(1);
        on_chunk(&mut s, a, chunk("c0.wav"));
        assert_eq!(playbar::live_item(&s), Some(active(&s).item));
    }

    #[test]
    fn a_player_that_cannot_play_is_said_once() {
        let (mut s, a) = one_item(2);
        s.playbar.opened = None;
        on_chunk(&mut s, a, TtsChunk { segments: 2, ..chunk("c0.wav") });
        let a = active(&s);
        on_chunk(&mut s, a, TtsChunk { index: 1, segments: 2, ..chunk("c1.wav") });
        assert_eq!((s.shell.toasts.len(), s.playbar.now.is_none()), (1, true));
    }

    #[test]
    fn a_job_that_ends_with_autoplay_off_adds_the_take_and_opens_no_player() {
        let (mut s, mut a) = one_item(1);
        s.settings.autoplay = false;
        a.parts = vec!["c0.wav".into()];
        s.speak.gen_ = Gen::Active(a);
        let data = json!({ "path": "done.wav", "duration_s": 2.0, "elapsed_s": 1.0 });
        let done = protocol::Event { event: "tts.done".into(), job: Some("job1".into()), data };
        on_engine(&mut s, &EngineMsg::Event(done));
        assert!(matches!(s.speak.gen_, Gen::Idle));
        assert_eq!(s.speak.takes.len(), 1);
        assert_eq!(s.speak.takes[0].path, PathBuf::from("done.wav"));
        assert!(s.playbar.now.is_none() && s.shell.toasts.is_empty());
    }

    #[test]
    fn autoplay_switched_on_mid_job_plays_all_that_is_made() {
        let (mut s, a) = one_item(3);
        s.settings.autoplay = false;
        let slow = |name: &str| TtsChunk { segments: 3, rtf: 9.0, ..chunk(name) };
        on_chunk(&mut s, a, slow("c0.wav"));
        settings::set_autoplay(&mut s, true);
        assert!(s.playbar.now.is_none(), "not enough is buffered");
        for name in ["c1.wav", "c2.wav"] {
            let a = active(&s);
            on_chunk(&mut s, a, slow(name));
        }
        assert_eq!(s.playbar.opened.as_ref().unwrap(), &active(&s).parts);
        assert_eq!(active(&s).parts.len(), 3);
    }

    #[test]
    fn autoplay_off_leaves_other_audio_alone_and_switched_on_mid_job_the_speech_follows_it() {
        let start = |autoplay: bool| {
            let mut s = AppState::default();
            scene_typed(&mut s);
            s.shell.asked = Some(Vec::new());
            s.playbar.opened = Some(Vec::new());
            let (source, status) = (playbar::Source::Speak, playbar::Status::Playing);
            playbar::scene_now(&mut s, "/o/sample.wav", "a", "a", source, status, 1.0, 9.0);
            s.settings.autoplay = autoplay;
            generate(&mut s);
            assert!(queue::pump(&mut s));
            s
        };
        assert!(start(true).playbar.now.is_none());

        let mut s = start(false);
        let next = |s: &mut AppState, index: usize| {
            let a = active(s);
            on_chunk(s, a, TtsChunk { segments: 4, ..chunk(&format!("c{index}.wav")) });
            assert!(playbar::playing(s, Path::new("/o/sample.wav")) && s.playbar.opened == Some(Vec::new()));
        };
        next(&mut s, 0);
        next(&mut s, 1);
        settings::set_autoplay(&mut s, true);
        next(&mut s, 2);
        s.playbar.now.as_mut().unwrap().status = playbar::Status::Ended;
        listen::advance(&mut s);
        assert_eq!(s.playbar.opened, Some(["c0.wav", "c1.wav", "c2.wav"].map(PathBuf::from).to_vec()));
    }

    #[test]
    fn autoplay_switched_off_after_the_sound_started_still_plays_the_next_chunk() {
        let (mut s, a) = one_item(2);
        on_chunk(&mut s, a, TtsChunk { segments: 2, ..chunk("c0.wav") });
        settings::set_autoplay(&mut s, false);
        let a = active(&s);
        on_chunk(&mut s, a, TtsChunk { index: 1, segments: 2, ..chunk("c1.wav") });
        assert_eq!(s.playbar.opened, Some(vec!["c0.wav".into(), "c1.wav".into()]));
    }

    #[test]
    fn autoplay_switched_on_after_the_last_chunk_plays_it_once() {
        let (mut s, a) = one_item(1);
        settings::set_autoplay(&mut s, false);
        on_chunk(&mut s, a, chunk("c0.wav"));
        assert_eq!(s.playbar.opened, Some(Vec::new()));
        settings::set_autoplay(&mut s, true);
        let data = json!({ "path": "done.wav", "duration_s": 2.0, "elapsed_s": 1.0 });
        let done = protocol::Event { event: "tts.done".into(), job: Some("job1".into()), data };
        on_engine(&mut s, &EngineMsg::Event(done));
        assert!(matches!(s.speak.gen_, Gen::Idle));
        assert_eq!(s.playbar.opened, Some(vec!["c0.wav".into()]));
    }

    #[test]
    fn the_silent_line_shows_only_while_nothing_plays() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let shown = |scene: fn(&mut AppState)| {
            let mut s = AppState::default();
            scene(&mut s);
            s.settings.autoplay = false;
            let texts = crate::ui::language_tests::texts(s);
            ["speak.made_silently", "speak.playing_as_arrives", "speak.getting_ahead_sub"]
                .map(|k| texts.contains(&t(k)))
        };
        assert_eq!(shown(scene_generating_silent), [true, false, false]);
        assert_eq!(shown(scene_generating), [false, true, false]);
    }

    #[test]
    fn the_volume_shows_before_the_first_words_and_not_after_the_player_was_closed() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let shown = |s: AppState| {
            let text =
                rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
            let env = rune::runtime::Env::new(true, 1.0);
            let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, (1320.0, 820.0), env, text);
            rt.frame(0.0);
            rt.elements().iter().any(|e| e.key.as_deref() == Some("pb-mute"))
        };
        let mut s = AppState::default();
        scene_preparing_volume(&mut s);
        assert!(shown(s));
        let mut s = AppState::default();
        scene_preparing_volume(&mut s);
        playbar::close(&mut s);
        assert!(!shown(s));
        let mut s = AppState::default();
        scene_generating(&mut s);
        s.queue.cursor = playbar::live_item(&s);
        playbar::close(&mut s);
        s.playbar.listening = true;
        assert!(!shown(s));
        let mut s = AppState::default();
        scene_typed(&mut s);
        s.shell.asked = Some(Vec::new());
        playbar::close(&mut s);
        generate(&mut s);
        queue::pump(&mut s);
        assert!(shown(s), "a new text after the player was closed plays by itself");
    }

    #[test]
    fn the_switch_turns_autoplay_off_and_on() {
        let mut s = AppState::default();
        assert!(s.settings.autoplay);
        settings::set_autoplay(&mut s, false);
        assert!(!s.settings.autoplay);
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;
    use crate::ui::formats;

    /// Speak as `set` leaves it, and the item its Generate adds; then Speak with other choices.
    fn item_of(set: impl Fn(&mut AppState)) -> (AppState, queue::Item) {
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let fresh = || {
            let mut s = AppState::default();
            scene_models(&mut s);
            s.speak.model = "auto".into();
            s
        };
        let mut before = fresh();
        set(&mut before);
        generate(&mut before);
        let item = before.queue.items.pop().unwrap();
        let mut s = fresh();
        s.speak.text = TextEdit::new("What was typed.");
        s.shell.active_voice = Some("pro".into());
        s.screen = Screen::Queue;
        s.book.shown = true;
        s.shell.asked = Some(Vec::new());
        (s, item)
    }

    fn again(s: &mut AppState) -> Value {
        generate(s);
        s.queue.items.last().unwrap().params.clone()
    }

    #[test]
    fn an_opened_item_brings_its_text_and_every_setting() {
        let (mut s, item) = item_of(|s| {
            set_language(s, "de");
            s.speak.model = "voxcpm".into();
            (s.speak.speed, s.speak.expressiveness, s.speak.voice_match) = (1.1, 0.55, 0.45);
            s.speak.quality = Quality::Fast;
            formats::pick_output(s, "flac");
        });
        load_item(&mut s, &item);
        assert_eq!((s.screen, s.book.shown), (Screen::Speak, false));
        assert_eq!(s.speak.text.text, SAMPLE.trim());
        assert_eq!((shell::active_voice(&s).unwrap().id.as_str(), language(&s).as_str()), ("me", "de"));
        assert_eq!((s.speak.model.as_str(), s.speak.quality), ("voxcpm", Quality::Fast));
        assert_eq!((s.speak.speed, s.speak.expressiveness, s.speak.voice_match), (1.1, 0.55, 0.45));
        assert_eq!(formats::output_format(&s), "flac");
        assert!(s.speak.speed_dirty && s.speak.model_dirty && s.speak.languages_dirty, "saved as a choice is");
        assert!(s.queue.items.is_empty() && s.shell.toasts.is_empty() && s.shell.asked == Some(Vec::new()));
        assert_eq!(again(&mut s), item.params);
    }

    #[test]
    fn undo_brings_the_text_back_in_one_step() {
        let (mut s, item) = item_of(|_| {});
        load_item(&mut s, &item);
        assert!(s.speak.text.focused);
        s.speak.text.undo();
        assert_eq!(s.speak.text.text, "What was typed.");
    }

    #[test]
    fn the_accent_and_its_speaker_come_back() {
        for (native, speaker) in [(true, NativeVoice::Female), (false, NativeVoice::Auto)] {
            let foreign = |s: &mut AppState| {
                scene_accent_native(s);
                s.shell.voices.truncate(1);
            };
            let mut before = AppState::default();
            foreign(&mut before);
            (before.speak.native_accent, before.speak.native_voice) = (native, speaker);
            before.speak.text = TextEdit::new("Hello.");
            generate(&mut before);
            let item = before.queue.items.pop().unwrap();
            assert_eq!(item.params["accent"] == "native-us", native);

            let mut s = AppState::default();
            foreign(&mut s);
            (s.speak.native_accent, s.speak.native_voice) = (!native, NativeVoice::Auto);
            load_item(&mut s, &item);
            assert_eq!((s.speak.native_accent, s.speak.native_voice), (native, speaker));
            assert!(s.speak.accent_dirty);
            assert_eq!(again(&mut s), item.params);
        }
    }

    #[test]
    fn the_accent_chosen_beside_a_model_without_one_comes_back_too() {
        let setup = |native, speaker| {
            let mut s = AppState::default();
            scene_accent_native(&mut s);
            demo_models(&mut s);
            s.speak.text = TextEdit::new("Hello.");
            (s.speak.native_accent, s.speak.native_voice) = (native, speaker);
            s
        };
        for (native, sent) in [(true, json!("native-us")), (false, Value::Null)] {
            for listed in [true, false] {
                let mut before = setup(native, NativeVoice::Female);
                before.speak.model = "zonos".into();
                generate(&mut before);
                let item = before.queue.items.pop().unwrap();
                assert_eq!(item.params["accent"], Value::Null, "ZONOS3-Mini has no accent to choose");

                let mut s = setup(!native, NativeVoice::Male);
                let voices = s.shell.voices.clone();
                if !listed {
                    s.shell.voices.clear();
                }
                load_item(&mut s, &item);
                s.shell.voices = voices;
                super::super::voices::settle(&mut s);
                assert_eq!((s.speak.native_accent, s.speak.native_voice), (native, NativeVoice::Female), "{listed}");
                assert!(s.speak.accent_dirty);
                pick_model(&mut s, "dots");
                let params = again(&mut s);
                assert_eq!((&params["model"], &params["accent"]), (&json!("dots"), &sent), "{listed}");
                assert_eq!(params["native_voice"] == "female", native);
            }
        }
    }

    #[test]
    fn exact_stress_comes_back_with_the_ukrainian_item_it_was_chosen_for() {
        for (exact, model) in [(true, "auto"), (true, "omnivoice"), (false, "omnivoice"), (false, "auto")] {
            let (mut s, item) = item_of(|s| {
                set_language(s, "uk");
                (s.speak.exact_stress, s.speak.model) = (exact, model.into());
            });
            s.speak.exact_stress = !exact;
            load_item(&mut s, &item);
            assert_eq!((s.speak.exact_stress, s.speak.model.as_str()), (exact, model));
            assert_eq!(again(&mut s), item.params, "{exact} {model}");
        }
    }

    #[test]
    fn a_missing_voice_leaves_the_chosen_one_and_says_so() {
        let (mut s, item) = item_of(|s| s.speak.speed = 1.2);
        s.shell.voices.retain(|v| v.id != "me");
        load_item(&mut s, &item);
        assert_eq!((shell::active_voice(&s).unwrap().id.as_str(), s.speak.speed), ("pro", 1.2));
        assert_eq!(s.speak.text.text, SAMPLE.trim());
        let said: Vec<_> = s.shell.toasts.iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, [tf("queue.speak_keeps_voice", &[("voice", &"My voice")])]);
    }

    #[test]
    fn a_voice_the_mode_does_not_allow_is_not_chosen_and_the_reason_is_said() {
        let (mut s, item) = item_of(|_| {});
        licence::demo(&mut s, true, true);
        s.shell.voices[0].not_commercial = true;
        load_item(&mut s, &item);
        assert_eq!(s.shell.active_voice.as_deref(), Some("pro"));
        assert_eq!(s.shell.toasts.last().unwrap().text, t("licence.why_voice"));
    }

    fn window(s: AppState) -> rune::runtime::Runtime<AppState> {
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let env = rune::runtime::Env::new(true, 1.0);
        let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, (1320.0, 820.0), env, text);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn while_the_origin_question_is_open_each_voice_keeps_its_own_language() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for (answer, chosen) in [("origin-no", true), ("origin-yes", false), ("origin-cancel", false)] {
            for (lang, stored) in [("de", Some("de")), ("en", None)] {
                let (mut s, item) = item_of(|s| {
                    set_language(s, lang);
                    s.speak.model = "chatterbox".into();
                });
                licence::demo(&mut s, true, true);
                s.shell.voices[0].origin_unknown = true;
                s.speak.languages = [("pro", "uk"), ("me", "pl")].map(|(v, l)| (v.to_owned(), l.to_owned())).into();
                s.speak.exact_stress = true;
                load_item(&mut s, &item);
                assert_eq!(s.shell.active_voice.as_deref(), Some("pro"), "nothing is chosen before the answer");
                let mut rt = window(s);
                rt.click(&format!("licence-{answer}"));
                let mut s = rt.state;
                let of = |s: &AppState, id: &str| s.speak.languages.get(id).cloned();
                assert_eq!(
                    (of(&s, "pro").as_deref(), of(&s, "me").as_deref()),
                    (Some("uk"), stored),
                    "{answer} {lang}"
                );
                assert_eq!(s.shell.active_voice.as_deref() == Some("me"), chosen, "{answer}");
                assert!(s.speak.exact_stress, "{answer}: the other voice's Ukrainian keeps its stress");
                assert_eq!(s.speak.model, "chatterbox");
                if chosen {
                    let params = again(&mut s);
                    assert_eq!((&params["voice_id"], &params["language"]), (&json!("me"), &json!(lang)));
                    assert_eq!(params["model"], item.params["model"]);
                }
            }
        }
    }

    #[test]
    fn the_accent_is_that_of_the_voice_the_origin_question_is_about() {
        let foreign = |s: &mut AppState| {
            scene_accent_native(s);
            s.speak.text = TextEdit::new("Hello.");
        };
        let mut before = AppState::default();
        foreign(&mut before);
        before.speak.native_accent = false;
        generate(&mut before);
        let item = before.queue.items.pop().unwrap();
        let mut s = AppState::default();
        foreign(&mut s);
        assert!(s.speak.native_accent && accent_applies(&s, "en"));
        licence::demo(&mut s, true, true);
        s.shell.speech_models.clear();
        s.shell.voices[0].origin_unknown = true;
        s.shell.voices.push(VoiceInfo { id: "english".into(), references: vec!["en".into()], ..Default::default() });
        s.shell.active_voice = Some("english".into());
        assert!(!accent_applies(&s, "en"));
        load_item(&mut s, &item);
        assert!(!s.speak.native_accent);
    }

    /// Speak before the engine has listed the voices, with "pro" the voice saved in settings.
    fn before_the_list(engine: EngineStatus, set: impl Fn(&mut AppState)) -> (AppState, queue::Item) {
        let (mut s, item) = item_of(set);
        (s.shell.voices, s.shell.active_voice) = (Vec::new(), None);
        s.shell.set_engine(engine);
        load_item(&mut s, &item);
        assert!(s.shell.toasts.is_empty(), "nothing is known of the voice yet");
        (s, item)
    }

    fn lists(s: &mut AppState, ids: &[&str]) {
        shell::refresh_voices(s);
        let id = s.shell.asked.as_ref().unwrap().len() as u64;
        let voices: Vec<Value> = ids.iter().map(|id| json!({ "id": id, "name": id, "language": "en" })).collect();
        shell::engine_says(s, &EngineMsg::Response { id, result: Ok(json!({ "voices": voices })) });
        super::super::voices::settle(s);
    }

    fn engines() -> [EngineStatus; 4] {
        [
            EngineStatus::Idle,
            EngineStatus::Starting { since: 0.0 },
            EngineStatus::Stopped { code: Some(1), detail: Said::default() },
            EngineStatus::Unavailable { reason: String::new() },
        ]
    }

    #[test]
    fn a_voice_not_listed_yet_is_chosen_when_the_engine_lists_it() {
        for engine in engines() {
            let (mut s, item) = before_the_list(engine, |s| {
                set_language(s, "uk");
                s.speak.exact_stress = true;
            });
            s.speak.exact_stress = false;
            shell::set_screen(&mut s, Screen::Voices);
            s.book.shown = true;
            lists(&mut s, &["pro", "me"]);
            assert_eq!((s.screen, s.book.shown), (Screen::Voices, true));
            s.book.shown = false;
            assert_eq!((s.shell.active_voice.as_deref(), language(&s).as_str()), (Some("me"), "uk"));
            assert!(s.shell.toasts.is_empty() && s.speak.exact_stress);
            assert_eq!(item.voice_id, "me");
        }
    }

    #[test]
    fn a_voice_that_the_list_does_not_have_is_said_to_be_gone_then() {
        for engine in engines() {
            for (ids, active) in [(&["pro"][..], Some("pro")), (&[], None)] {
                let (mut s, _) = before_the_list(engine.clone(), |s| set_language(s, "de"));
                lists(&mut s, ids);
                assert_eq!(s.shell.active_voice.as_deref(), active);
                assert_eq!(s.shell.toasts.len(), 1);
                assert_eq!(s.shell.toasts[0].text, tf("queue.speak_keeps_voice", &[("voice", &"My voice")]));
                assert!(!s.speak.languages.contains_key("me"));
                lists(&mut s, ids);
                assert_eq!(s.shell.toasts.len(), 1, "once");
            }
        }
    }

    fn german(s: &mut AppState) {
        set_language(s, "de");
        s.speak.model = "voxcpm".into();
        s.speak.speed = 1.2;
    }

    #[test]
    fn a_text_edited_before_the_list_still_gets_its_voice_and_language() {
        for engine in engines() {
            let (mut s, item) = before_the_list(engine, german);
            assert_eq!((s.speak.speed, s.speak.model.as_str()), (1.2, "voxcpm"), "these need no voice");
            replace_text(&mut s.speak.text, "The text without its typo.");
            lists(&mut s, &["pro", "me"]);
            assert_eq!(s.speak.text.text, "The text without its typo.");
            assert_eq!((s.shell.active_voice.as_deref(), language(&s).as_str()), (Some("me"), "de"));
            s.shell.set_engine(EngineStatus::Ready { device: None, tts: None, rvc: None });
            let mut params = again(&mut s);
            params["text"] = item.params["text"].clone();
            assert_eq!(params, item.params);
        }
    }

    #[test]
    fn a_missing_voice_is_said_after_the_text_was_edited_too() {
        let (mut s, _) = before_the_list(EngineStatus::Idle, german);
        replace_text(&mut s.speak.text, "The text without its typo.");
        lists(&mut s, &["pro"]);
        assert_eq!((s.shell.active_voice.as_deref(), s.shell.toasts.len()), (Some("pro"), 1));
        assert_eq!((language(&s).as_str(), s.speak.languages.get("pro").map(String::as_str)), ("de", Some("de")));
        assert_eq!(s.shell.toasts[0].text, tf("queue.speak_keeps_voice", &[("voice", &"My voice")]));
    }

    #[test]
    fn what_the_user_changed_before_the_list_stays() {
        let (mut s, _) = before_the_list(EngineStatus::Idle, german);
        (s.speak.speed, s.speak.expressiveness, s.speak.voice_match) = (0.9, 0.5, 0.35);
        s.speak.quality = Quality::Fast;
        formats::pick_output(&mut s, "flac");
        pick_model(&mut s, "zonos");
        (s.speak.speed_dirty, s.speak.model_dirty) = (false, false);
        lists(&mut s, &["pro", "me"]);
        assert_eq!((s.speak.speed, s.speak.expressiveness, s.speak.voice_match), (0.9, 0.5, 0.35));
        assert_eq!((s.speak.quality, formats::output_format(&s).as_str()), (Quality::Fast, "flac"));
        assert_eq!((s.speak.model.as_str(), language(&s).as_str()), ("zonos", "de"));
        assert!(!s.speak.speed_dirty && !s.speak.model_dirty, "not saved again");
    }

    #[test]
    fn the_accent_waits_for_the_voice() {
        let foreign = |s: &mut AppState| {
            scene_accent_native(s);
            s.speak.text = TextEdit::new("Hello.");
        };
        let mut before = AppState::default();
        foreign(&mut before);
        before.speak.native_accent = false;
        generate(&mut before);
        let item = before.queue.items.pop().unwrap();
        let mut s = AppState::default();
        foreign(&mut s);
        let voices = std::mem::take(&mut s.shell.voices);
        load_item(&mut s, &item);
        s.shell.voices = voices;
        super::super::voices::settle(&mut s);
        assert!(!s.speak.native_accent);
    }

    #[test]
    fn another_item_or_a_voice_the_user_picks_takes_the_place_of_the_one_that_waits() {
        let (mut s, item) = before_the_list(EngineStatus::Idle, german);
        let other = queue::Item { voice_id: "pro".into(), lang: "pl".into(), ..item };
        load_item(&mut s, &other);
        lists(&mut s, &["pro", "me"]);
        assert_eq!((s.shell.active_voice.as_deref(), language(&s).as_str()), (Some("pro"), "pl"));

        let (mut s, _) = before_the_list(EngineStatus::Idle, german);
        s.shell.voices.push(VoiceInfo { id: "new".into(), ..Default::default() });
        super::super::voices::select(&mut s, "new");
        super::super::voices::settle(&mut s);
        lists(&mut s, &["pro", "me", "new"]);
        assert_eq!((s.shell.active_voice.as_deref(), s.shell.toasts.len()), (Some("new"), 0));
    }

    #[test]
    fn a_holostts_item_opened_in_commercial_mode_asks_for_auto_without_exact_stress() {
        for model in ["auto", "omnivoice"] {
            let (mut s, item) = item_of(|s| {
                set_language(s, "uk");
                (s.speak.exact_stress, s.speak.model) = (true, model.into());
            });
            assert_eq!(item.params["exact_stress"], true);
            licence::demo(&mut s, true, true);
            load_item(&mut s, &item);
            let params = again(&mut s);
            assert_eq!((&params["model"], &params["exact_stress"]), (&json!("auto"), &json!(false)), "{model}");
            assert_eq!((&params["voice_id"], &params["language"]), (&json!("me"), &json!("uk")));
        }
    }

    #[test]
    fn a_model_that_cannot_be_used_reads_as_auto_and_the_language_stays() {
        let gone: fn(&mut AppState) = |s| s.shell.speech_models.retain(|m| m.id != "voxcpm");
        let silent: fn(&mut AppState) = |s| {
            let model = s.shell.speech_models.iter_mut().find(|m| m.id == "voxcpm").unwrap();
            model.languages.retain(|l| l != "de");
        };
        let forbidden: fn(&mut AppState) = |s| {
            licence::demo(s, true, true);
            s.shell.blocked = vec!["voxcpm".into()];
        };
        for (n, change) in [gone, silent, forbidden].into_iter().enumerate() {
            let (mut s, item) = item_of(|s| {
                set_language(s, "de");
                s.speak.model = "voxcpm".into();
            });
            change(&mut s);
            load_item(&mut s, &item);
            assert_eq!((model(&s).as_str(), language(&s).as_str()), ("auto", "de"), "{n}");
        }
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn typed() -> AppState {
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let mut s = AppState::default();
        scene_typed(&mut s);
        s.shell.asked = Some(Vec::new());
        s
    }

    #[test]
    fn generate_adds_what_the_engine_is_then_asked() {
        let mut s = typed();
        s.speak.speed = 1.25;
        let voice = shell::active_voice(&s).unwrap().clone();
        let lang = language(&s);
        let (method, params) = protocol::tts_generate(
            &voice.id,
            s.speak.text.text.trim(),
            s.speak.expressiveness,
            s.speak.voice_match,
            s.speak.quality,
            1.25,
            &lang,
            &super::super::formats::output_format(&s),
            accent_param(&s, &lang),
            exact_stress(&s),
            &model(&s),
        );
        generate(&mut s);
        assert!(s.shell.asked.as_ref().unwrap().is_empty());
        s.speak.speed = 0.8;
        assert!(queue::pump(&mut s));
        assert_eq!(s.shell.asked.as_ref().unwrap(), &[(method.to_owned(), params)]);
        let Gen::Active(a) = &s.speak.gen_ else { panic!() };
        assert_eq!((&a.voice_id, &a.voice, &a.lang, a.item), (&voice.id, &voice.name, &lang, 1));
    }

    #[test]
    fn a_starting_engine_takes_items_but_a_stopped_one_does_not() {
        for (engine, items) in [
            (EngineStatus::Idle, 1),
            (EngineStatus::Starting { since: 0.0 }, 1),
            (EngineStatus::Stopped { code: Some(1), detail: Said::default() }, 0),
        ] {
            let mut s = typed();
            s.shell.set_engine(engine);
            generate(&mut s);
            assert_eq!((s.queue.open(), s.shell.toasts.len()), (items, 1 - items));
        }
    }

    #[test]
    fn another_text_is_added_while_one_is_made() {
        use rune::runtime::{Env, Runtime};
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut s = typed();
        generate(&mut s);
        queue::pump(&mut s);
        s.speak.text = TextEdit::new("Another text.");
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let mut rt = Runtime::with_text(s, crate::ui::view, (1040.0, 620.0), Env::new(true, 1.0), text);
        rt.frame(0.0);
        rt.click("add-to-queue");
        let texts: Vec<_> = rt.state.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect();
        assert_eq!(texts[1], ("Another text.", queue::Status::Waiting));
        assert_eq!(texts.len(), 2);
    }

    #[test]
    fn a_held_ctrl_enter_adds_the_text_once() {
        use rune::runtime::{Env, Runtime};
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for in_text in [true, false] {
            let mut s = typed();
            s.speak.text.focused = in_text;
            let was = s.speak.text.text.clone();
            let text =
                rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
            let mut rt = Runtime::with_text(s, crate::ui::view, (1040.0, 620.0), Env::new(true, 1.0), text);
            rt.on_key = Some(crate::ui::on_key);
            rt.frame(0.0);
            assert_eq!(rt.state.speak.text.focused, in_text);
            let enter = KeyEvent { key: Key::Enter, mods: rune::Mods { cmd: true, ..Default::default() } };
            rt.key(enter.clone());
            rt.frame(0.1);
            for _ in 0..5 {
                rt.repeat_key(enter.clone());
                rt.frame(0.1);
            }
            assert_eq!(rt.state.queue.items.len(), 1, "focus in the text: {in_text}");
            assert_eq!(rt.state.speak.text.text, was);
            rt.key(enter);
            rt.frame(0.1);
            assert_eq!(rt.state.queue.items.len(), 2, "a second press adds it again");
        }
    }

    #[test]
    fn the_idle_bar_offers_the_queue_while_items_wait() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let mut s = AppState::default();
        scene_idle_queue(&mut s);
        assert!(!s.speak.is_generating());
        let texts = crate::ui::language_tests::texts(s);
        assert!(texts.contains(&t("speak.add_to_queue")) && !texts.contains(&t("speak.generate")));
    }

    #[test]
    fn stop_leaves_other_sound_alone() {
        for (live, item, stops) in
            [(true, Some(1), true), (true, Some(2), false), (true, None, false), (false, Some(1), false)]
        {
            let mut s = typed();
            generate(&mut s);
            queue::pump(&mut s);
            playbar::scene_live(&mut s, "x", 1.0, 2.0, None);
            let n = s.playbar.now.as_mut().unwrap();
            (n.live, n.item) = (live, item);
            let Gen::Active(a) = &mut s.speak.gen_ else { panic!() };
            a.job = Some("job-1".into());
            cancel(&mut s);
            assert_eq!(s.playbar.now.is_none(), stops);
        }
    }
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn with_autoplay_off_the_chunks_never_reach_the_player() {
        for silent in [true, false] {
            let (mut s, a) = autoplay_tests::one_item(2);
            s.settings.autoplay = !silent;
            on_chunk(&mut s, a, TtsChunk { segments: 2, ..autoplay_tests::chunk("c0.wav") });
            let a = autoplay_tests::active(&s);
            on_chunk(&mut s, a, TtsChunk { index: 1, segments: 2, ..autoplay_tests::chunk("c1.wav") });
            let played: &[PathBuf] = if silent { &[] } else { &["c0.wav".into(), "c1.wav".into()] };
            assert_eq!(s.playbar.opened.as_deref(), Some(played), "silent: {silent}");
            assert!(s.playbar.now.is_none() == silent && s.shell.toasts.is_empty());
        }
    }

    #[test]
    fn a_code_without_its_own_text_shows_the_engine_message() {
        let msg = "OmniVoice cannot run now: there is not enough free RAM for it. Close other programs, or pick another model.";
        assert_eq!(friendly_error(&EngineError::new("no_memory", msg)), msg);
    }

    #[test]
    fn a_language_shows_the_clarity_of_the_model_that_reads_it() {
        let mut s = AppState::default();
        demo_models(&mut s);
        s.speak.model = "auto".into();
        assert_eq!(clarity(&s, "he"), Some("weak"));
        s.speak.model = "voxcpm".into();
        assert_eq!(clarity(&s, "he"), Some("fair"));
        assert_eq!(clarity(&s, "uk"), Some("good"));
        assert_eq!(clarity(&s, "eo"), None);
    }

    #[test]
    fn zonos_reads_english_without_the_accent_converter() {
        let mut s = AppState::default();
        scene_accent_native(&mut s);
        demo_models(&mut s);
        s.speak.model = "omnivoice".into();
        assert!(accent_param(&s, "en").is_some());
        s.speak.model = "zonos".into();
        assert!(accent_param(&s, "en").is_none() && !accent_applies(&s, "en"));
    }

    #[test]
    fn auto_stays_in_the_model_menu_beside_holos() {
        let mut s = AppState::default();
        scene_language_uk(&mut s);
        demo_models(&mut s);
        assert_eq!(
            model_ids(&s, "uk"),
            ["holos", "auto", "omnivoice", "voxcpm", "chatterbox", "zonos", "dots", "qwen"]
        );
        s.speak.exact_stress = true;
        let saved = super::super::onboarding::setting("exact_stress");
        pick_model(&mut s, "auto");
        assert!(!s.speak.exact_stress);
        assert_eq!(super::super::onboarding::setting("exact_stress"), saved);
        assert_eq!(s.speak.model, "auto");
        assert_eq!(model_ids(&s, "en")[0], "auto");
    }

    #[test]
    fn the_text_language_comes_from_its_own_answer() {
        let mut s = AppState::default();
        s.speak.lang_req = Some(7);
        on_engine(&mut s, &EngineMsg::Response { id: 8, result: Ok(json!({ "language": "de" })) });
        assert_eq!(s.speak.text_language, None);
        on_engine(&mut s, &EngineMsg::Response { id: 7, result: Ok(json!({ "language": "uk" })) });
        assert_eq!((s.speak.text_language.as_deref(), s.speak.lang_req), (Some("uk"), None));
    }

    #[test]
    fn text_comes_back_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("mimvox-speak-text-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: the only test in this binary that reads MIMVOX_DATA.
        unsafe { std::env::set_var("MIMVOX_DATA", &dir) };
        std::fs::write(dir.join("speak-text.txt"), "Доброго ранку!").unwrap();
        let mut s = AppState::default();
        assert!(keep_text(&mut s));
        assert_eq!(s.speak.text.text, "Доброго ранку!");
        s.speak.text = TextEdit::new("Нічого");
        assert!(!keep_text(&mut s));
        for _ in 0..50 {
            if std::fs::read_to_string(dir.join("speak-text.txt")).ok().as_deref() == Some("Нічого") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(dir.join("speak-text.txt")).unwrap(), "Нічого");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_stress_hint_follows_the_language_in_style() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let shown = |lang: &str, book: bool| {
            let mut s = AppState::default();
            if book {
                crate::ui::book::scene_imported(&mut s);
                s.book.draft.as_mut().unwrap().file.language = lang.into();
            } else {
                scene_language_uk(&mut s);
                let voice = shell::active_voice(&s).map(|v| v.id.clone()).unwrap();
                s.speak.languages.insert(voice, lang.into());
            }
            crate::ui::language_tests::texts(s)
        };
        let ru = tf("speak.stress_hint", &[("word", &"м+ука")]);
        let uk = [tf("speak.stress_hint", &[("word", &"співак+ом")]), t("speak.stress_exact")];
        for book in [false, true] {
            let texts = shown("ru", book);
            assert!(texts.contains(&ru) && !texts.iter().any(|x| uk.contains(x)), "book {book}: {texts:?}");
            assert!(!shown("en", book).contains(&ru), "book {book}");
            let texts = shown("uk", book);
            assert!(texts.iter().any(|x| uk.contains(x)) && !texts.contains(&ru), "book {book}: {texts:?}");
        }
    }

    #[test]
    fn a_designed_voice_is_offered_a_clip_instead_of_a_recording() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let shown = |scene: fn(&mut AppState)| {
            let mut s = AppState::default();
            scene(&mut s);
            crate::ui::language_tests::texts(s)
        };
        let (ru, en) = (lang::name("ru"), lang::name("en"));
        let make = tf("refclip.make", &[("lang", &ru)]);
        let record = tf("speak.record_reference", &[("lang", &ru)]);
        let texts = shown(scene_language_designed);
        assert!(texts.contains(&tf("speak.designed_no_ref", &[("recorded", &en), ("lang", &ru)])), "{texts:?}");
        assert!(texts.contains(&make) && !texts.contains(&record));
        let texts = shown(scene_language_designed_making);
        assert!(texts.contains(&tf("refclip.making", &[("lang", &ru)])) && !texts.contains(&make));
        let texts = shown(scene_language_designed_no_dots);
        let needs = tf("refclip.make_needs", &[("lang", &ru)]);
        assert!(texts.iter().any(|x| x.contains(&needs)) && !texts.contains(&make), "{texts:?}");
        let texts = shown(scene_language_designed_made);
        assert!(texts.contains(&tf("speak.designed_has_ref", &[("recorded", &en), ("lang", &ru)])), "{texts:?}");
        assert!(!texts.contains(&make));
        let texts = shown(|s| {
            scene_language_designed(s);
            s.shell.voices[0].designed = false;
        });
        assert!(texts.contains(&record) && !texts.contains(&make));
    }

    #[test]
    fn style_shows_only_what_the_model_that_reads_takes() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let shown = |model: &str| {
            let mut s = AppState::default();
            scene_models(&mut s);
            let voice = shell::active_voice(&s).map(|v| v.id.clone()).unwrap();
            s.speak.languages.insert(voice, "de".into());
            s.speak.model = model.into();
            assert_eq!(model_for(&s, "de"), model);
            let texts = crate::ui::language_tests::texts(s);
            ["speak.expressiveness", "speak.quality", "speak.quality_best_caption"].map(|k| texts.contains(&t(k)))
        };
        for (model, expected) in [
            ("auto", [true, true, true]),
            ("omnivoice", [true, true, true]),
            ("voxcpm", [false, true, false]),
            ("chatterbox", [true, false, false]),
            ("zonos", [true, false, false]),
            ("dots", [false, false, false]),
            ("qwen", [true, false, false]),
        ] {
            assert_eq!(shown(model), expected, "{model}");
        }
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use rune::Mods;

    fn press(t: &mut TextEdit, key: Key, mods: Mods) {
        t.key(&KeyEvent { key, mods }, None);
    }

    fn type_text(t: &mut TextEdit, s: &str) {
        for c in s.chars() {
            press(t, Key::Text(c.to_string()), Mods::default());
        }
    }

    fn primary(shift: bool) -> Mods {
        Mods { cmd: true, shift, ..Mods::default() }
    }

    #[test]
    fn a_typing_run_is_one_step_and_a_caret_move_starts_another() {
        let mut t = TextEdit::new("");
        assert!(!can_undo(&t) && !can_redo(&t));
        type_text(&mut t, "Hello there");
        press(&mut t, Key::Left, Mods::default());
        type_text(&mut t, "X");
        assert_eq!(t.text, "Hello therXe");
        t.undo();
        assert_eq!(t.text, "Hello there");
        t.undo();
        assert_eq!(t.text, "");
        assert!(!can_undo(&t) && can_redo(&t));
        t.redo();
        t.redo();
        assert_eq!(t.text, "Hello therXe");
    }

    #[test]
    fn the_history_is_capped() {
        let mut t = TextEdit::new("");
        for i in 0..300 {
            t.insert(&format!("w{i} "));
        }
        let mut steps = 0;
        while can_undo(&t) {
            t.undo();
            steps += 1;
        }
        assert!((100..300).contains(&steps), "{steps} steps kept");
        assert!(t.text.starts_with("w0 w1 "), "the oldest edits stay in the text");
    }

    #[test]
    fn a_clear_and_an_opened_file_can_be_undone() {
        let mut t = TextEdit::new("Hello there.");
        type_text(&mut t, " More");
        replace_text(&mut t, "");
        assert_eq!(t.text, "");
        assert!(t.focused);
        t.undo();
        assert_eq!(t.text, "Hello there. More");
        assert_eq!(t.range(), (17, 17), "the caret comes back where it was");
        replace_text(&mut t, "From a file.\n\nSecond paragraph.");
        t.undo();
        assert_eq!(t.text, "Hello there. More");
        t.redo();
        assert_eq!(t.text, "From a file.\n\nSecond paragraph.");
    }

    #[test]
    fn new_typing_drops_the_redo() {
        let mut t = TextEdit::new("");
        type_text(&mut t, "one");
        t.undo();
        assert!(can_redo(&t));
        type_text(&mut t, "two");
        assert!(!can_redo(&t));
        t.redo();
        assert_eq!(t.text, "two");
    }

    #[test]
    fn the_shortcuts_use_the_same_history() {
        let mut t = TextEdit::new("");
        type_text(&mut t, "abc");
        replace_text(&mut t, "");
        press(&mut t, Key::Command('z'), primary(false));
        assert_eq!(t.text, "abc");
        press(&mut t, Key::Command('z'), primary(true));
        assert_eq!(t.text, "");
        press(&mut t, Key::Command('z'), primary(false));
        if !cfg!(target_os = "macos") {
            press(&mut t, Key::Command('y'), primary(false));
            assert_eq!(t.text, "");
        }
    }
}
