use std::collections::HashMap;
use std::time::Instant;

use rune::{Cx, El, Tx, col, el, row, text};
use serde_json::{Value, json};

use crate::engine::EngineMsg;
use crate::engine::protocol::PausedTraining;
use crate::i18n::{Said, t, tf, tn};
use crate::state::{AppState, Screen};
use crate::ui::components::{Tone, icon_el, icons};
use crate::ui::theme::{self, Palette, radius, ty};
use crate::ui::voices::{
    self,
    kit::{self, BtnKind},
};
use crate::ui::{errors, shell};

pub(in crate::ui) mod turn;

const EPOCH_MIN: u32 = 25;
const EPOCH_MAX: u32 = 1000;
const EPOCH_STEP: u32 = 25;
/// Measured on an RTX 4070: 300 epochs on 6.4 minutes of audio took about 55 minutes.
const SECONDS_PER_EPOCH_CUDA: f32 = 11.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Preprocess,
    Extract,
    Train,
    Index,
}

impl Stage {
    const ALL: [Stage; 4] = [Stage::Preprocess, Stage::Extract, Stage::Train, Stage::Index];
    fn parse(s: &str) -> Option<Stage> {
        Some(match s {
            "preprocess" => Stage::Preprocess,
            "extract" => Stage::Extract,
            "train" => Stage::Train,
            "index" => Stage::Index,
            _ => return None,
        })
    }
    fn label(self) -> String {
        match self {
            Stage::Preprocess => t("train.stage_preprocess"),
            Stage::Extract => t("train.stage_extract"),
            Stage::Train => t("train.stage_train"),
            Stage::Index => t("train.stage_index"),
        }
    }
    fn title(self) -> String {
        match self {
            Stage::Preprocess => t("train.preprocess_title"),
            Stage::Extract => t("train.extract_title"),
            Stage::Train => t("train.train_title"),
            Stage::Index => t("train.index_title"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Idle,
    Starting,
    Running,
    Done {
        epochs: u32,
        elapsed_s: f32,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub total_minutes: f32,
    pub parts: u32,
    pub level: String,
    pub message: String,
    pub recommended_epochs: u32,
}

#[derive(Clone, Debug)]
enum Tag {
    Summary(String),
    /// Also of a paused one that goes on.
    Start,
    Pause,
    Discard(String),
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum CloseDialog {
    #[default]
    Hidden,
    Ask,
    /// Waiting for `train.paused`, then the app exits by itself.
    Pausing,
}

pub struct TrainState {
    /// (voice id it was fetched for, summary).
    pub summary: Option<(String, Summary)>,
    pub summary_error: Option<String>,
    pub manual: bool,
    pub epochs: u32,
    pub phase: Phase,
    pub voice_id: Option<String>,
    pub job: Option<String>,
    /// Its item of the queue.
    item: Option<u64>,
    /// Cancel was pressed; the engine has not answered yet.
    stopping: bool,
    pub stage: Stage,
    pub epoch: u32,
    pub total_epochs: u32,
    pub pct: f32,
    pub eta_s: Option<f32>,
    pub elapsed_s: f32,
    /// Seconds an epoch took in the last full training on this computer.
    epoch_s: Option<f32>,
    started: Option<Instant>,
    pub confirm_cancel: bool,
    pub pausing: bool,
    pub resuming: bool,
    pub confirm_discard: bool,
    pub close: CloseDialog,
    pub close_note: Option<Said>,
    /// Carried out when the event settles: the shell owns the `Tx` that can quit.
    pub(crate) quit_requested: bool,
    pub note: Option<Said>,
    pending: HashMap<u64, Tag>,
    /// How often the first list of voices was asked for since it failed.
    list_tries: u8,
    last_screen: Option<Screen>,
    last_voice: Option<String>,
}

impl Default for TrainState {
    fn default() -> Self {
        TrainState {
            summary: None,
            summary_error: None,
            manual: false,
            epochs: 300,
            phase: Phase::Idle,
            voice_id: None,
            job: None,
            item: None,
            stopping: false,
            stage: Stage::Preprocess,
            epoch: 0,
            total_epochs: 0,
            pct: 0.0,
            eta_s: None,
            elapsed_s: 0.0,
            epoch_s: super::onboarding::setting("train_epoch_s")
                .and_then(|v| v.as_f64())
                .map(|v| v as f32)
                .filter(|v| *v > 0.0),
            started: None,
            confirm_cancel: false,
            pausing: false,
            resuming: false,
            confirm_discard: false,
            close: CloseDialog::Hidden,
            close_note: None,
            quit_requested: false,
            note: None,
            pending: HashMap::new(),
            list_tries: 0,
            last_screen: None,
            last_voice: None,
        }
    }
}

pub fn is_training(s: &AppState) -> bool {
    matches!(s.train.phase, Phase::Starting | Phase::Running)
}

pub(super) fn saving(s: &AppState) -> bool {
    s.train.pending.values().any(|tag| !matches!(tag, Tag::Summary(_)))
}

/// The training that stands still: of the active voice, else one that waits to go on, else any paused one.
fn still(s: &AppState) -> Option<Badge> {
    let paused = |v| turn::paused_of(s, v).map(|p| Badge::Paused { epoch: p.epoch, total: p.total_epochs });
    let waiting = |voice| turn::waits_to_go_on(s, voice).map(|(epoch, total)| Badge::Waiting { epoch, total });
    voices::active_voice_info(s)
        .and_then(|v| paused(v).or_else(|| waiting(Some(&v.id))))
        .or_else(|| waiting(None))
        .or_else(|| s.shell.voices.iter().find_map(paused))
}

/// A training that ended leaves the tab to the voice's next one.
fn shown_phase(s: &AppState) -> &Phase {
    let next = || voices::active_voice(s).and_then(|voice| turn::of_voice(s, voice)).is_some();
    match &s.train.phase {
        Phase::Starting | Phase::Running if of_active(s) => &s.train.phase,
        Phase::Done { .. } | Phase::Failed(_) if of_active(s) && !next() => &s.train.phase,
        _ => &Phase::Idle,
    }
}

/// The tab shows the last training only for its own voice.
fn of_active(s: &AppState) -> bool {
    let active = voices::active_voice(s);
    active.is_none() || s.train.voice_id.is_none() || s.train.voice_id.as_deref() == active
}

fn shown_epochs(s: &AppState) -> u32 {
    let recommended = s.train.summary.as_ref().map_or(0, |(_, x)| x.recommended_epochs);
    if s.train.manual || recommended == 0 { s.train.epochs } else { recommended }
}

/// What the Train tab's badge shows.
pub enum Badge {
    Busy,
    Training(f32),
    Paused {
        epoch: u32,
        total: u32,
    },
    /// It goes on at its turn.
    Waiting {
        epoch: u32,
        total: u32,
    },
}

pub fn badge(s: &AppState) -> Option<Badge> {
    match s.train.phase {
        Phase::Starting => Some(Badge::Busy),
        Phase::Running if s.train.pausing => Some(Badge::Busy),
        Phase::Running => Some(Badge::Training(s.train.pct)),
        _ => still(s),
    }
}

/// The badge in words, such as "Training 42%" or "Paused 118/300".
pub fn status_line(s: &AppState) -> Option<String> {
    Some(match badge(s)? {
        Badge::Busy if matches!(s.train.phase, Phase::Starting) && s.train.resuming => t("train.status_resuming"),
        Badge::Busy if matches!(s.train.phase, Phase::Starting) => t("train.status_starting"),
        Badge::Busy => t("train.status_pausing"),
        Badge::Training(pct) => tf("train.status_training", &[("pct", &format!("{pct:.0}"))]),
        Badge::Paused { epoch, total } => tf("train.status_paused", &[("epoch", &epoch), ("total", &total)]),
        Badge::Waiting { epoch, total } => format!("{} {epoch}/{total}", t("train.waiting_title")),
    })
}

/// Learning spans 15..95 of `train.progress.pct`.
fn overall_pct(epoch: u32, total: u32) -> f32 {
    if total == 0 { 15.0 } else { 15.0 + 80.0 * (epoch.min(total) as f32 / total as f32) }
}

pub fn refresh_summary(s: &mut AppState) {
    if let Some(id) = voices::active_voice(s).map(str::to_string) {
        send(s, Tag::Summary(id.clone()), "dataset.summary", json!({ "voice_id": id }));
    }
}

/// `false` when the engine is not running.
fn send(s: &mut AppState, tag: Tag, method: &str, params: Value) -> bool {
    match shell::request(s, method, params) {
        Some(id) => {
            s.train.pending.insert(id, tag);
            true
        }
        None => false,
    }
}

pub fn settle(s: &mut AppState) -> bool {
    let screen_changed = s.train.last_screen != Some(s.screen);
    s.train.last_screen = Some(s.screen);
    let voice = voices::active_voice(s).map(str::to_string);
    let voice_changed = s.train.last_voice != voice;
    if voice_changed {
        s.train.last_voice = voice;
        s.train.summary = None;
        s.train.summary_error = None;
        s.train.confirm_discard = false;
    }
    let mut changed = false;
    if (screen_changed && s.screen == Screen::Train || voice_changed)
        && shell::engine_ready(s)
        && !(is_training(s) && of_active(s))
    {
        refresh_summary(s);
        changed = true;
    }
    if s.train.close == CloseDialog::Ask && !is_training(s) {
        s.train.close = CloseDialog::Hidden; // the training ended meanwhile: nothing left to ask
        changed = true;
    }
    changed
}

pub fn clock_origin(s: &AppState) -> Option<f64> {
    let st = s.train.started.filter(|_| is_training(s))?;
    Some(s.shell.now - st.elapsed().as_secs_f64())
}

/// Rune cannot veto a close: with `keep_running` the window only hides and this runs. A quit that is not the
/// user's close (system shutdown) goes straight through.
pub fn on_close(s: &mut AppState, tx: &mut Tx) {
    super::winplace::save(); // where the window was, for the next start
    if let Some(tab) = s.screen.key() {
        super::onboarding::save_setting("screen", serde_json::json!(tab)); // and the tab that was open
    }
    if is_training(s) && !rune::quitting() {
        if s.train.close == CloseDialog::Hidden {
            s.train.close = CloseDialog::Ask;
            s.train.close_note = None;
        }
        if let Some(app) = crate::ui::events::app() {
            app.open();
        }
        return;
    }
    quit_now(s, tx);
}

/// Only asks the engine to exit: waiting here froze the window and Windows painted it white; `main` waits instead.
fn quit_now(s: &mut AppState, tx: &mut Tx) {
    super::stats::write();
    turn::closing(s);
    super::queue::save_now(s);
    if let Some(c) = super::api::detach(s) {
        c.request_shutdown();
        *CLOSING_ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
    }
    tx.quit();
}

static CLOSING_ENGINE: std::sync::Mutex<Option<std::sync::Arc<crate::engine::EngineClient>>> =
    std::sync::Mutex::new(None);

pub fn take_closing_engine() -> Option<std::sync::Arc<crate::engine::EngineClient>> {
    CLOSING_ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub fn take_quit(s: &mut AppState, tx: &mut Tx) -> bool {
    if s.train.quit_requested {
        s.train.quit_requested = false;
        quit_now(s, tx);
        return true;
    }
    false
}

fn level_ok(level: &str) -> bool {
    matches!(level, "trainable" | "great")
}

fn can_pause(s: &AppState) -> bool {
    let tr = &s.train;
    tr.phase == Phase::Running && tr.stage == Stage::Train && tr.job.is_some() && !tr.pausing && !tr.stopping
}

fn pause(s: &mut AppState) {
    let Some(job) = s.train.job.clone().filter(|_| can_pause(s)) else { return };
    if send(s, Tag::Pause, "train.pause", json!({ "job": job })) {
        s.train.pausing = true;
        s.train.note = None;
    }
}

fn discard(s: &mut AppState, voice: &str) {
    s.train.confirm_discard = false;
    if !send(s, Tag::Discard(voice.to_owned()), "train.cancel", json!({ "voice_id": voice })) {
        shell::toast(s, Tone::Danger, shell::engine_down(s, t("train.engine_not_running")));
    }
}

fn cancel(s: &mut AppState) {
    s.train.confirm_cancel = false;
    s.train.stopping = true;
    s.train.note = Some(Said::key("train.cancelling"));
    if let Some(job) = s.train.job.clone() {
        send(s, Tag::Cancel, "train.cancel", json!({ "job": job }));
    }
}

/// Said on the tab, and over any other screen.
fn say_failed(s: &mut AppState, why: String) {
    if s.screen != Screen::Train {
        shell::toast(s, Tone::Danger, why.clone());
    }
    s.train.note = Some(why.into());
}

fn finish_run(t: &mut TrainState, phase: Phase) {
    if let Some(st) = t.started.take() {
        t.elapsed_s = st.elapsed().as_secs_f32();
    }
    t.phase = phase;
    t.job = None;
    t.eta_s = None;
    t.confirm_cancel = false;
    t.pausing = false;
    t.resuming = false;
    t.stopping = false;
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } => {
            let Some(tag) = s.train.pending.remove(id) else { return };
            match (tag, result) {
                (Tag::Summary(voice), Ok(v)) => {
                    if voices::active_voice(s) == Some(voice.as_str()) {
                        s.train.summary_error = None;
                        let sum = Summary {
                            total_minutes: v.get("total_minutes").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                            parts: v.get("parts").and_then(Value::as_array).map_or(0, |a| a.len() as u32),
                            level: v.get("level").and_then(Value::as_str).unwrap_or("too_short").to_string(),
                            message: v.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
                            recommended_epochs: v.get("recommended_epochs").and_then(Value::as_u64).unwrap_or(0) as u32,
                        };
                        if !s.train.manual && sum.recommended_epochs > 0 {
                            s.train.epochs = sum.recommended_epochs.clamp(EPOCH_MIN, EPOCH_MAX);
                        }
                        s.train.summary = Some((voice, sum));
                    }
                }
                (Tag::Summary(_), Err(e)) => {
                    s.train.summary_error = Some(errors::say_or(e, &t("train.summary_failed")))
                }
                (Tag::Start, Ok(v)) => {
                    s.train.job = v.get("job").and_then(Value::as_str).map(str::to_string);
                    if s.train.phase == Phase::Starting {
                        s.train.phase = Phase::Running;
                    }
                    if s.train.stopping {
                        cancel(s);
                    }
                }
                (Tag::Start, Err(e)) => turn::not_started(s, e),
                (Tag::Pause, Ok(_)) => {}
                (Tag::Pause, Err(e)) => {
                    s.train.pausing = false;
                    if s.train.close == CloseDialog::Pausing {
                        s.train.close = CloseDialog::Ask;
                        s.train.close_note = Some(errors::say_or(e, &t("train.pause_failed")).into());
                    } else {
                        say_failed(s, errors::say_or(e, &t("train.pause_failed")));
                    }
                }
                (Tag::Discard(voice), Ok(_)) => {
                    turn::discarded(s, &voice);
                    s.train.note = Some(Said::key("train.discarded"));
                    shell::refresh_voices(s);
                    refresh_summary(s);
                }
                (Tag::Discard(_), Err(e)) => say_failed(s, errors::say_or(e, &t("train.discard_failed"))),
                (Tag::Cancel, Ok(_)) => {}
                (Tag::Cancel, Err(e)) => {
                    s.train.stopping = false;
                    say_failed(s, errors::say_or(e, &t("train.cancel_failed")));
                }
            }
        }
        EngineMsg::Event(ev) if ev.event.starts_with("train.") || ev.event == "job.error" => {
            if ev.event == "train.progress" && !is_training(s) {
                turn::heard(s, ev);
            }
            let tr = &mut s.train;
            let voice = ev.data["voice_id"].as_str();
            let mine = match (&ev.job, &tr.job) {
                (Some(a), Some(b)) => a == b,
                _ => {
                    let its = voice.is_none() || tr.voice_id.is_none() || voice == tr.voice_id.as_deref();
                    ev.event != "job.error" && matches!(tr.phase, Phase::Starting | Phase::Running) && its
                }
            };
            if !mine {
                return;
            }
            match ev.event.as_str() {
                "train.progress" => {
                    let d = &ev.data;
                    if tr.phase == Phase::Starting {
                        tr.phase = Phase::Running;
                    }
                    if let Some(st) = d.get("stage").and_then(Value::as_str).and_then(Stage::parse) {
                        tr.stage = st;
                    }
                    if let Some(e) = d.get("epoch").and_then(Value::as_u64) {
                        tr.epoch = e as u32;
                    }
                    if let Some(e) = d.get("total_epochs").and_then(Value::as_u64) {
                        tr.total_epochs = e as u32;
                    }
                    if let Some(p) = d.get("pct").and_then(Value::as_f64) {
                        tr.pct = (p as f32).clamp(0.0, 100.0);
                    }
                    tr.eta_s = d.get("eta_s").and_then(Value::as_f64).map(|x| x as f32);
                    if tr.job.is_none() {
                        tr.job = ev.job.clone();
                    }
                }
                "train.done" => {
                    let epochs = ev.data.get("epochs").and_then(Value::as_u64).unwrap_or(tr.total_epochs as u64) as u32;
                    let elapsed = ev.data.get("elapsed_s").and_then(Value::as_f64).map(|x| x as f32);
                    if let Some(st) = tr.started.take() {
                        tr.elapsed_s = st.elapsed().as_secs_f32();
                    }
                    tr.pct = 100.0;
                    let elapsed_s = elapsed.unwrap_or(tr.elapsed_s);
                    if !tr.resuming && epochs > 0 && elapsed_s > 0.0 {
                        tr.epoch_s = Some(elapsed_s / epochs as f32);
                        super::onboarding::save_setting("train_epoch_s", json!((elapsed_s / epochs as f32).round()));
                    }
                    tr.phase = Phase::Done { epochs, elapsed_s };
                    tr.job = None;
                    tr.note = None;
                    tr.pausing = false;
                    tr.resuming = false;
                    if tr.close != CloseDialog::Hidden {
                        tr.close = CloseDialog::Hidden;
                        tr.quit_requested = true; // the user wanted to leave and the voice is trained: nothing left to wait for
                    }
                    tr.stopping = false;
                    turn::done(s, epochs, elapsed_s);
                    refresh_summary(s);
                    shell::refresh_voices(s);
                }
                "train.paused" => {
                    let epoch = ev.data.get("epoch").and_then(Value::as_u64).unwrap_or(0);
                    let total = ev.data.get("total_epochs").and_then(Value::as_u64).unwrap_or(tr.total_epochs as u64);
                    finish_run(tr, Phase::Idle);
                    tr.note = Some(Said::new(move || tf("train.paused_note", &[("epoch", &epoch), ("total", &total)])));
                    if tr.close == CloseDialog::Pausing {
                        tr.close = CloseDialog::Hidden;
                        tr.quit_requested = true;
                    }
                    let (epoch, total_epochs) = (epoch as u32, total as u32);
                    turn::paused(s, &PausedTraining { epoch, total_epochs, ..Default::default() });
                    shell::refresh_voices(s);
                }
                "train.error" | "job.error" => {
                    let code = ev.data.get("code").and_then(Value::as_str).unwrap_or("");
                    let message = errors::say_event(&ev.data, &t("train.error_stopped"));
                    tr.close = CloseDialog::Hidden;
                    if code == "cancelled" {
                        finish_run(tr, Phase::Idle);
                        tr.note = Some(Said::key("train.cancelled"));
                        turn::stopped(s);
                    } else {
                        finish_run(tr, Phase::Failed(message.clone()));
                        turn::failed(s, message);
                    }
                    shell::refresh_voices(s); // a failed run can leave a resumable checkpoint behind
                }
                _ => {}
            }
        }
        EngineMsg::Exited { .. } => {
            s.train.pending.clear();
            if is_training(s) {
                let kept = turn::engine_gone(s);
                finish_run(&mut s.train, if kept { Phase::Idle } else { Phase::Failed(t("train.engine_stopped")) });
            }
        }
        _ => {}
    }
}

fn fmt_dur(secs: f32) -> String {
    let all = secs.max(0.0).round() as u64;
    let (h, m, s) = (all / 3600, (all % 3600) / 60, all % 60);
    if h > 0 {
        tf("train.duration_hours", &[("h", &h), ("m", &format!("{m:02}"))])
    } else if m > 0 {
        tf("train.duration_minutes", &[("m", &m), ("s", &format!("{s:02}"))])
    } else {
        tf("train.duration_seconds", &[("s", &s)])
    }
}

/// The CUDA estimate stands for every graphics card: nothing was measured on ROCm or XPU yet.
fn estimate(backend: Option<&str>, epochs: u32) -> String {
    match backend {
        Some("mps") => t("train.estimate_mps"),
        Some("cpu") => t("train.estimate_cpu"),
        _ => tf("train.estimate_cuda", &[("time", &fmt_dur(epochs as f32 * SECONDS_PER_EPOCH_CUDA))]),
    }
}

fn level_label(level: &str) -> (String, Tone) {
    match level {
        "great" => (t("train.level_great"), Tone::Success),
        "trainable" => (t("train.level_trainable"), Tone::Success),
        "zero_shot" => (t("train.level_zero_shot"), Tone::Warning),
        _ => (t("train.level_too_short"), Tone::Danger),
    }
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = theme::palette(s, cx);
    let tr = &s.train;
    let mut body = col().w_full().gap(18.0);

    let phase = shown_phase(s);
    let running_for = tr.voice_id.as_deref().and_then(|id| voices::voice_name(s, id)).map(str::to_string);
    let active_name = voices::active_voice_info(s).map(|v| v.name.clone());
    let name = match phase {
        Phase::Idle => active_name.clone(),
        _ => running_for.or(active_name.clone()),
    };
    let paused = voices::active_voice_info(s).filter(|_| *phase == Phase::Idle).and_then(|v| turn::paused_of(s, v));
    let waits = voices::active_voice(s).and_then(|voice| turn::of_voice(s, voice));
    let waits = waits.filter(|item| item.status == super::queue::Status::Waiting);
    let sub = match &name {
        Some(_) if waits.is_some() && *phase == Phase::Idle => t("train.sub_no_voice"),
        Some(n) if paused.is_some() => tf("train.sub_paused", &[("name", n)]),
        Some(n) => tf("train.sub_training", &[("name", n)]),
        None => t("train.sub_no_voice"),
    };
    body = body.child(kit::header(&p, &t("train.title"), &sub));
    let fallback = t("train.voice_fallback");
    let name_or = name.as_deref().unwrap_or(&fallback);

    match phase {
        Phase::Idle if !super::setuprun::has(s, "training") => {
            body = body.child(super::setuprun::install_card(s, p, "training", ""));
        }
        Phase::Idle => {
            if name.is_none() {
                body = body.child(no_voice(&p));
            } else if super::speak::active_is_greyed(s) {
                body = body.child(kit::notice(&p, Tone::Warning, &t("licence.choose_voice")));
            } else if let Some(item) = waits {
                body = body.child(turn::waiting_view(s, &p, item, name_or));
            } else if let Some(pz) = &paused {
                body = body.child(paused_view(s, &p, pz, name_or));
            } else {
                body = body.child(setup_view(s, &p));
            }
        }
        Phase::Starting | Phase::Running => body = body.child(progress_view(s, &p, name_or)),
        Phase::Done { epochs, elapsed_s } => body = body.child(done_view(&p, *epochs, *elapsed_s, name_or)),
        Phase::Failed(msg) => body = body.child(failed_view(&p, msg)),
    }
    kit::page(body)
}

fn no_voice(p: &Palette) -> El {
    kit::panel(p)
        .items_center()
        .gap(12.0)
        .child(text(t("train.no_voice_title")).font(ty::TITLE).color(p.text))
        .child(text(t("train.no_voice_body")).font(ty::BODY).color(p.text_dim).wrap())
        .child(
            row()
                .gap(10.0)
                .child(kit::button(p, &t("train.add_voice"), BtnKind::Primary, true, super::record::start_new_voice))
                .child(kit::button(p, &t("train.your_voices"), BtnKind::Ghost, true, |s: &mut AppState| {
                    s.screen = Screen::Voices
                })),
        )
}

fn stat(p: &Palette, label: String, value: String) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .child(text(label).font(ty::OVERLINE).color(p.text_faint))
        .child(text(value).font(rune::TextStyle::new(22.0, 650.0).features("'tnum' 1")).color(p.text))
}

fn setup_view(s: &AppState, p: &Palette) -> El {
    let tr = &s.train;
    let sum = tr.summary.as_ref().map(|(_, x)| x);
    let mut out = col().w_full().gap(18.0);

    let mut card = kit::card(p).gap(14.0).child(text(t("train.recordings_title")).font(ty::TITLE).color(p.text));
    match sum {
        Some(x) => {
            let (label, tone) = level_label(&x.level);
            card = card
                .child(
                    row()
                        .w_full()
                        .gap(14.0)
                        .child(stat(
                            p,
                            t("train.stat_recorded"),
                            tf("train.minutes", &[("minutes", &format!("{:.1}", x.total_minutes))]),
                        ))
                        .child(stat(p, t("train.stat_parts"), x.parts.to_string()))
                        .child(stat(
                            p,
                            t("train.stat_recommended"),
                            match x.recommended_epochs {
                                0 => "—".to_owned(),
                                n => tn("train.epochs", n as u64, &[]),
                            },
                        ))
                        .child(
                            col()
                                .gap(6.0)
                                .child(text(t("train.stat_level")).font(ty::OVERLINE).color(p.text_faint))
                                .child(kit::badge(p, &label, tone)),
                        ),
                )
                .child(text(x.message.clone()).font(ty::BODY).color(p.text_dim).wrap());
        }
        None => {
            let msg = tr.summary_error.clone().unwrap_or_else(|| t("train.reading"));
            card = card.child(text(msg).font(ty::BODY).color(p.text_dim));
        }
    }
    out = out.child(card);
    if let Some(n) = tr.note.as_ref().filter(|_| of_active(s)) {
        out = out.child(kit::notice(p, Tone::Accent, &n.get()));
    }

    let can_train = sum.is_some_and(|x| level_ok(&x.level));
    if !can_train && sum.is_some() {
        let zero = sum.is_some_and(|x| x.level == "zero_shot");
        let msg = if zero { t("train.zero_shot_only") } else { t("train.too_short") };
        out = out.child(
            kit::card(p).gap(12.0).child(text(msg).font(ty::BODY).color(p.text).wrap()).child(
                row()
                    .gap(10.0)
                    .child(kit::button(p, &t("train.go_record"), BtnKind::Primary, true, |s: &mut AppState| {
                        s.screen = Screen::Record
                    }))
                    .child(kit::button(p, &t("train.go_speak"), BtnKind::Glass, zero, |s: &mut AppState| {
                        s.screen = Screen::Speak
                    })),
            ),
        );
        return out;
    }

    out = out.child(epochs_card(s, p));

    let epochs = shown_epochs(s);
    let backend = crate::ui::onboarding::training_backend(s);
    let est = match tr.epoch_s {
        Some(e) => tf("speed.about_here", &[("time", &fmt_dur(epochs as f32 * e))]),
        None => estimate(backend, epochs),
    };
    let queued = super::queue::waits_turn(s) || shell::models_away(s).is_some();
    let why = super::queue::view::why_it_would_wait(s).filter(|_| queued);
    let trained = voices::active_voice_info(s).is_some_and(|v| v.trained);
    let label = match (trained, queued) {
        (false, false) => t("train.start"),
        (false, true) => t("speak.add_to_queue"),
        (true, false) => t("train.train_again"),
        (true, true) => format!("{} · {}", t("train.train_again"), t("speak.add_to_queue")),
    };
    out.child(
        col()
            .w_full()
            .items_center()
            .gap(10.0)
            .pt(6.0)
            .children(trained.then(|| text(t("train.again_replaces")).font(ty::CAPTION).color(p.text_dim).wrap()))
            .child(kit::big_button(p, &label, can_train, turn::add))
            .children(why.map(|why| text(why).font(ty::CAPTION).color(p.warn).wrap()))
            .child(text(est).font(ty::CAPTION).color(p.text_dim))
            .child(text(t("train.keep_using")).font(ty::CAPTION).color(p.text_faint)),
    )
}

fn epochs_card(s: &AppState, p: &Palette) -> El {
    let tr = &s.train;
    let rec = tr.summary.as_ref().map_or(0, |(_, x)| x.recommended_epochs);
    let shown = shown_epochs(s);

    let seg = |id: &'static str, label: String, on: bool, manual: bool| {
        row()
            .key(format!("seg-{id}"))
            .role("button")
            .label(label.clone())
            .h(30.0)
            .px(16.0)
            .center()
            .radius(radius::CONTROL)
            .focusable(true)
            .fill(if on { p.accent } else { rune::Color::TRANSPARENT })
            .hover(p.glass_hover)
            .on_press(move |s: &mut AppState| {
                s.train.manual = manual;
                if !manual
                    && let Some((_, x)) = &s.train.summary
                    && x.recommended_epochs > 0
                {
                    s.train.epochs = x.recommended_epochs.clamp(EPOCH_MIN, EPOCH_MAX);
                }
            })
            .child(text(label).font(ty::LABEL).color(if on { p.on_accent } else { p.text_dim }))
    };
    let toggle = row()
        .gap(2.0)
        .padding(3.0)
        .radius(radius::CONTROL)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .child(seg("Auto", t("train.auto"), !tr.manual, false))
        .child(seg("Custom", t("train.custom"), tr.manual, true));

    let mut card = kit::card(p).gap(14.0).child(
        row()
            .w_full()
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .gap(2.0)
                    .child(text(t("train.epochs_title")).font(ty::TITLE).color(p.text))
                    .child(text(t("train.epochs_help")).font(ty::CAPTION).color(p.text_dim).wrap()),
            )
            .child(toggle),
    );

    let stepper = |label: &'static str, delta: i32| {
        kit::button(p, label, BtnKind::Glass, true, move |s: &mut AppState| {
            let v = (s.train.epochs as i32 + delta).clamp(EPOCH_MIN as i32, EPOCH_MAX as i32);
            s.train.epochs = v as u32;
        })
    };
    let mut line = row().w_full().gap(10.0).center_y();
    if tr.manual {
        line = line
            .child(stepper("-", -(EPOCH_STEP as i32)))
            .child(el().w(110.0).h(40.0).center().radius(radius::CONTROL).fill(p.well).border(1.0, p.well_rim).child(
                text(shown.to_string()).font(rune::TextStyle::new(20.0, 650.0).features("'tnum' 1")).color(p.text),
            ))
            .child(stepper("+", EPOCH_STEP as i32));
        for preset in [100u32, 200, 300, 500] {
            let on = tr.epochs == preset;
            line = line.child(
                row()
                    .key(format!("preset-{preset}"))
                    .role("button")
                    .label(tn("train.epochs", preset as u64, &[]))
                    .h(28.0)
                    .px(12.0)
                    .center()
                    .radius(radius::CONTROL)
                    .focusable(true)
                    .border(1.0, if on { p.accent } else { p.well_rim })
                    .hover(p.glass_hover)
                    .on_press(move |s: &mut AppState| s.train.epochs = preset)
                    .child(text(preset.to_string()).font(ty::CAPTION).color(if on { p.text } else { p.text_dim })),
            );
        }
    } else {
        line = line
            .child(
                text(if rec > 0 { rec.to_string() } else { t("train.auto_value") })
                    .font(rune::TextStyle::new(20.0, 650.0).features("'tnum' 1"))
                    .color(p.text),
            )
            .child(text(t("train.auto_hint")).font(ty::CAPTION).color(p.text_dim));
    }
    card = card.child(line);
    card
}

fn stage_chips(p: &Palette, current: Stage, done: bool) -> El {
    let mut r = row().w_full().gap(8.0).center_y().justify_center().flex_wrap();
    for (i, st) in Stage::ALL.iter().enumerate() {
        let idx = Stage::ALL.iter().position(|x| *x == current).unwrap_or(0);
        let (fill, border, ink) = if done || i < idx {
            (p.ok.alpha(0.16), p.ok.alpha(0.4), p.ok)
        } else if i == idx {
            (p.accent.alpha(0.3), p.accent, p.text)
        } else {
            (rune::Color::TRANSPARENT, p.well_rim, p.text_faint)
        };
        if i > 0 {
            r = r.child(text("\u{2192}").font(ty::CAPTION).color(p.text_faint));
        }
        let mut chip = row()
            .key(format!("stage-{i}"))
            .h(28.0)
            .px(14.0)
            .center()
            .radius(radius::CONTROL)
            .fill(fill)
            .border(1.0, border)
            .gap(6.0);
        if done || i < idx {
            chip = chip.child(text("\u{2713}").font(ty::CAPTION).color(ink));
        }
        r = r.child(chip.child(text(st.label()).font(ty::LABEL).color(ink)));
    }
    r
}

fn progress_view(s: &AppState, p: &Palette, name: &str) -> El {
    let tr = &s.train;
    let elapsed = tr.started.map_or(tr.elapsed_s, |st| st.elapsed().as_secs_f32());
    let starting = tr.phase == Phase::Starting;
    let headline = if tr.pausing {
        t("train.pausing_title")
    } else if starting && tr.resuming {
        t("train.resuming_title")
    } else if starting {
        t("train.starting_title")
    } else {
        tr.stage.title()
    };
    let epoch_text = if tr.stage == Stage::Train && tr.total_epochs > 0 {
        tf("train.epoch_of", &[("epoch", &tr.epoch), ("total", &tr.total_epochs)])
    } else if tr.total_epochs > 0 {
        tn("train.epochs_planned", tr.total_epochs as u64, &[])
    } else {
        String::new()
    };
    let eta = tr.eta_s.map_or_else(|| t("train.calculating"), fmt_dur);

    let metrics = row()
        .w_full()
        .gap(14.0)
        .child(stat(p, t("train.stat_progress"), format!("{:.0}%", tr.pct)))
        .child(stat(p, t("train.stat_elapsed"), fmt_dur(elapsed)))
        .child(stat(p, t("train.stat_remaining"), eta));

    let mut actions = row().w_full().gap(10.0).center_y().justify_end();
    if tr.confirm_cancel {
        actions = actions
            .child(text(t("train.stop_confirm")).font(ty::CAPTION).color(p.bad))
            .child(kit::button(p, &t("train.stop"), BtnKind::Danger, true, cancel))
            .child(kit::button(p, &t("train.keep_training"), BtnKind::Glass, true, |s: &mut AppState| {
                s.train.confirm_cancel = false
            }));
    } else {
        let label = if tr.pausing { t("train.pausing_button") } else { t("train.pause") };
        actions = actions
            .children(tr.item.map(|_| turn::queue_button(p)))
            .child(kit::button(p, &label, BtnKind::Glass, can_pause(s), pause))
            .child(kit::button(p, &t("train.cancel"), BtnKind::Glass, !tr.stopping, |s: &mut AppState| {
                s.train.confirm_cancel = true
            }));
    }

    let mut card =
        kit::panel(p)
            .gap(18.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(
                        col().grow(1.0).gap(4.0).child(text(headline).font(ty::TITLE).color(p.text)).child(
                            text(tf("train.voice_name", &[("name", &name)])).font(ty::CAPTION).color(p.text_dim),
                        ),
                    )
                    .child(text(epoch_text).font(rune::TextStyle::new(15.0, 620.0).features("'tnum' 1")).color(p.text)),
            )
            .child(stage_chips(p, tr.stage, false))
            .child(kit::progress(p, tr.pct / 100.0))
            .child(metrics);
    if let Some(n) = &tr.note {
        card = card.child(text(n.get()).font(ty::CAPTION).color(p.text_dim));
    }
    if tr.pausing {
        card = card.child(text(t("train.pausing_help")).font(ty::CAPTION).color(p.text_dim).wrap());
    }
    card = card.child(actions);
    let hint = if tr.resuming && tr.phase == Phase::Starting {
        t("train.hint_resuming")
    } else if tr.stage == Stage::Train {
        t("train.hint_training")
    } else {
        t("train.hint_preparing")
    };
    col().w_full().gap(14.0).child(card).child(text(hint).font(ty::CAPTION).color(p.text_faint).wrap())
}

fn fmt_when(iso: &str) -> String {
    // `2026-11-11T17:42:10` -> `2026-11-11 17:42`
    let s = iso.replace('T', " ");
    s.get(..16).unwrap_or(&s).to_string()
}

fn paused_view(s: &AppState, p: &Palette, pz: &PausedTraining, name: &str) -> El {
    let tr = &s.train;
    let title = if pz.interrupted { t("train.interrupted_title") } else { t("train.paused_title") };
    let when = pz.paused_at.as_deref().map(fmt_when);
    let body = if pz.interrupted {
        tf("train.interrupted_body", &[("name", &name), ("epoch", &pz.epoch), ("total", &pz.total_epochs)])
    } else {
        tf("train.paused_body", &[("name", &name), ("epoch", &pz.epoch), ("total", &pz.total_epochs)])
    };
    let pct = overall_pct(pz.epoch, pz.total_epochs);
    let mut card = kit::panel(p)
        .items_center()
        .gap(14.0)
        .child(
            el().size(56.0, 56.0)
                .radius(radius::CARD)
                .center()
                .fill(p.warn.alpha(0.18))
                .border(1.0, p.warn.alpha(0.5))
                .child(icon_el(&icons::PAUSE, 26.0, p.warn)),
        )
        .child(text(title).font(ty::DISPLAY).color(p.text))
        .child(text(body).font(ty::BODY).color(p.text_dim).wrap())
        .child(kit::progress(p, pct / 100.0))
        .child(
            row()
                .w_full()
                .gap(14.0)
                .child(stat(
                    p,
                    t("train.stat_saved_at"),
                    tf("train.epoch_of", &[("epoch", &pz.epoch), ("total", &pz.total_epochs)]),
                ))
                .child(stat(p, t("train.stat_done"), format!("{pct:.0}%")))
                .child(stat(p, t("train.stat_when"), when.unwrap_or_else(|| "-".into()))),
        );
    let failed = voices::active_voice(s).and_then(|voice| turn::of_voice(s, voice)?.error.clone());
    if let Some(why) = failed {
        card = card.child(kit::notice(p, Tone::Danger, &why));
    } else if let Some(n) = tr.note.as_ref().filter(|_| of_active(s)) {
        card = card.child(kit::notice(p, Tone::Accent, &n.get()));
    }
    let mut actions = row().gap(10.0).center_y().justify_center().flex_wrap();
    let act = |act: fn(&mut AppState, &str)| {
        move |s: &mut AppState| {
            if let Some(voice) = voices::active_voice(s).map(str::to_owned) {
                act(s, &voice);
            }
        }
    };
    if tr.confirm_discard {
        actions = actions
            .child(text(t("train.discard_confirm")).font(ty::CAPTION).color(p.bad))
            .child(kit::button(p, &t("train.discard"), BtnKind::Danger, true, act(discard)))
            .child(kit::button(p, &t("train.keep_it"), BtnKind::Glass, true, |s: &mut AppState| {
                s.train.confirm_discard = false
            }));
    } else {
        actions = actions
            .child(kit::big_button(p, &t("train.resume"), true, act(turn::resume)))
            .child(turn::queue_button(p))
            .child(kit::button(p, &t("train.discard"), BtnKind::Ghost, true, |s: &mut AppState| {
                s.train.confirm_discard = true
            }));
    }
    card = card.child(actions);
    let hint = if super::queue::waits_turn(s) { t("queue.resume_in_line") } else { t("train.paused_hint_ready") };
    col().w_full().gap(14.0).child(card).child(text(hint).font(ty::CAPTION).color(p.text_faint).wrap())
}

pub fn close_overlay(s: &AppState, p: &Palette) -> Option<El> {
    let tr = &s.train;
    if tr.close == CloseDialog::Hidden {
        return None;
    }
    let can_pause = can_pause(s);
    let has_ckpt = tr.stage == Stage::Train && tr.epoch >= 5;
    let mut card = col()
        .key("close-dialog")
        .w(500.0)
        .padding(22.0)
        .gap(12.0)
        .radius(radius::PANEL)
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.96))
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow);
    if tr.close == CloseDialog::Pausing {
        card = card
            .child(text(t("train.close_pausing_title")).font(ty::TITLE).color(p.text))
            .child(text(t("train.close_pausing_body")).font(ty::BODY).color(p.text_dim).wrap())
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(10.0)
                    .child(kit::button(p, &t("train.stay_open"), BtnKind::Glass, true, |s: &mut AppState| {
                        s.train.close = CloseDialog::Hidden
                    }))
                    .child(kit::button(p, &t("train.close_anyway"), BtnKind::Ghost, true, |s: &mut AppState| {
                        s.train.quit_requested = true
                    })),
            );
    } else {
        card = card
            .child(text(t("train.close_title")).font(ty::TITLE).color(p.text))
            .child(text(t("train.close_body")).font(ty::BODY).color(p.text_dim).wrap());
        if let Some(n) = &tr.close_note {
            card = card.child(kit::notice(p, Tone::Warning, &n.get()));
        }
        if !can_pause {
            card = card.child(text(t("train.close_no_pause")).font(ty::CAPTION).color(p.text_faint).wrap());
        }
        let anyway = if has_ckpt { t("train.close_anyway_checkpoint") } else { t("train.close_anyway_restart") };
        card = card.child(
            col()
                .w_full()
                .gap(8.0)
                .child(kit::big_button(p, &t("train.pause_and_close"), can_pause, |s: &mut AppState| {
                    pause(s);
                    if s.train.pausing {
                        s.train.close = CloseDialog::Pausing;
                        s.train.close_note = None;
                    }
                }))
                .child(kit::button(p, &t("train.keep_training"), BtnKind::Glass, true, |s: &mut AppState| {
                    s.train.close = CloseDialog::Hidden
                }))
                .child(kit::button(p, &anyway, BtnKind::Ghost, true, |s: &mut AppState| s.train.quit_requested = true)),
        );
    }
    Some(
        el().key("close-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(rune::Color::BLACK.alpha(0.55))
            .on_press(|_: &mut AppState| {})
            .child(card),
    )
}

fn done_view(p: &Palette, epochs: u32, elapsed_s: f32, name: &str) -> El {
    kit::panel(p)
        .items_center()
        .gap(14.0)
        .child(
            el().size(56.0, 56.0)
                .radius(radius::CARD)
                .center()
                .fill(p.ok.alpha(0.2))
                .border(1.0, p.ok.alpha(0.5))
                .child(text("\u{2713}").font(rune::TextStyle::new(26.0, 700.0)).color(p.ok)),
        )
        .child(text(t("train.done_title")).font(ty::DISPLAY).color(p.text))
        .child(
            text(tn("train.done_body", epochs as u64, &[("name", &name), ("time", &fmt_dur(elapsed_s))]))
                .font(ty::BODY)
                .color(p.text_dim)
                .wrap(),
        )
        .child(stage_chips(p, Stage::Index, true))
        .child(kit::big_button(p, &t("train.go_speak"), true, |s: &mut AppState| {
            s.train.phase = Phase::Idle;
            s.screen = Screen::Speak;
        }))
        .child(kit::button(p, &t("train.train_again"), BtnKind::Ghost, true, |s: &mut AppState| {
            s.train.phase = Phase::Idle;
            refresh_summary(s);
        }))
}

fn failed_view(p: &Palette, msg: &str) -> El {
    col().w_full().gap(14.0).child(kit::notice(p, Tone::Danger, msg)).child(
        row()
            .gap(10.0)
            .child(kit::button(p, &t("train.try_again"), BtnKind::Primary, true, |s: &mut AppState| {
                s.train.phase = Phase::Idle;
                refresh_summary(s);
            }))
            .child(kit::button(p, &t("train.go_voices"), BtnKind::Glass, true, |s: &mut AppState| {
                s.screen = Screen::Voices
            })),
    )
}

fn base(s: &mut AppState) {
    s.screen = Screen::Train;
    s.shell.set_engine(shell::EngineStatus::Ready {
        device: None,
        tts: Some("ready".into()),
        rvc: Some("ready".into()),
    });
    s.shell.voices = vec![shell::VoiceInfo {
        preset: None,
        id: "my-voice".into(),
        name: "My voice".into(),
        dataset_minutes: 6.4,
        parts: 5,
        trained: false,
        trained_epochs: 0,
        paused: None,
        ..Default::default()
    }];
    s.shell.active_voice = Some("my-voice".into());
    s.train = TrainState::default();
    s.train.last_voice = Some("my-voice".into());
    s.train.last_screen = Some(Screen::Train);
    s.train.summary = Some((
        "my-voice".into(),
        Summary {
            total_minutes: 6.4,
            parts: 5,
            level: "trainable".into(),
            message: "Good amount of audio. Training will give a clearly better match than a quick voice.".into(),
            recommended_epochs: 300,
        },
    ));
    s.train.epochs = 300;
    s.train.voice_id = Some("my-voice".into());
    s.onboarding.device = Some(crate::ui::onboarding::DeviceInfo {
        backend: Some("cuda".into()),
        name: Some("NVIDIA GeForce RTX 4070".into()),
        vram_gb: Some(12.0),
        version: None,
        vendor: None,
        cpu_fallback: Vec::new(),
    });
}

fn scene_idle(s: &mut AppState) {
    base(s);
}
fn scene_in_line(s: &mut AppState) {
    turn::scene_queue(s);
    s.screen = Screen::Train;
}
fn scene_waiting(s: &mut AppState) {
    scene_in_line(s);
    s.shell.active_voice = Some("grandpa".into());
}
fn scene_custom(s: &mut AppState) {
    base(s);
    s.train.manual = true;
    s.train.epochs = 200;
}
fn scene_short(s: &mut AppState) {
    base(s);
    if let Some((_, x)) = &mut s.train.summary {
        x.total_minutes = 0.9;
        x.parts = 1;
        x.level = "zero_shot".into();
        x.message = "About a minute is enough for a quick voice, not for training.".into();
        x.recommended_epochs = 0;
    }
}
fn scene_no_voice(s: &mut AppState) {
    base(s);
    s.shell.voices.clear();
    s.shell.active_voice = None;
    s.train.last_voice = None;
    s.train.summary = None;
}
fn running(s: &mut AppState, stage: Stage, epoch: u32, pct: f32, eta: Option<f32>, elapsed: f32) {
    base(s);
    let t = &mut s.train;
    t.phase = Phase::Running;
    t.stage = stage;
    t.epoch = epoch;
    t.total_epochs = 300;
    t.pct = pct;
    t.eta_s = eta;
    t.elapsed_s = elapsed;
}
fn scene_preprocess(s: &mut AppState) {
    running(s, Stage::Preprocess, 0, 4.0, None, 35.0);
}
pub(super) fn scene_running(s: &mut AppState) {
    running(s, Stage::Train, 118, 41.0, Some(2010.0), 1380.0);
}
fn scene_cancel_confirm(s: &mut AppState) {
    scene_running(s);
    s.train.confirm_cancel = true;
}
fn scene_done(s: &mut AppState) {
    base(s);
    s.train.phase = Phase::Done { epochs: 300, elapsed_s: 3310.0 };
    s.train.pct = 100.0;
}
fn scene_error(s: &mut AppState) {
    base(s);
    s.train.phase =
        Phase::Failed("Training ran out of memory. Close other programs that use the GPU and try again.".into());
}

fn paused_at(s: &mut AppState, epoch: u32, interrupted: bool) {
    s.shell.voices[0].paused =
        Some(PausedTraining { epoch, total_epochs: 300, paused_at: Some("2026-11-11T17:42:10".into()), interrupted });
}
fn scene_pausing(s: &mut AppState) {
    scene_running(s);
    s.train.pausing = true;
    s.train.job = Some("job-4".into());
}
fn scene_paused(s: &mut AppState) {
    base(s);
    paused_at(s, 115, false);
    s.train.note = Some(Said::new(|| tf("train.paused_note", &[("epoch", &115), ("total", &300)])));
}
fn scene_discard_confirm(s: &mut AppState) {
    scene_paused(s);
    s.train.note = None;
    s.train.confirm_discard = true;
}
fn scene_interrupted(s: &mut AppState) {
    base(s);
    paused_at(s, 105, true);
}
fn scene_resuming(s: &mut AppState) {
    base(s);
    paused_at(s, 115, false);
    let t = &mut s.train;
    t.phase = Phase::Starting;
    t.resuming = true;
    t.stage = Stage::Train;
    t.epoch = 115;
    t.total_epochs = 300;
    t.pct = overall_pct(115, 300);
    t.elapsed_s = 6.0;
}
fn scene_close(s: &mut AppState) {
    scene_running(s);
    s.train.job = Some("job-4".into());
    s.train.close = CloseDialog::Ask;
}
fn scene_close_early(s: &mut AppState) {
    scene_preprocess(s);
    s.train.close = CloseDialog::Ask;
}
fn scene_close_pausing(s: &mut AppState) {
    scene_pausing(s);
    s.train.close = CloseDialog::Pausing;
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("train-pausing", scene_pausing),
        ("train-paused", scene_paused),
        ("train-discard", scene_discard_confirm),
        ("train-interrupted", scene_interrupted),
        ("train-resuming", scene_resuming),
        ("train-close", scene_close),
        ("train-close-early", scene_close_early),
        ("train-close-pausing", scene_close_pausing),
        ("train-idle", scene_idle),
        ("train-add-to-queue", scene_in_line),
        ("train-waiting", scene_waiting),
        ("train-custom", scene_custom),
        ("train-short", scene_short),
        ("train-novoice", scene_no_voice),
        ("train-preprocess", scene_preprocess),
        ("train-running", scene_running),
        ("train-cancel", scene_cancel_confirm),
        ("train-done", scene_done),
        ("train-error", scene_error),
    ]
}

#[cfg(test)]
pub(super) const ASKED: &[shell::Asked] = &[
    shell::Asked {
        what: "a training",
        ask: |s| s.train.phase = Phase::Running,
        asks: |s| is_training(s),
        waits: Some("modules.busy_training"),
    },
    shell::Asked {
        what: "the recordings",
        ask: |s| drop(s.train.pending.insert(7, Tag::Summary("a".into()))),
        asks: |s| !s.train.pending.is_empty(),
        waits: None,
    },
    shell::Asked {
        what: "a paused training deleted",
        ask: |s| drop(s.train.pending.insert(7, Tag::Discard("a".into()))),
        asks: |s| !s.train.pending.is_empty(),
        waits: Some("modules.busy_saving"),
    },
];

#[cfg(test)]
mod tests {
    use super::estimate;

    #[test]
    fn every_graphics_card_gets_the_cuda_estimate() {
        let cuda = estimate(Some("cuda"), 300);
        assert_eq!(estimate(Some("rocm"), 300), cuda);
        assert_eq!(estimate(Some("xpu"), 300), cuda);
        assert_eq!(estimate(None, 300), cuda);
        assert_ne!(estimate(Some("cpu"), 300), cuda);
        assert_ne!(estimate(Some("mps"), 300), cuda);
    }
}
