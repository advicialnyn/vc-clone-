use super::*;
use crate::ui::components::Button;
use crate::ui::licence::{self, Item};
use crate::ui::queue::jobs::{self, Maker, NewJob, Pauses, Question, Row};
use crate::ui::queue::{self, Kind, Status};
use crate::ui::speed::Rate;
use crate::ui::{book, history};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const START: &str = "train.start";
const RESUME: &str = "train.resume";
const LIST_TRIES: u8 = 3;

pub(in crate::ui) static MAKER: Maker = Maker {
    methods: &[START, RESUME],
    label: || t("tab.train"),
    begin,
    cancel: super::cancel,
    left,
    row,
    asks,
    pauses: Some(Pauses {
        method: RESUME,
        can_pause,
        pausing: |s| s.train.pausing,
        pause: super::pause,
        blocked,
        discard: |s, item| super::discard(s, &item.voice_id),
    }),
    not_again,
};

/// What the tab notes on its item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    epochs: u32,
    /// The epoch of the checkpoint it goes on from.
    epoch: u32,
    interrupted: bool,
    /// When the voice had been trained, as this training was added.
    trained_at: Option<String>,
}

fn notes(item: &queue::Item) -> Arc<Notes> {
    item.job.as_ref().map(|job| job.about.read()).unwrap_or_default()
}

fn note(s: &mut AppState, id: u64, change: impl FnOnce(&mut Notes)) {
    let Some(mut notes) = s.queue.get(id).map(|item| Notes::clone(&notes(item))) else { return };
    change(&mut notes);
    s.queue.note_job(id, json!(notes));
}

fn is_open(item: &queue::Item) -> bool {
    matches!(item.status, Status::Waiting | Status::Running | Status::Paused) && !item.is_interrupted()
}

/// The voice's training that waits, runs or is paused.
pub(super) fn of_voice<'a>(s: &'a AppState, voice: &str) -> Option<&'a queue::Item> {
    s.queue.items.iter().find(|i| i.kind == Kind::Train && i.voice_id == voice && is_open(i))
}

fn gave_up(i: &queue::Item, voice: &str) -> bool {
    let ended = matches!(i.status, Status::Failed | Status::Stopped) || i.is_interrupted();
    i.kind == Kind::Train && i.voice_id == voice && ended
}

/// A voice has one row: its next training takes the place of those that failed, were stopped or interrupted.
fn drop_old(s: &mut AppState, voice: &str, but: Option<u64>) {
    let old = |i: &&queue::Item| Some(i.id) != but && gave_up(i, voice);
    let old: Vec<u64> = s.queue.items.iter().filter(old).map(|i| i.id).collect();
    for id in old {
        s.queue.remove(id);
    }
}

fn voice_of<'a>(s: &'a AppState, item: &queue::Item) -> Option<&'a shell::VoiceInfo> {
    s.shell.voices.iter().find(|v| v.id == item.voice_id)
}

fn trained_since(s: &AppState, item: &queue::Item) -> bool {
    voice_of(s, item).is_some_and(|v| v.trained && v.trained_at != notes(item).trained_at)
}

fn not_again(s: &AppState, item: &queue::Item) -> Option<String> {
    if !shell::voices_listed(s) {
        return Some(t("train.voices_not_listed"));
    }
    if of_voice(s, &item.voice_id).is_some() {
        return Some(t("train.again_open"));
    }
    voice_of(s, item).filter(|v| v.trained).map(|_| t("train.again_trained"))
}

/// The epoch and the total of a training that goes on at its turn, of any voice without `voice`.
pub(super) fn waits_to_go_on(s: &AppState, voice: Option<&str>) -> Option<(u32, u32)> {
    let its = |i: &&queue::Item| {
        i.kind == Kind::Train && i.status == Status::Waiting && i.goes_on() && voice.is_none_or(|v| v == i.voice_id)
    };
    s.queue.items.iter().find(its).map(notes).map(|notes| (notes.epoch, notes.epochs))
}

/// The training or the book at the head of the queue does not start before the voices are known.
pub(in crate::ui) fn no_voices(s: &AppState) -> Option<String> {
    let first = s.queue.first_waiting().and_then(|id| s.queue.get(id))?;
    let needs = first.kind == Kind::Train || book::turn::needs_voices(first);
    (needs && !shell::voices_listed(s)).then(|| t("train.voices_not_listed"))
}

/// The paused training of a voice, also before the engine has listed the voices again.
pub(super) fn paused_of(s: &AppState, v: &shell::VoiceInfo) -> Option<PausedTraining> {
    match of_voice(s, &v.id) {
        Some(item) if item.status == Status::Paused => {
            let notes = notes(item);
            let noted = PausedTraining {
                epoch: notes.epoch,
                total_epochs: notes.epochs,
                interrupted: notes.interrupted,
                ..Default::default()
            };
            Some(v.paused.clone().unwrap_or(noted))
        }
        Some(_) => None,
        None => v.paused.clone(),
    }
}

fn new_job(v: &shell::VoiceInfo, notes: &Notes) -> NewJob {
    NewJob {
        kind: Kind::Train,
        title: v.name.clone(),
        voice_id: v.id.clone(),
        voice: v.name.clone(),
        lang: String::new(),
        preset: String::new(),
        method: START,
        params: json!({ "voice_id": v.id, "epochs": notes.epochs }),
        source: None,
        about: json!(Notes { trained_at: v.trained_at.clone(), ..notes.clone() }),
        chapters: None,
    }
}

/// Trains the active voice now, or puts its training in line.
pub(super) fn add(s: &mut AppState) {
    if licence::asks_origin_of_active(s) {
        return;
    }
    let Some(v) = voices::active_voice_info(s).filter(|v| of_voice(s, &v.id).is_none()) else { return };
    let new = new_job(v, &Notes { epochs: shown_epochs(s), ..Default::default() });
    let voice = v.id.clone();
    if !is_training(s) {
        s.train.phase = Phase::Idle;
        s.train.voice_id = Some(voice.clone());
    }
    s.train.note = None;
    drop_old(s, &voice, None);
    jobs::add(s, new);
}

fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    let id = item.id;
    if shell::voices_loading(s) {
        return false;
    }
    if !shell::voices_listed(s) {
        if s.train.list_tries < LIST_TRIES {
            s.train.list_tries += 1;
            shell::refresh_voices(s);
        } else {
            s.train.list_tries = 0;
            jobs::fail(s, id, t("train.voices_failed"));
        }
        return false;
    }
    s.train.list_tries = 0;
    drop_old(s, &item.voice_id, Some(id));
    let Some(v) = s.shell.voices.iter().find(|v| v.id == item.voice_id).cloned() else {
        jobs::fail(s, id, tf("train.voice_gone", &[("voice", &item.voice)]));
        return false;
    };
    if let Some(why) = refused(s, &v) {
        show_failure(s, &v.id, why.clone());
        jobs::fail(s, id, why);
        return false;
    }
    let goes_on = item.goes_on() && v.paused.is_some();
    if let Some(saved) = v.paused.as_ref().filter(|_| !goes_on) {
        pause_item(s, id, saved);
        return false;
    }
    if !goes_on && trained_since(s, item) {
        jobs::fail(s, id, t("train.again_trained"));
        return false;
    }
    let notes = notes(item);
    let (method, params) = if goes_on {
        (RESUME, json!({ "voice_id": v.id }))
    } else {
        (START, json!({ "voice_id": v.id, "epochs": notes.epochs }))
    };
    let Some(req) = shell::request(s, method, params.clone()) else { return false };
    s.queue.next_turn(id, method, params);
    s.train.pending.insert(req, Tag::Start);
    let epoch = if goes_on { v.paused.as_ref().map_or(notes.epoch, |p| p.epoch) } else { 0 };
    let total = v.paused.as_ref().map_or(notes.epochs, |p| p.total_epochs);
    run(s, id, &v.id, epoch, total, goes_on);
    true
}

/// The tab shows this training from now on.
fn run(s: &mut AppState, item: u64, voice: &str, epoch: u32, total: u32, resuming: bool) {
    let tr = &mut s.train;
    finish_run(tr, Phase::Starting);
    tr.item = Some(item);
    tr.voice_id = Some(voice.to_owned());
    (tr.stage, tr.pct) = if resuming { (Stage::Train, overall_pct(epoch, total)) } else { (Stage::Preprocess, 0.0) };
    (tr.epoch, tr.total_epochs) = (epoch, total);
    tr.elapsed_s = 0.0;
    tr.started = Some(Instant::now());
    tr.confirm_discard = false;
    tr.resuming = resuming;
    tr.note = None;
}

fn refused(s: &AppState, v: &shell::VoiceInfo) -> Option<String> {
    licence::personal_only(s, Item::Voice(v)).map(|_| t("licence.choose_voice"))
}

fn blocked(s: &AppState, item: &queue::Item) -> Option<String> {
    refused(s, s.shell.voices.iter().find(|v| v.id == item.voice_id)?)
}

fn show_failure(s: &mut AppState, voice: &str, why: String) {
    if !is_training(s) {
        s.train.voice_id = Some(voice.to_owned());
        finish_run(&mut s.train, Phase::Failed(why));
    }
}

fn pause_item(s: &mut AppState, id: u64, saved: &PausedTraining) {
    let Some(voice) = s.queue.get(id).map(|i| i.voice_id.clone()) else { return };
    note(s, id, |n| (n.epoch, n.epochs, n.interrupted) = (saved.epoch, saved.total_epochs, saved.interrupted));
    s.queue.job_paused(id, json!({ "voice_id": voice }));
}

/// Goes on with the voice's paused training: from its row, the tab and the top bar.
pub(super) fn resume(s: &mut AppState, voice: &str) {
    listed(s);
    let active = voices::active_voice(s) == Some(voice);
    if active && licence::asks_origin_of_active(s) {
        return;
    }
    s.train.confirm_discard = false;
    if let Some(id) = of_voice(s, voice).filter(|i| i.status == Status::Paused).map(|i| i.id) {
        jobs::resume(s, id);
    }
}

/// The checkpoint is gone: another turn begins the training anew.
fn starts_over(s: &mut AppState, id: u64) {
    let Some(item) = s.queue.get(id) else { return };
    let params = json!({ "voice_id": item.voice_id, "epochs": notes(item).epochs });
    s.queue.next_turn(id, START, params);
}

pub(super) fn stopped(s: &mut AppState) {
    if let Some(id) = s.train.item {
        starts_over(s, id);
        jobs::end(s, id, |q| q.stopped(id));
    }
}

pub(super) fn paused(s: &mut AppState, saved: &PausedTraining) {
    if let Some(id) = s.train.item.filter(|id| s.queue.running() == Some(*id)) {
        pause_item(s, id, saved);
    }
}

pub(super) fn done(s: &mut AppState, epochs: u32, elapsed_s: f32) {
    let Some(id) = s.train.item else { return };
    note(s, id, |notes| notes.epochs = epochs);
    jobs::end(s, id, |q| q.job_done(id, jobs::Made { elapsed_s, ..Default::default() }));
}

pub(super) fn failed(s: &mut AppState, why: String) {
    if let Some(id) = s.train.item.filter(|id| s.queue.running() == Some(*id)) {
        jobs::fail(s, id, why);
    }
}

pub(super) fn not_started(s: &mut AppState, e: &crate::engine::protocol::EngineError) {
    let item = s.train.item;
    if s.train.stopping {
        s.train.note = None;
    }
    if e.code == "paused" {
        finish_run(&mut s.train, Phase::Idle);
        if let Some(id) = item.filter(|id| s.queue.running() == Some(*id)) {
            s.queue.job_paused(id, json!({ "voice_id": s.train.voice_id }));
        }
        return shell::refresh_voices(s);
    }
    if s.train.stopping || e.code == "cancelled" {
        finish_run(&mut s.train, Phase::Idle);
        s.train.note = None;
        stopped(s);
        return shell::refresh_voices(s);
    }
    let why = errors::say_or(e, &t("train.start_failed"));
    let failed = item.is_none_or(|id| jobs::not_made(s, id, e, why.clone()));
    finish_run(&mut s.train, if failed { Phase::Failed(why) } else { Phase::Idle });
    if failed {
        shell::refresh_voices(s);
    }
}

/// The engine deleted the voice's paused training.
pub(super) fn discarded(s: &mut AppState, voice: &str) {
    if let Some(v) = s.shell.voices.iter_mut().find(|v| v.id == voice) {
        v.paused = None;
    }
    if let Some(id) = of_voice(s, voice).filter(|i| i.goes_on() && i.status != Status::Running).map(|i| i.id) {
        s.queue.remove(id);
    }
}

/// The app closes: a training that is being cancelled must not come back.
pub(super) fn closing(s: &mut AppState) {
    if s.train.stopping {
        stopped(s);
    }
}

/// The engine is gone. True when the training has not failed: it waits or is paused.
pub(super) fn engine_gone(s: &mut AppState) -> bool {
    let Some(id) = s.train.item else { return false };
    if s.train.stopping {
        s.train.note = None;
        stopped(s);
        return true;
    }
    jobs::end(s, id, |q| q.cut_off(id, t("queue.engine_stopped")));
    s.queue.get(id).is_some_and(is_open)
}

/// Another program trains a voice.
pub(super) fn heard(s: &mut AppState, ev: &crate::engine::protocol::Event) {
    let Some(voice) = ev.data["voice_id"].as_str().filter(|_| s.queue.running().is_none()) else { return };
    let Some(v) = s.shell.voices.iter().find(|v| v.id == voice).cloned() else {
        if !shell::voices_loading(s) {
            shell::refresh_voices(s);
        }
        return;
    };
    let total = ev.data["total_epochs"].as_u64().unwrap_or_default() as u32;
    let id = match of_voice(s, voice) {
        Some(item) => item.id,
        None => {
            drop_old(s, voice, None);
            s.queue.add_job(new_job(&v, &Notes::default()), history::now_unix())
        }
    };
    note(s, id, |notes| notes.epochs = total);
    s.queue.started(id);
    run(s, id, voice, 0, total, true);
    s.train.job = ev.job.clone();
}

/// The rows follow the checkpoints that the engine keeps, whoever paused a training or discarded one.
pub(in crate::ui) fn listed(s: &mut AppState) -> bool {
    let ready = matches!(s.shell.engine, shell::EngineStatus::Ready { .. });
    if !ready || shell::voices_loading(s) || !shell::voices_listed(s) || is_training(s) || saving(s) {
        return false;
    }
    let mut changed = false;
    let kept: Vec<shell::VoiceInfo> = s.shell.voices.iter().filter(|v| v.paused.is_some()).cloned().collect();
    for v in kept {
        let Some(saved) = &v.paused else { continue };
        let known = of_voice(s, &v.id).or_else(|| s.queue.items.iter().rfind(|i| gave_up(i, &v.id)));
        if known.is_some_and(|i| i.goes_on() && i.status == Status::Waiting) {
            continue;
        }
        let noted = known.map(notes).unwrap_or_default();
        let same =
            (noted.epoch, noted.epochs, noted.interrupted) == (saved.epoch, saved.total_epochs, saved.interrupted);
        if same && known.is_some_and(|i| i.status == Status::Paused) {
            continue;
        }
        let known = known.map(|i| i.id);
        let id = known.unwrap_or_else(|| s.queue.add_job(new_job(&v, &Notes::default()), history::now_unix()));
        pause_item(s, id, saved);
        drop_old(s, &v.id, None);
        changed = true;
    }
    let checkpoint = |i: &queue::Item| s.shell.voices.iter().any(|v| v.id == i.voice_id && v.paused.is_some());
    let its = |i: &&queue::Item| i.kind == Kind::Train && i.goes_on() && i.status != Status::Done && !checkpoint(i);
    let lost: Vec<u64> = s.queue.items.iter().filter(its).map(|i| i.id).collect();
    for id in lost {
        let open = s.queue.get(id).is_some_and(is_open);
        starts_over(s, id);
        changed = true;
        if !open {
            continue;
        }
        let gone = s.queue.get(id).filter(|i| !s.shell.voices.iter().any(|v| v.id == i.voice_id));
        match gone.map(|i| tf("train.voice_gone", &[("voice", &i.voice)])) {
            Some(why) => s.queue.failed(id, why),
            None => s.queue.stopped(id),
        }
    }
    changed
}

fn left(s: &AppState, item: &queue::Item) -> (Option<Rate>, f32) {
    let rate = s.train.epoch_s;
    let run = Some(&s.train).filter(|tr| tr.item == Some(item.id) && item.status == Status::Running);
    let epochs = match (run, run.and_then(|tr| tr.eta_s), rate) {
        (_, Some(eta), Some(rate)) => eta / rate,
        (Some(tr), ..) => tr.total_epochs.saturating_sub(tr.epoch) as f32,
        _ => {
            let notes = notes(item);
            notes.epochs.saturating_sub(if item.goes_on() { notes.epoch } else { 0 }) as f32
        }
    };
    (rate.map(Rate::Measured), epochs)
}

fn asks(item: &queue::Item) -> Option<Question> {
    if item.status == Status::Running {
        return Some(Question {
            said: t("train.stop_confirm"),
            yes: t("train.stop"),
            no: t("train.keep_training"),
            help: String::new(),
        });
    }
    let keeps = item.goes_on() && matches!(item.status, Status::Paused | Status::Waiting);
    keeps.then(|| Question {
        said: t("train.discard_confirm"),
        yes: t("train.discard"),
        no: t("train.keep_it"),
        help: t("train.remove_help"),
    })
}

fn row(s: &AppState, p: Palette, item: &queue::Item) -> Row {
    let notes = notes(item);
    let epochs = tn("train.epochs", u64::from(notes.epochs), &[]);
    let at = [("epoch", &notes.epoch as &dyn std::fmt::Display), ("total", &notes.epochs)];
    let run = Some(&s.train).filter(|tr| tr.item == Some(item.id) && item.status == Status::Running);
    let mut said = match item.status {
        Status::Running => match run {
            Some(tr) => running_said(s, tr),
            None => vec![epochs],
        },
        Status::Waiting if item.goes_on() => vec![tf("train.epoch_of", &at)],
        Status::Waiting => vec![epochs],
        Status::Paused if !item.goes_on() => vec![epochs],
        Status::Paused if notes.interrupted => vec![tf("voices.interrupted", &at)],
        Status::Paused => vec![tf("train.status_paused", &at)],
        Status::Done => {
            let took = item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &book::fmt_len(e))]));
            std::iter::once(epochs).chain(took).collect()
        }
        Status::Stopped => vec![t("queue.stopped"), epochs],
        Status::Failed => Vec::new(),
    };
    said.extend(item.error.clone());
    if gave_up(item, &item.voice_id) && trained_since(s, item) {
        let trained = t("train.again_trained");
        if item.error.as_ref() != Some(&trained) {
            said.push(trained);
        }
    }
    let voice = item.voice_id.clone();
    let there = item.status == Status::Done && s.shell.voices.iter().any(|v| v.id == voice);
    let speak = there.then(|| {
        Button::new(t("train.go_speak"))
            .small()
            .key(format!("queue-train-speak-{}", item.id))
            .on_press(move |s: &mut AppState| {
                voices::select(s, &voice);
                shell::set_screen(s, Screen::Speak);
            })
            .build(p)
    });
    Row {
        said: said.join(" · "), part: run.map(|tr| tr.pct / 100.0), play: None, buttons: speak.into_iter().collect()
    }
}

fn running_said(s: &AppState, tr: &TrainState) -> Vec<String> {
    if tr.stopping {
        return vec![t("train.cancelling")];
    }
    let learning = tr.stage == Stage::Train;
    let state = match status_line(s) {
        Some(line) if learning || tr.pausing || tr.phase == Phase::Starting => line,
        _ => tr.stage.title(),
    };
    let epoch = (learning && tr.total_epochs > 0)
        .then(|| tf("train.epoch_of", &[("epoch", &tr.epoch), ("total", &tr.total_epochs)]))
        .or_else(|| (tr.total_epochs > 0).then(|| tn("train.epochs", u64::from(tr.total_epochs), &[])));
    let left = tr.eta_s.filter(|_| !tr.pausing).map(|eta| tf("book.left", &[("len", &book::fmt_len(eta))]));
    std::iter::once(state).chain(epoch).chain(left).collect()
}

/// The tab for a voice whose training waits its turn.
pub(super) fn waiting_view(s: &AppState, p: &Palette, item: &queue::Item, name: &str) -> El {
    let (id, goes_on, notes) = (item.id, item.goes_on(), notes(item));
    let said = if goes_on {
        tf("train.waiting_resume", &[("name", &name), ("epoch", &notes.epoch), ("total", &notes.epochs)])
    } else {
        tf("train.waiting_body", &[("name", &name)])
    };
    let planned = (!goes_on).then(|| tn("train.epochs_planned", u64::from(notes.epochs), &[]));
    let end = if goes_on {
        kit::button(p, &t("train.pause"), BtnKind::Glass, true, move |s: &mut AppState| jobs::pause(s, id))
    } else {
        kit::button(p, &t("queue.remove"), BtnKind::Ghost, true, move |s: &mut AppState| s.queue.remove(id))
    };
    kit::panel(p)
        .items_center()
        .gap(14.0)
        .child(
            el().size(56.0, 56.0)
                .radius(radius::CARD)
                .center()
                .fill(p.accent.alpha(0.18))
                .border(1.0, p.accent.alpha(0.5))
                .child(icon_el(&queue::view::ICON, 26.0, p.accent)),
        )
        .child(text(t("train.waiting_title")).font(ty::DISPLAY).color(p.text))
        .child(text(said).font(ty::BODY).color(p.text_dim).wrap())
        .children(planned.map(|said| text(said).font(ty::CAPTION).color(p.text_faint)))
        .children(queue::view::why_it_waits(s).map(|why| text(why).font(ty::CAPTION).color(p.warn).wrap()))
        .child(rune::row().gap(10.0).center_y().justify_center().child(queue_button(p)).child(end))
}

pub(super) fn queue_button(p: &Palette) -> El {
    kit::button(p, &t("train.open_queue"), BtnKind::Glass, true, |s: &mut AppState| shell::set_screen(s, Screen::Queue))
}

/// A training in every state, before a text; the picked voice has none.
pub(in crate::ui) fn scene_queue(s: &mut AppState) {
    scene_running(s);
    let names = [("sage", "Sage"), ("river", "River"), ("grandpa", "Grandpa"), ("anna", "Anna")];
    let first = s.shell.voices[0].clone();
    let voice = |(id, name): (&str, &str)| shell::VoiceInfo { id: id.into(), name: name.into(), ..first.clone() };
    s.shell.voices.extend(names.map(voice));
    let mut ids = Vec::new();
    for v in s.shell.voices.clone().iter().skip(1) {
        ids.push(s.queue.add_job(new_job(v, &Notes { epochs: 300, ..Default::default() }), 0.0));
    }
    s.queue.job_done(ids[0], jobs::Made { elapsed_s: 3310.0, ..Default::default() });
    let saved = PausedTraining { epoch: 115, total_epochs: 300, ..Default::default() };
    s.shell.voices[2].paused = Some(saved.clone());
    pause_item(s, ids[1], &saved);
    s.queue.started(ids[3]);
    s.train.item = Some(ids[3]);
    s.train.voice_id = Some("anna".into());
    s.train.job = Some("job-4".into());
    queue::view::demo_text(s);
}

#[cfg(test)]
mod tests;
