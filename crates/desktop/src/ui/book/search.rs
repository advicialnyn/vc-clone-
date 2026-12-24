use super::*;
use crate::ui::queue::jobs::{self, Maker, NewJob, Row};
use crate::ui::queue::{self, Kind, view::where_it_waits};
use crate::ui::speed::Rate;
use crate::ui::{history, lang, setuprun};
use serde::{Deserialize, Serialize};

const FIND: &str = "book.cast";

pub(in crate::ui) static MAKER: Maker = Maker {
    methods: &[FIND],
    label: || t("book.mode_book"),
    begin,
    cancel,
    left,
    row: queue_row,
    asks: |_| None,
    pauses: None,
    not_again: |s, item| other(s, item).map(|_| t("book.in_queue")),
};

/// The search that runs, for whichever book.
#[derive(Default)]
pub(super) struct Run {
    pub req: Option<u64>,
    /// The engine's names of it: `key` comes with the answer and each event, `job` ends it.
    pub key: Option<String>,
    job: Option<String>,
    pct: f32,
    started: f64,
    cancelling: bool,
}

impl Run {
    pub fn on(&self) -> bool {
        self.req.is_some() || self.key.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    /// The length of the chapters that are searched, spoken.
    audio_s: f32,
    /// Another program started it: this app has no text to start it with.
    theirs: bool,
}

fn notes(item: &queue::Item) -> std::sync::Arc<Notes> {
    item.job.as_ref().map(|job| job.about.read()).unwrap_or_default()
}

fn source(item: &queue::Item) -> Option<&Path> {
    item.job.as_ref()?.source.as_deref()
}

fn is_open(item: &queue::Item) -> bool {
    item.kind == Kind::Cast && matches!(item.status, Status::Waiting | Status::Running)
}

fn other<'a>(s: &'a AppState, item: &queue::Item) -> Option<&'a queue::Item> {
    s.queue.items.iter().find(|i| i.id != item.id && is_open(i) && source(i) == source(item))
}

/// The draft's search that waits or runs.
pub(super) fn of_draft(s: &AppState) -> Option<&queue::Item> {
    let path = s.book.draft.as_ref()?.file.path.as_path();
    s.queue.items.iter().find(|i| is_open(i) && source(i) == Some(path))
}

/// The search of this file whose turn is still to come.
pub(super) fn waits(s: &AppState, path: &Path) -> Option<u64> {
    let its = |i: &&queue::Item| i.kind == Kind::Cast && i.status == Status::Waiting && source(i) == Some(path);
    s.queue.items.iter().find(its).map(|i| i.id)
}

pub(super) fn runs(s: &AppState) -> bool {
    of_draft(s).is_some_and(|i| i.status == Status::Running)
}

/// Searches the ticked chapters now, or puts the search in line. `again`: also those that were searched before.
pub(super) fn add(s: &mut AppState, again: bool) {
    commit_rename(s);
    let Some(d) = s.book.draft.as_ref().filter(|_| of_draft(s).is_none()) else { return };
    let (path, title, code) = (d.file.path.clone(), book_title(d), book_language(s));
    let (method, mut params) = protocol::book_cast(&included(d), &code, s.book.cast_mode);
    debug_assert_eq!(method, FIND);
    let chapters = params["chapters"].take();
    params.as_object_mut().map(|p| p.remove("chapters"));
    if again {
        params["again"] = json!(true);
    }
    let new = |c: &&DraftChapter| c.include && (again || !chapter_searched(s, c));
    let audio_s = d.chapters.iter().filter(new).map(|c| c.est_s).sum();
    let ended = |i: &queue::Item| i.kind == Kind::Cast && !is_open(i) && source(i) == Some(&path);
    drop_ended(s, ended);
    s.book.cast.error = None;
    let new = NewJob {
        kind: Kind::Cast,
        title,
        voice_id: String::new(),
        voice: String::new(),
        lang: code,
        preset: format!("cast {}", s.book.cast_mode.as_str()),
        method: FIND,
        params,
        source: Some(path),
        about: json!(Notes { audio_s, theirs: false }),
        chapters: Some(chapters),
    };
    jobs::add(s, new);
}

fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    if notes(item).theirs {
        s.queue.stopped(item.id);
        return false;
    }
    let chapters = s.queue.chapters(item).filter(|_| source(item).is_some_and(|path| has_draft(s, path)));
    let missing = !setuprun::has(s, "cast");
    let Some(chapters) = chapters.filter(|_| !missing) else {
        let why = if missing { t("book.install_cast") } else { t("queue.book_text_gone") };
        say_error(s, item, &why);
        jobs::fail(s, item.id, why);
        return false;
    };
    let mut params = item.params.clone();
    params["chapters"] = (*chapters).clone();
    let Some(req) = shell::request(s, FIND, params) else { return false };
    s.queue.keep_chapters(item.id, chapters);
    s.book.search = Run { req: Some(req), started: shell::clock_now(s), ..Run::default() };
    let key = included_key(s);
    if source(item) == s.book.draft.as_ref().map(|d| d.file.path.as_path()) {
        (s.book.cast.error, s.book.cast.asked_key) = (None, key);
    }
    true
}

fn cancel(s: &mut AppState) {
    if s.book.search.on() && !s.book.search.cancelling {
        s.book.search.cancelling = true;
        if s.book.search.key.is_some() {
            shell::request(s, "book.cast_cancel", json!({}));
        }
    }
}

fn running(s: &AppState) -> Option<queue::Item> {
    s.queue.running().and_then(|id| s.queue.get(id)).filter(|i| i.kind == Kind::Cast).cloned()
}

/// Under the button of its book, while the same chapters are ticked.
fn say_error(s: &mut AppState, item: &queue::Item, why: &str) {
    if let Some(path) = source(item) {
        change_cast(s, path, |c| c.error = Some(why.to_owned()));
    }
}

fn found(s: &mut AppState, found: BookCast) {
    let run = std::mem::take(&mut s.book.search);
    let Some(item) = running(s) else { return };
    let elapsed_s = (shell::clock_now(s) - run.started) as f32;
    let audio_s = notes(&item).audio_s;
    if audio_s > 0.0 && run.key.is_some() && !item.preset.is_empty() {
        note_speed(s, item.preset.clone(), elapsed_s / audio_s);
    }
    s.queue.job_done(item.id, jobs::Made { elapsed_s, ..Default::default() });
    let Some(path) = source(&item) else { return };
    change_cast(s, path, |c| {
        (c.found, c.error) = (Some(found), None);
        searched(c);
    });
    if s.book.draft.as_ref().is_some_and(|d| d.file.path == path) {
        reuse_book_voices(s);
    }
}

fn failed(s: &mut AppState, e: &protocol::EngineError, why: String) {
    let cancelling = std::mem::take(&mut s.book.search).cancelling;
    let Some(item) = running(s) else { return };
    if cancelling {
        s.queue.stopped(item.id);
    } else if jobs::not_made(s, item.id, e, why.clone()) {
        say_error(s, &item, &why);
    }
}

pub(super) fn answered(s: &mut AppState, result: &Result<Value, protocol::EngineError>) {
    s.book.search.req = None;
    match result.clone().and_then(protocol::parse_result::<BookCast>) {
        Ok(c) if c.job.is_some() => {
            (s.book.search.key, s.book.search.job) = (Some(c.key), c.job);
            if s.book.search.cancelling {
                shell::request(s, "book.cast_cancel", json!({}));
            }
        }
        Ok(c) => found(s, c),
        Err(e) => failed(s, &e, friendly(&e)),
    }
}

/// The engine searches, whoever asked for it. `path`: the file of the book, where the app knows it.
pub(super) fn follow(s: &mut AppState, key: String, job: Option<String>, path: Option<PathBuf>) {
    if s.queue.running().is_some() || s.book.search.on() {
        return;
    }
    let open = s.book.draft.as_ref().filter(|d| Some(&d.file.path) == path.as_ref());
    let new = NewJob {
        kind: Kind::Cast,
        title: open.map_or_else(|| t("book.find"), book_title),
        voice_id: String::new(),
        voice: String::new(),
        lang: String::new(),
        preset: String::new(),
        method: FIND,
        params: json!({}),
        source: path,
        about: json!(Notes { audio_s: 0.0, theirs: true }),
        chapters: None,
    };
    let id = s.queue.add_job(new, history::now_unix());
    s.queue.started(id);
    s.book.search = Run { key: Some(key), job, started: shell::clock_now(s), ..Run::default() };
}

pub(super) fn on_event(s: &mut AppState, ev: &protocol::Event) {
    let key = ev.data["key"].as_str().unwrap_or_default().to_owned();
    if ev.event == "book.cast_progress" && !s.book.search.on() {
        follow(s, key.clone(), ev.job.clone(), None);
    }
    // The answer to `book.cast` may come after its first events.
    let run = &mut s.book.search;
    if run.req.is_none() && run.key.as_deref() != Some(key.as_str()) {
        return;
    }
    match ev.event.as_str() {
        "book.cast_progress" => {
            if let Ok(progress) = serde_json::from_value::<protocol::BookCastProgress>(ev.data.clone()) {
                run.pct = progress.pct;
            }
        }
        "book.cast_done" => match serde_json::from_value::<BookCast>(ev.data.clone()) {
            Ok(c) => {
                run.key = Some(key);
                found(s, c);
            }
            Err(e) => {
                let why = crate::ui::errors::logged(&t("book.cast_unreadable"), e);
                failed(s, &protocol::EngineError::new("internal", why.clone()), why);
            }
        },
        "book.cast_error" => ended(s, &ev.data),
        _ => {}
    }
}

fn ended(s: &mut AppState, data: &Value) {
    let code = data["code"].as_str().unwrap_or("internal");
    let why = crate::ui::errors::say_event(data, &t("book.cast_failed"));
    failed(s, &protocol::EngineError::new(code, why.clone()), why);
}

/// `job.error` names only the job. True when it was the search.
pub(super) fn on_job_error(s: &mut AppState, ev: &protocol::Event) -> bool {
    let its = s.book.search.job.is_some() && s.book.search.job == ev.job;
    if its {
        ended(s, &ev.data);
    }
    its
}

pub(super) fn engine_gone(s: &mut AppState) {
    let run = std::mem::take(&mut s.book.search);
    if let Some(item) = running(s) {
        if run.cancelling || notes(&item).theirs {
            s.queue.stopped(item.id);
        } else {
            s.queue.interrupted(item.id, t("queue.engine_stopped"));
        }
    }
}

fn left(s: &AppState, item: &queue::Item) -> (Option<Rate>, f32) {
    let part = if item.status == Status::Running { 1.0 - s.book.search.pct / 100.0 } else { 1.0 };
    (rate_of(s, &item.preset), notes(item).audio_s * part)
}

fn status(s: &AppState) -> String {
    if s.book.search.cancelling {
        t("book.find_cancelling")
    } else {
        tf("book.finding_pct", &[("pct", &format!("{:.0}", s.book.search.pct))])
    }
}

fn queue_row(s: &AppState, p: Palette, item: &queue::Item) -> Row {
    let first = match item.status {
        Status::Running => status(s),
        Status::Failed => item.error.clone().unwrap_or_default(),
        Status::Done => t("queue.speakers_found"),
        Status::Stopped => t("queue.stopped"),
        Status::Waiting | Status::Paused => t("book.find"),
    };
    let took = item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &fmt_len(e))]));
    let rest = took.into_iter().chain((!item.lang.is_empty()).then(|| lang::name(&item.lang)));
    let rest = rest.filter(|_| item.status != Status::Failed);
    Row {
        said: std::iter::once(first).chain(rest).collect::<Vec<_>>().join(" · "),
        part: (item.status == Status::Running).then_some(s.book.search.pct / 100.0),
        play: None,
        buttons: open_button(p, item).into_iter().collect(),
    }
}

/// Find who speaks, or what became of the search that was asked for.
pub(super) fn action(s: &AppState, p: Palette) -> Option<El> {
    if let Some(item) = of_draft(s) {
        let id = item.id;
        let button = if item.status == Status::Running {
            let cancelling = s.book.search.cancelling;
            Button::new(if cancelling { t("book.find_cancelling") } else { t("book.cancel") })
                .key("book-find-cancel")
                .disabled(cancelling)
                .on_press(cancel)
        } else {
            let remove = move |s: &mut AppState| s.queue.remove(id);
            let help = t("queue.remove_find_help");
            Button::new(t("queue.remove")).key("book-find-unqueue").help(help).on_press(remove)
        };
        return Some(button.ghost().small().build(p));
    }
    if reading_locked(s) {
        return None;
    }
    let in_line = queue::waits_turn(s).then(|| t("speak.add_to_queue"));
    let ready = matches!(s.shell.engine, EngineStatus::Ready { .. });
    let starts_after = queue::view::why_it_would_wait(s);
    if s.book.cast.found.is_some() && unsearched_note(s).is_none() {
        return Some(
            Button::new(in_line.unwrap_or_else(|| t("book.search_again")))
                .ghost()
                .small()
                .icon(&icons::REFRESH)
                .key("book-find-again")
                .help(t("book.search_again_help"))
                .disabled(!ready)
                .on_press(|s| add(s, true))
                .build(p),
        );
    }
    let none = s.book.draft.as_ref().is_none_or(|d| !d.chapters.iter().any(|c| c.include));
    let find = Button::new(in_line.unwrap_or_else(|| t("book.find")))
        .secondary()
        .small()
        .icon(&icons::USER)
        .key("book-find-go")
        .disabled(none || !ready)
        .on_press(|s| add(s, false));
    Some(match starts_after {
        Some(why) => find.help(format!("{}\n{why}", t("book.find"))).build(p),
        None => find.build(p),
    })
}

pub(super) fn status_line(s: &AppState, p: Palette) -> Option<El> {
    let c = &s.book.cast;
    let says = |said: String, color| text(said).key("book-find").font(ty::CAPTION).color(color).wrap();
    let waits = of_draft(s).filter(|i| i.status == Status::Waiting).map(|i| {
        let said = format!("{}: {}", t("book.find"), where_it_waits(s, i.id));
        text(said).key("book-find-waits").font(ty::CAPTION).color(p.text_dim).wrap()
    });
    let line = match (&c.found, &c.error) {
        _ if runs(s) => Some(says(status(s), p.text)),
        (Some(found), _) => Some(says(cast_caption(found), p.text_dim)),
        (None, Some(e)) => Some(says(e.clone(), p.warn)),
        (None, None) => None,
    };
    let again = c.error.as_ref().filter(|_| c.found.is_some() && !runs(s));
    let again = again.map(|e| says(e.clone(), p.warn).key("book-find-error"));
    let lines: Vec<El> = line.into_iter().chain(again).chain(waits).collect();
    (!lines.is_empty()).then(|| col().w_full().gap(2.0).children(lines))
}

#[cfg(test)]
pub(super) fn demo_running(s: &mut AppState, pct: f32) {
    add(s, false);
    if let Some(id) = of_draft(s).map(|i| i.id) {
        s.queue.started(id);
        s.book.search = Run { key: Some("k".into()), pct, ..Run::default() };
    }
}

#[cfg(test)]
mod tests;
