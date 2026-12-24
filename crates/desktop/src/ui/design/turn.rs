use super::*;
use crate::ui::book::{self, fmt_len};
use crate::ui::components::icon_button;
use crate::ui::queue::jobs::{self, Maker, NewJob, Row};
use crate::ui::queue::{self, Kind, Status};
use crate::ui::shell::EngineStatus;
use crate::ui::speed::Rate;
use crate::ui::{setuprun, speak};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MAKE: &str = "voices.design";

pub(in crate::ui) static MAKER: Maker = Maker {
    methods: &[MAKE],
    label: || t("tab.design"),
    begin,
    cancel: super::cancel,
    left,
    row: queue_row,
    asks: |_| None,
    pauses: None,
    not_again: |_, _| None,
};

/// What the tab notes on its item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    /// The length of the text, spoken.
    audio_s: f32,
    /// The take that was made.
    take: Option<String>,
}

fn notes(item: &queue::Item) -> Arc<Notes> {
    item.job.as_ref().map(|job| job.about.read()).unwrap_or_default()
}

fn new_job(params: Value) -> NewJob {
    let text = |key: &str| params[key].as_str().unwrap_or_default().to_owned();
    let (model, lang) = (text("model"), text("language"));
    NewJob {
        kind: Kind::Design,
        title: said(&text("description")),
        voice_id: String::new(),
        voice: String::new(),
        preset: format!("design {model} {lang}"),
        lang,
        method: MAKE,
        about: json!(Notes { audio_s: speech_seconds(&text("text")), take: None }),
        chapters: None,
        params,
        source: None,
    }
}

/// Makes a take now, or puts it in line.
pub(super) fn add(s: &mut AppState, params: Value) {
    s.design.error = None;
    jobs::add(s, new_job(params));
}

/// Why the take cannot be made now, in the words of the tab.
fn cannot_make(s: &AppState, item: &queue::Item) -> Option<String> {
    let model = item.params["model"].as_str().unwrap_or_default();
    let stress = item.params["exact_stress"] == true;
    let own = s.shell.speech_models.iter().find(|m| m.id == model);
    let reader = if stress { Some(HOLOS) } else { own.and_then(|m| m.design_with.get(&item.lang)).map(String::as_str) };
    let refused = licence::personal_only(s, Item::Model(model))
        .or_else(|| stress.then(|| licence::personal_only(s, Item::Model("holos"))).flatten());
    let missing = [Some(model), reader].into_iter().flatten().find(|id| !setuprun::has(s, id));
    refused.or_else(|| missing.map(|id| tf("setup.card_missing_title", &[("name", &reader_name(id))])))
}

fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    if let Some(why) = cannot_make(s, item) {
        s.design.error = Some(why.clone());
        jobs::fail(s, item.id, why);
        return false;
    }
    let Some(req) = shell::request(s, MAKE, item.params.clone()) else { return false };
    (s.design.pending, s.design.cancelling, s.design.started) = (Some(req), false, shell::clock_now(s));
    s.design.error = None;
    true
}

/// The engine answered. A take is not lost, whatever became of its row.
pub(super) fn answered(s: &mut AppState, result: Result<Take, (crate::engine::protocol::EngineError, String)>) {
    let running = s.queue.running().and_then(|id| s.queue.get(id)).filter(|i| i.kind == Kind::Design).cloned();
    match result {
        Ok(clip) => {
            if let Some(item) = running {
                let elapsed_s = (s.shell.now - s.design.started) as f32;
                let mut notes = Notes::clone(&notes(&item));
                if notes.audio_s > 0.0 {
                    book::note_speed(s, item.preset.clone(), elapsed_s / notes.audio_s);
                }
                notes.take = Some(clip.id.clone());
                s.queue.note_job(item.id, json!(notes));
                let made = jobs::Made {
                    path: Some(clip.path.clone()),
                    duration_s: clip.duration,
                    elapsed_s,
                    personal: clip.personal,
                    ..Default::default()
                };
                s.queue.job_done(item.id, made);
            }
            took(s, clip);
        }
        Err((e, why)) => match running {
            Some(item) if s.design.cancelling => s.queue.stopped(item.id),
            Some(item) if jobs::not_made(s, item.id, &e, why.clone()) => s.design.error = Some(why),
            Some(_) => {}
            None if e.code == "cancelled" => {}
            None => s.design.error = Some(why),
        },
    }
}

/// Newest first; it plays by itself only where the user waits for it.
fn took(s: &mut AppState, clip: Take) {
    s.design.loaded = Some(clip.model.clone());
    let id = clip.id.clone();
    s.design.takes.retain(|x| x.id != id);
    s.design.takes.insert(0, clip);
    if s.design.takes.len() > KEPT_TAKES {
        super::list_takes(s);
    }
    let plays = s.playbar.now.as_ref().is_some_and(|n| n.status == playbar::Status::Playing);
    if s.settings.autoplay && s.screen == crate::state::Screen::Design && !plays {
        play(s, &id);
    }
}

pub(super) fn engine_gone(s: &mut AppState) {
    let cancelling = std::mem::take(&mut s.design.cancelling);
    if s.design.pending.take().is_none() {
        return;
    }
    if let Some(id) = s.queue.running() {
        jobs::end(s, id, |q| if cancelling { q.stopped(id) } else { q.interrupted(id, t("queue.engine_stopped")) });
    }
}

fn left(s: &AppState, item: &queue::Item) -> (Option<Rate>, f32) {
    let (rate, audio_s) = (book::rate_of(s, &item.preset), notes(item).audio_s);
    let made = match rate {
        Some(Rate::Measured(rate)) if item.status == Status::Running => (s.shell.now - s.design.started) as f32 / rate,
        _ => 0.0,
    };
    (rate, (audio_s - made).max(0.0))
}

fn model_name(s: &AppState, item: &queue::Item) -> String {
    let id = item.params["model"].as_str().unwrap_or_default();
    s.shell.speech_models.iter().find(|m| m.id == id).map_or_else(|| part_name(id), |m| m.name.clone())
}

/// What is said of the take that is being made.
fn making(s: &AppState, item: &queue::Item) -> String {
    let model = item.params["model"].as_str().unwrap_or_default();
    if s.design.cancelling {
        t("design.cancelling")
    } else if model == "omnivoice" || s.design.loaded.as_deref() == Some(model) {
        t("design.generating")
    } else {
        tf("design.generating_loading", &[("model", &part_name(model))])
    }
}

fn made(s: &AppState, item: &queue::Item) -> Option<Take> {
    notes(item).take.as_deref().and_then(|id| take(s, id))
}

fn says(s: &AppState, item: &queue::Item) -> String {
    let listed = s.design.listing.is_none() && matches!(s.shell.engine, EngineStatus::Ready { .. });
    let mut parts = match item.status {
        Status::Failed => item.error.clone().into_iter().collect(),
        Status::Done if listed && made(s, item).is_none() => vec![t("queue.take_deleted"), lang::name(&item.lang)],
        Status::Done => {
            let took = item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &fmt_len(e))]));
            std::iter::once(speak::fmt_time(item.duration_s)).chain(took).chain([lang::name(&item.lang)]).collect()
        }
        _ => {
            let state = match item.status {
                Status::Running => making(s, item),
                Status::Stopped => t("queue.stopped"),
                _ => String::new(),
            };
            vec![state, model_name(s, item), lang::name(&item.lang)]
        }
    };
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

fn queue_row(s: &AppState, p: Palette, item: &queue::Item) -> Row {
    let play = made(s, item).as_ref().map(|clip| {
        let (on, id) = (playing(s, clip), clip.id.clone());
        let label = if on { t("design.pause") } else { t("design.play") };
        crate::ui::components::play_button(p, format!("queue-play-{}", item.id), label, on, move |s| play(s, &id))
    });
    let open = icon_button(p, &format!("queue-design-{}", item.id), &ICON, &t("queue.open_in_design"), |s| {
        shell::set_screen(s, crate::state::Screen::Design);
    });
    Row { said: says(s, item), part: None, play, buttons: vec![open] }
}

/// The takes that are being made or wait, under the button that adds them.
pub(super) fn open_takes(s: &AppState, p: &Palette) -> Option<El> {
    let open = |i: &&queue::Item| i.kind == Kind::Design && matches!(i.status, Status::Waiting | Status::Running);
    let rows: Vec<El> = s.queue.items.iter().filter(open).map(|item| open_take(s, p, item)).collect();
    (!rows.is_empty()).then(|| col().key("design-queue").w_full().gap(10.0).children(rows))
}

fn open_take(s: &AppState, p: &Palette, item: &queue::Item) -> El {
    let id = item.id;
    let (said, end) = if item.status == Status::Running {
        let cancel = Button::new(if s.design.cancelling { t("design.cancelling") } else { t("design.cancel") })
            .small()
            .icon(&icons::CLOSE)
            .key("design-cancel")
            .help(t("design.cancel_help"))
            .disabled(s.design.cancelling)
            .on_press(super::cancel);
        (making(s, item), cancel)
    } else {
        let remove = Button::new(t("queue.remove"))
            .ghost()
            .small()
            .key(format!("design-unqueue-{id}"))
            .on_press(move |s: &mut AppState| s.queue.remove(id));
        (queue::view::where_it_waits(s, id), remove)
    };
    row()
        .key(format!("design-open-{id}"))
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(item.text.clone()).font(ty::LABEL).color(p.text).truncate())
                .child(text(said).key("design-open-said").font(ty::CAPTION).color(p.text_dim).wrap()),
        )
        .child(end.build(*p))
}

fn demo(s: &mut AppState) -> Option<u64> {
    let params = request(s)?;
    Some(s.queue.add_job(new_job(params), 0.0))
}

/// The take of the form is being made.
pub(super) fn demo_making(s: &mut AppState) {
    if let Some(id) = demo(s) {
        s.queue.started(id);
        s.design.pending = Some(1);
    }
}

pub(super) fn scene_making(s: &mut AppState) {
    super::scene_takes(s);
    demo_making(s);
    s.design.picks = [2, 3, 0, 0, 0];
    demo(s);
}

/// Another take waits for a text, and one more can be added.
pub(super) fn scene_waits(s: &mut AppState) {
    super::scene_ukrainian(s);
    demo(s);
    queue::view::demo_text(s);
    s.queue.items.rotate_right(1);
    let text = s.queue.items[0].id;
    s.queue.started(text);
    speak::demo_part(s, text, 2, 6);
}

/// A take that is made and one that waits.
pub(in crate::ui) fn demo_queue(s: &mut AppState) {
    models(s, &["omnivoice", "voxcpm", "zonos", "dots"]);
    let clip = demo_take(4, "omnivoice", "uk", "male, elderly, low pitch", true);
    s.design.picks = [1, 5, 2, 0, 0];
    if let Some(id) = demo(s) {
        s.queue.started(id);
        s.queue.note_job(id, json!(Notes { audio_s: 5.0, take: Some(clip.id.clone()) }));
        let made = jobs::Made { path: Some(clip.path.clone()), duration_s: 5.8, elapsed_s: 9.0, ..Default::default() };
        s.queue.job_done(id, made);
    }
    s.design.takes.insert(0, clip);
    s.design.picks = [2, 3, 0, 0, 0];
    demo(s);
}

#[cfg(test)]
mod tests;
