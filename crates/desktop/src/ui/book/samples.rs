use super::*;
use crate::ui::queue::jobs::{self, Maker, NewJob, Row};
use crate::ui::queue::{self, Kind, view::where_it_waits};
use crate::ui::speed::Rate;
use crate::ui::{design, lang, speak};
use serde::{Deserialize, Serialize};

const MAKE: &str = "voices.design";

/// Design now and then makes noise for a description; such a take is made again this many times before giving up.
pub(super) const UNCLEAR_TRIES: u8 = 3;

pub(in crate::ui) static MAKER: Maker = Maker {
    methods: &[MAKE],
    label: || t("book.mode_book"),
    begin,
    cancel,
    left,
    row: queue_row,
    asks: |_| None,
    pauses: None,
    not_again: |s, item| {
        let (path, role) = (source(item)?, role_of(item)?);
        of(s, path, role).map(|_| t("book.in_queue"))
    },
};

/// The sample that is being made, for whichever book.
pub(super) struct Run {
    pub req: u64,
    params: Value,
    pub tries: u8,
    started: f64,
    cancelling: bool,
}

/// A take that is being added to Your voices.
pub(super) struct Adopting {
    pub req: u64,
    item: u64,
    path: PathBuf,
    role: Role,
    /// What the take was asked for with.
    params: Value,
}

#[cfg(test)]
impl Run {
    pub fn demo(req: u64) -> Self {
        Run { req, params: json!({}), tries: 1, started: 0.0, cancelling: false }
    }
}

#[cfg(test)]
impl Adopting {
    pub fn demo(req: u64) -> Self {
        Adopting { req, item: 0, path: PathBuf::new(), role: Role::Men, params: json!({}) }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    role: String,
    /// The gender picked for the role, in place of the one the search or the role itself gives.
    gender: Option<String>,
    /// The voice is described by the search that was still to be made.
    after_search: bool,
    audio_s: f32,
}

fn notes(item: &queue::Item) -> std::sync::Arc<Notes> {
    item.job.as_ref().map(|job| job.about.read()).unwrap_or_default()
}

fn role_of(item: &queue::Item) -> Option<Role> {
    Role::from_id(&notes(item).role)
}

fn source(item: &queue::Item) -> Option<&Path> {
    item.job.as_ref()?.source.as_deref()
}

fn is_open(item: &queue::Item) -> bool {
    item.kind == Kind::Role && matches!(item.status, Status::Waiting | Status::Running)
}

fn of<'a>(s: &'a AppState, path: &Path, role: Role) -> Option<&'a queue::Item> {
    s.queue.items.iter().find(|i| is_open(i) && source(i) == Some(path) && role_of(i) == Some(role))
}

fn of_draft(s: &AppState, role: Role) -> Option<&queue::Item> {
    of(s, &s.book.draft.as_ref()?.file.path, role)
}

/// The role's sample is being made, or added to Your voices.
pub(super) fn making(s: &AppState, role: Role) -> bool {
    of_draft(s, role).is_some_and(|i| i.status == Status::Running) || adopting(s, role).is_some()
}

fn adopting(s: &AppState, role: Role) -> Option<&Adopting> {
    let path = s.book.draft.as_ref()?.file.path.as_path();
    s.book.adopting.iter().find(|a| a.path == path && a.role == role)
}

/// The item that brings the role another voice before anything that is added now is made.
pub(super) fn item(s: &AppState, role: Role) -> Option<u64> {
    of_draft(s, role).map(|i| i.id).or_else(|| adopting(s, role).map(|a| a.item))
}

pub(super) fn coming(s: &AppState, role: Role) -> bool {
    item(s, role).is_some()
}

/// The first of the voices the book needs whose turn is still to come.
pub(super) fn first_awaited(s: &AppState, book: &queue::books::Book) -> Option<u64> {
    let path = book.source.as_deref()?;
    let waits = |(id, awaited): (&String, &queue::books::Awaited)| {
        let role = Role::from_id(id).filter(|role| picked(s, path, *role).is_none())?;
        of(s, path, role).map(|i| i.id).filter(|id| *id == awaited.item)
    };
    book.awaits.iter().find_map(waits)
}

fn description(found: Option<&BookCast>, role: Role, gender: Option<&str>) -> String {
    // Chapters without dialogue bring no suggested voices: plain ones for each role then.
    let plain = CastVoices {
        narrator: "male, middle-aged, low pitch".into(),
        men: "male, young adult, moderate pitch".into(),
        women: "female, young adult, moderate pitch".into(),
    };
    let voices = found.and_then(|c| c.voices.as_ref()).unwrap_or(&plain);
    with_gender(role.description(voices), gender)
}

/// The name of the speed that is measured for a model and a language.
fn speed_of(model: &str, lang: &str) -> String {
    format!("design {model} {lang}")
}

/// Makes a voice for the role now, or puts it in line.
pub(super) fn add(s: &mut AppState, role: Role) {
    if generate_blocker(s).is_some() || reading_locked(s) || coming(s, role) || !s.book.cast.imports.is_empty() {
        return;
    }
    let (Some(d), code) = (s.book.draft.as_ref(), book_language(s)) else { return };
    let Some(model) = role_designer(s, &code) else { return };
    let gender = s.book.cast.genders.iter().find(|(r, _)| *r == role).map(|(_, g)| g.clone());
    let words = sample_text(&code, d);
    let (path, title) = (d.file.path.clone(), book_title(d));
    let of_file = path.clone();
    let notes = Notes {
        role: role.id().into(),
        after_search: s.book.voices > 1 && search::of_draft(s).is_some(),
        audio_s: design::speech_seconds(&words),
        gender,
    };
    let params = json!({
        "model": model,
        "language": code,
        "text": words,
        "description": description(s.book.cast.found.as_ref(), role, notes.gender.as_deref()),
        // HolosTTS's reading goes through the zero-shot converter, which gave the sample a foreign accent.
        "exact_stress": false,
    });
    let ended =
        |i: &queue::Item| i.kind == Kind::Role && !is_open(i) && source(i) == Some(&path) && role_of(i) == Some(role);
    drop_ended(s, ended);
    let new = NewJob {
        kind: Kind::Role,
        title,
        voice_id: String::new(),
        voice: String::new(),
        preset: speed_of(&model, &code),
        lang: code,
        method: MAKE,
        params,
        source: Some(path),
        about: json!(notes),
        chapters: None,
    };
    s.book.cast.picked.retain(|r| *r != role);
    let id = jobs::add(s, new);
    s.queue.await_instead(&of_file, role.id(), id);
}

/// The voice of a sample that is made again replaces one the user picked before.
pub(in crate::ui) fn asked_again(s: &mut AppState, id: u64) {
    let Some(item) = s.queue.get(id).filter(|i| i.kind == Kind::Role).cloned() else { return };
    if let (Some(path), Some(role)) = (source(&item), role_of(&item)) {
        change_cast(s, path, |c| c.picked.retain(|r| *r != role));
    }
}

fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    let (Some(path), Some(role)) = (source(item).filter(|path| has_draft(s, path)), role_of(item)) else {
        jobs::fail(s, item.id, t("queue.book_text_gone"));
        return false;
    };
    let mut params = item.params.clone();
    let asked = params["model"].as_str().unwrap_or_default();
    if !(speak::usable(s, asked) && crate::ui::setuprun::has(s, asked)) {
        let Some(model) = role_designer(s, &item.lang) else {
            jobs::fail(s, item.id, t("book.gen_no_designer"));
            return false;
        };
        params["model"] = json!(model);
    }
    let notes = notes(item);
    if notes.after_search {
        if let Some(search) = search::waits(s, path) {
            s.queue.make_next(search);
            return false;
        }
        let found = with_cast(s, path, |c| c.found.clone()).flatten();
        params["description"] = json!(description(found.as_ref(), role, notes.gender.as_deref()));
    }
    let Some(req) = shell::request(s, MAKE, params.clone()) else { return false };
    s.book.sampling = Some(Run { req, params, tries: 1, started: shell::clock_now(s), cancelling: false });
    true
}

fn cancel(s: &mut AppState) {
    if s.book.sampling.as_ref().is_some_and(|run| !run.cancelling)
        && shell::request(s, "voices.design_cancel", json!({})).is_some()
        && let Some(run) = &mut s.book.sampling
    {
        run.cancelling = true;
    }
}

fn running(s: &AppState) -> Option<queue::Item> {
    s.queue.running().and_then(|id| s.queue.get(id)).filter(|i| i.kind == Kind::Role).cloned()
}

pub(super) fn answered(s: &mut AppState, result: &Result<Value, protocol::EngineError>) {
    let (Some(run), Some(item)) = (s.book.sampling.take(), running(s)) else { return };
    let take = match result {
        Ok(take) => take,
        Err(_) if run.cancelling => return s.queue.stopped(item.id),
        Err(e) => {
            jobs::not_made(s, item.id, e, friendly(e));
            return;
        }
    };
    if take["clear"] == false {
        if run.cancelling {
            return s.queue.stopped(item.id);
        }
        if run.tries >= UNCLEAR_TRIES {
            return jobs::fail(s, item.id, t("book.noise"));
        }
        match shell::request(s, MAKE, run.params.clone()) {
            Some(req) => s.book.sampling = Some(Run { req, tries: run.tries + 1, ..run }),
            None => s.queue.interrupted(item.id, t("queue.engine_stopped")),
        }
        return;
    }
    let elapsed_s = (shell::clock_now(s) - run.started) as f32;
    let made = jobs::Made {
        path: take["path"].as_str().map(PathBuf::from),
        duration_s: take["duration_s"].as_f64().unwrap_or_default() as f32,
        elapsed_s,
        personal: take["licence"].as_str().is_none(),
        ..Default::default()
    };
    let audio_s = notes(&item).audio_s;
    if run.tries == 1 && audio_s > 0.0 {
        let model = run.params["model"].as_str().unwrap_or_default();
        note_speed(s, speed_of(model, &item.lang), elapsed_s / audio_s);
    }
    s.queue.job_done(item.id, made);
    design::list_takes(s);
    if let (Some(path), Some(role)) = (source(&item), role_of(&item)) {
        if picked(s, path, role).is_none() {
            change_cast(s, path, |c| {
                c.samples.retain(|(r, _)| *r != role);
                c.samples.push((role, take.clone()));
            });
        }
        adopt(s, &item, path, role, take, run.params);
    }
}

/// The voice the user picked for the role after its last sample was asked for, unless it was deleted since.
pub(super) fn picked(s: &AppState, path: &Path, role: Role) -> Option<String> {
    let picked = with_cast(s, path, |c| c.voice(role).filter(|_| c.picked.contains(&role)).map(str::to_owned));
    picked.flatten().filter(|id| s.shell.voices.iter().any(|v| v.id == *id))
}

/// Adds a sample to Your voices, named after the book and the role; the book's voice for the role, if it has one, is
/// made anew instead, unless the user picked that one.
fn adopt(s: &mut AppState, item: &queue::Item, path: &Path, role: Role, take: &Value, asked: Value) {
    let title = item.text.as_str();
    let Some(mut params) = import_params(title, &item.lang, role, take) else {
        return not_saved(s, item.id, asked, t("book.no_new_voice"));
    };
    let its = |v: &&VoiceInfo| v.book.as_deref() == Some(title) && v.book_role.as_deref() == Some(role.id());
    let kept = picked(s, path, role);
    if let Some(old) = s.shell.voices.iter().rev().filter(|v| Some(&v.id) != kept.as_ref()).find(its) {
        params["into"] = json!(old.id);
    }
    if let Some(req) = shell::request(s, "voices.import", params) {
        s.book.adopting.push(Adopting { req, item: item.id, path: path.to_path_buf(), role, params: asked });
    } else {
        not_saved(s, item.id, asked, t("book.no_new_voice"));
    }
}

/// True when the answer was for a take that is added to Your voices.
pub(super) fn adopted(s: &mut AppState, id: u64, result: &Result<Value, protocol::EngineError>) -> bool {
    let Some(at) = s.book.adopting.iter().position(|a| a.req == id) else { return false };
    let Adopting { item, path, role, params, .. } = s.book.adopting.remove(at);
    match result.as_ref().map(|v| v.get("voice").and_then(VoiceInfo::from_json)) {
        Ok(Some(info)) => {
            let voice = info.id.clone();
            s.queue.voice_made(item, &voice);
            match s.shell.voices.iter_mut().find(|v| v.id == voice) {
                Some(v) => *v = info,
                None => s.shell.voices.push(info),
            }
            shell::refresh_voices(s);
            if picked(s, &path, role).is_some() {
                return true;
            }
            // The clip is replaced in place: the player would resume the old one at the same path.
            if s.book.draft.as_ref().is_some_and(|d| d.file.path == path)
                && let Some(clip) = role_audio(s, role)
            {
                playbar::stop_path(s, &[clip.as_path()]);
            }
            change_cast(s, &path, |c| c.set_voice(role, &voice));
        }
        Ok(None) => not_saved(s, item, params, t("book.no_new_voice")),
        Err(e) => not_saved(s, item, params, friendly(e)),
    }
    true
}

/// The take exists, but the books that wait for its voice have nothing to be read with.
fn not_saved(s: &mut AppState, item: u64, params: Value, why: String) {
    s.queue.job_lost(item, params, why.clone());
    shell::toast(s, Tone::Danger, why);
}

pub(super) fn engine_gone(s: &mut AppState) {
    for lost in std::mem::take(&mut s.book.adopting) {
        s.queue.job_lost(lost.item, lost.params, t("book.no_new_voice"));
    }
    let cancelling = s.book.sampling.take().is_some_and(|run| run.cancelling);
    if let Some(item) = running(s) {
        if cancelling {
            s.queue.stopped(item.id);
        } else {
            s.queue.interrupted(item.id, t("queue.engine_stopped"));
        }
    }
}

fn left(s: &AppState, item: &queue::Item) -> (Option<Rate>, f32) {
    (rate_of(s, &item.preset), notes(item).audio_s)
}

fn queue_row(s: &AppState, p: Palette, item: &queue::Item) -> Row {
    let cancelling = s.book.sampling.as_ref().is_some_and(|run| run.cancelling);
    let state = match item.status {
        Status::Running if cancelling => Some(t("book.find_cancelling")),
        Status::Running => Some(t("book.generating")),
        Status::Stopped => Some(t("queue.stopped")),
        Status::Done => item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &fmt_len(e))])),
        Status::Failed => item.error.clone(),
        Status::Waiting | Status::Paused => None,
    };
    let what = role_of(item).map(|role| tf("book.play_new_voice", &[("role", &role.name())]));
    let lang = (item.status != Status::Failed).then(|| lang::name(&item.lang));
    Row {
        said: what.into_iter().chain(state).chain(lang).collect::<Vec<_>>().join(" · "),
        part: None,
        play: None,
        buttons: open_button(p, item).into_iter().collect(),
    }
}

pub(super) fn button_text(s: &AppState, making: bool) -> String {
    match making {
        true => t("book.generating"),
        false if queue::waits_turn(s) && !reading_locked(s) => t("speak.add_to_queue"),
        false => t("book.generate"),
    }
}

/// In place of the role's Generate, while its sample waits.
pub(super) fn take_back(s: &AppState, p: Palette, role: Role) -> Option<El> {
    let id = of_draft(s, role).filter(|i| i.status == Status::Waiting)?.id;
    let remove = Button::new(t("queue.remove")).ghost().small().key(format!("book-role-unqueue-{}", role.id()));
    Some(remove.help(where_it_waits(s, id)).on_press(move |s: &mut AppState| s.queue.remove(id)).build(p))
}

/// Under the roles: where the sample of this one waits.
pub(super) fn waits_line(s: &AppState, p: Palette, role: Role) -> Option<El> {
    let id = of_draft(s, role).filter(|i| i.status == Status::Waiting)?.id;
    let said = format!("{}: {}", role.name(), where_it_waits(s, id));
    Some(text(said).key(format!("book-role-waits-{}", role.id())).font(ty::CAPTION).color(p.text_dim).wrap())
}

#[cfg(test)]
mod tests;
