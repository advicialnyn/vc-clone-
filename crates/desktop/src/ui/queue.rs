pub mod listen;
pub mod store;
pub mod view;

use super::components::Tone;
use super::shell::{self, EngineStatus};
use super::{history, modules, playbar, speak};
use crate::engine::EngineMsg;
use crate::i18n::{t, tf};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const MAX_STARTS: u8 = 3;
pub const KEEP_FINISHED: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Waiting,
    Running,
    Done,
    Failed,
    Stopped,
}

impl Status {
    fn finished(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Stopped)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Speak,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    #[serde(default)]
    pub kind: Kind,
    pub status: Status,
    /// Unix seconds.
    pub added: f64,
    pub text: String,
    pub voice_id: String,
    /// The voice's name when the item was added.
    pub voice: String,
    pub lang: String,
    pub preset: String,
    /// The `tts.generate` params, as sent.
    pub params: serde_json::Value,
    #[serde(default)]
    pub starts: u8,
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub play: Option<PathBuf>,
    #[serde(default)]
    pub duration_s: f32,
    #[serde(default)]
    pub elapsed_s: Option<f32>,
    #[serde(default)]
    pub personal: bool,
    #[serde(default)]
    pub error: Option<String>,
}

pub struct New {
    pub text: String,
    pub voice_id: String,
    pub voice: String,
    pub lang: String,
    pub preset: String,
    pub params: serde_json::Value,
}

pub struct Made {
    pub path: PathBuf,
    pub play: PathBuf,
    pub duration_s: f32,
    pub elapsed_s: Option<f32>,
    pub personal: bool,
}

pub struct QueueState {
    /// Oldest first.
    pub items: Vec<Item>,
    pub paused: bool,
    next_id: u64,
    loaded: bool,
    dirty: bool,
    refused: bool,
    /// The view asks before it clears the finished items.
    clearing: bool,
    /// The last item the player played; `None` is before the first item.
    pub cursor: Option<u64>,
    pub(super) play_req: Option<listen::PlayReq>,
}

impl Default for QueueState {
    fn default() -> Self {
        QueueState {
            items: Vec::new(),
            paused: false,
            next_id: 1,
            loaded: false,
            dirty: false,
            refused: false,
            clearing: false,
            cursor: None,
            play_req: None,
        }
    }
}

impl QueueState {
    pub fn add(&mut self, new: New, now_unix: f64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Item {
            id,
            kind: Kind::Speak,
            status: Status::Waiting,
            added: now_unix,
            text: new.text,
            voice_id: new.voice_id,
            voice: new.voice,
            lang: new.lang,
            preset: new.preset,
            params: new.params,
            starts: 0,
            path: None,
            play: None,
            duration_s: 0.0,
            elapsed_s: None,
            personal: false,
            error: None,
        });
        self.dirty = true;
        id
    }

    pub fn get(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn first_waiting(&self) -> Option<u64> {
        self.first(Status::Waiting)
    }

    pub fn running(&self) -> Option<u64> {
        self.first(Status::Running)
    }

    fn first(&self, status: Status) -> Option<u64> {
        self.items.iter().find(|i| i.status == status).map(|i| i.id)
    }

    pub fn open(&self) -> usize {
        self.items.iter().filter(|i| !i.status.finished()).count()
    }

    pub fn started(&mut self, id: u64) {
        self.change(id, |i| {
            i.status = Status::Running;
            i.starts = i.starts.saturating_add(1);
        });
    }

    pub fn put_back(&mut self, id: u64) {
        self.change(id, |i| {
            i.status = Status::Waiting;
            i.starts = i.starts.saturating_sub(1);
        });
    }

    pub fn done(&mut self, id: u64, made: Made) {
        self.change(id, |i| {
            i.status = Status::Done;
            i.path = Some(made.path);
            i.play = Some(made.play);
            i.duration_s = made.duration_s;
            i.elapsed_s = made.elapsed_s;
            i.personal = made.personal;
        });
        self.drop_oldest_finished();
    }

    pub fn failed(&mut self, id: u64, why: String) {
        self.change(id, |i| {
            i.status = Status::Failed;
            i.error = Some(why);
        });
        self.drop_oldest_finished();
    }

    pub fn stopped(&mut self, id: u64) {
        self.change(id, |i| i.status = Status::Stopped);
        self.drop_oldest_finished();
    }

    pub fn interrupted(&mut self, id: u64, why: String) {
        if self.get(id).is_some_and(|i| i.starts >= MAX_STARTS) {
            self.failed(id, why);
        } else {
            self.change(id, |i| i.status = Status::Waiting);
            self.play_again(id);
        }
    }

    pub fn retry(&mut self, id: u64) {
        let again = |i: &Item| i.id == id && matches!(i.status, Status::Failed | Status::Stopped);
        let Some(at) = self.items.iter().position(again) else { return };
        self.play_again(id);
        let item = self.items.remove(at);
        self.items.push(Item { status: Status::Waiting, starts: 0, error: None, ..item });
        self.dirty = true;
    }

    pub fn remove(&mut self, id: u64) {
        self.keep(|i| i.id != id);
    }

    pub fn clear_finished(&mut self) {
        self.keep(|i| !i.status.finished());
    }

    pub fn set_paused(&mut self, on: bool) {
        self.dirty |= self.paused != on;
        self.paused = on;
    }

    pub fn file(&self) -> store::File {
        store::File { version: store::VERSION, paused: self.paused, next_id: self.next_id, items: self.items.clone() }
    }

    pub fn load(&mut self, file: store::File) {
        // Results of earlier runs do not start by themselves; what still waits does.
        let cursor = file.items.iter().rfind(|i| i.status.finished()).map(|i| i.id);
        *self = QueueState {
            items: file.items,
            paused: file.paused,
            next_id: file.next_id,
            loaded: true,
            dirty: false,
            refused: self.refused,
            clearing: false,
            cursor,
            play_req: None,
        };
    }

    /// The engine cannot take the item now; it is asked again after the engine's next message.
    pub fn refuse(&mut self, id: u64) {
        self.put_back(id);
        self.refused = true;
    }

    fn change(&mut self, id: u64, change: impl FnOnce(&mut Item)) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            change(item);
            self.dirty = true;
        }
    }

    /// An item that ended in silence: the player goes past it.
    pub fn pass(&mut self, id: u64) {
        let at = |id| self.items.iter().position(|i| i.id == id);
        if at(id) > self.cursor.and_then(at) && self.get(id).is_some_and(|i| i.status.finished()) {
            self.cursor = Some(id);
        }
    }

    /// The item is made again: the player has not played it yet.
    fn play_again(&mut self, id: u64) {
        if self.cursor == Some(id) {
            let at = self.items.iter().position(|i| i.id == id);
            self.cursor = at.and_then(|at| at.checked_sub(1)).map(|before| self.items[before].id);
        }
    }

    fn keep(&mut self, mut keep: impl FnMut(&Item) -> bool) {
        let before = self.items.len();
        let (mut last_kept, mut cursor) = (None, self.cursor);
        self.items.retain(|i| {
            let kept = keep(i);
            if kept {
                last_kept = Some(i.id);
            }
            if self.cursor == Some(i.id) {
                cursor = last_kept;
            }
            kept
        });
        self.cursor = cursor;
        self.dirty |= self.items.len() != before;
    }

    fn drop_oldest_finished(&mut self) {
        let mut extra = self.items.iter().filter(|i| i.status.finished()).count().saturating_sub(KEEP_FINISHED);
        self.keep(|i| {
            let drop = extra > 0 && i.status.finished();
            extra -= usize::from(drop);
            !drop
        });
    }
}

pub fn add(s: &mut AppState, new: New) -> u64 {
    let alone = s.queue.open() == 0;
    let id = s.queue.add(new, history::now_unix());
    if alone {
        play_last_next(s);
    } else {
        let waiting = s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
        shell::toast(s, Tone::Neutral, tf("queue.added", &[("n", &waiting)]));
    }
    id
}

pub fn retry(s: &mut AppState, id: u64) {
    let alone = s.queue.open() == 0;
    s.queue.retry(id);
    if alone && s.queue.open() == 1 {
        play_last_next(s);
    }
}

/// The last item is the only one to make: it is the next to play, unless an item of the queue plays now.
fn play_last_next(s: &mut AppState) {
    let item_plays = s.playbar.now.as_ref().is_some_and(|n| n.item.is_some() && n.status == playbar::Status::Playing);
    if item_plays || !s.settings.autoplay {
        return;
    }
    s.queue.cursor = s.queue.items.iter().rev().nth(1).map(|i| i.id);
    s.playbar.listening = true;
    shell::stop_audio(s);
}

/// True when it started an item.
pub fn pump(s: &mut AppState) -> bool {
    if s.queue.paused
        || s.queue.refused
        || !matches!(s.shell.engine, EngineStatus::Ready { .. })
        || s.queue.running().is_some()
        || modules::busy_job(s).is_some()
    {
        return false;
    }
    let Some(item) = s.queue.first_waiting().and_then(|id| s.queue.get(id)).cloned() else { return false };
    if !speak::start(s, &item) {
        return false;
    }
    s.queue.started(item.id);
    true
}

pub fn settle(s: &mut AppState) -> bool {
    let load = !s.queue.loaded && !s.shell.scripted();
    if load {
        let text = store::path().and_then(|path| path.read_to_string().ok()).unwrap_or_default();
        s.queue.load(store::parse(&text, &t("queue.engine_stopped")));
    }
    let started = pump(s);
    if s.queue.dirty && !s.shell.scripted() {
        store::save_in_background(s.queue.file());
        s.queue.dirty = false;
    }
    load || started
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    if matches!(msg, EngineMsg::Event(_) | EngineMsg::Ready(_)) {
        s.queue.refused = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn new(text: &str) -> New {
        New {
            text: text.into(),
            voice_id: "v".into(),
            voice: "V".into(),
            lang: "en".into(),
            preset: String::new(),
            params: json!({ "text": text }),
        }
    }
    fn made() -> Made {
        Made {
            path: "/o/a.mp3".into(),
            play: "/o/a.wav".into(),
            duration_s: 3.0,
            elapsed_s: Some(1.0),
            personal: false,
        }
    }

    #[test]
    fn items_run_in_the_order_they_were_added() {
        let mut q = QueueState::default();
        let (a, b) = (q.add(new("a"), 1.0), q.add(new("b"), 2.0));
        assert_eq!((q.first_waiting(), q.open()), (Some(a), 2));
        q.started(a);
        assert_eq!((q.running(), q.first_waiting()), (Some(a), Some(b)));
        q.done(a, made());
        assert_eq!((q.get(a).unwrap().status, q.running(), q.open()), (Status::Done, None, 1));
    }

    #[test]
    fn a_refused_start_does_not_count() {
        let mut q = QueueState::default();
        let a = q.add(new("a"), 1.0);
        q.started(a);
        q.put_back(a);
        assert_eq!((q.get(a).unwrap().status, q.get(a).unwrap().starts), (Status::Waiting, 0));
    }

    #[test]
    fn the_third_interruption_fails_the_item() {
        let mut q = QueueState::default();
        let a = q.add(new("a"), 1.0);
        for _ in 0..2 {
            q.started(a);
            q.interrupted(a, "stopped".into());
            assert_eq!(q.get(a).unwrap().status, Status::Waiting);
        }
        q.started(a);
        q.interrupted(a, "stopped".into());
        assert_eq!((q.get(a).unwrap().status, q.get(a).unwrap().error.as_deref()), (Status::Failed, Some("stopped")));
    }

    #[test]
    fn trying_again_moves_the_item_to_the_end() {
        let mut q = QueueState::default();
        let (a, b) = (q.add(new("a"), 1.0), q.add(new("b"), 2.0));
        q.started(a);
        q.failed(a, "no".into());
        q.retry(a);
        let ids: Vec<u64> = q.items.iter().map(|i| i.id).collect();
        assert_eq!((ids, q.get(a).unwrap().status, q.get(a).unwrap().starts), (vec![b, a], Status::Waiting, 0));
    }

    #[test]
    fn only_the_newest_finished_items_are_kept() {
        let mut q = QueueState::default();
        for n in 0..KEEP_FINISHED + 2 {
            let id = q.add(new("x"), n as f64);
            q.started(id);
            q.done(id, made());
        }
        let waiting = q.add(new("w"), 0.0);
        assert_eq!(q.items.len(), KEEP_FINISHED + 1);
        assert_eq!((q.items[0].id, q.items.last().unwrap().id), (3, waiting));
    }

    #[test]
    fn clearing_keeps_what_is_not_finished() {
        let mut q = QueueState::default();
        let (a, b) = (q.add(new("a"), 1.0), q.add(new("b"), 2.0));
        q.started(a);
        q.done(a, made());
        q.clear_finished();
        assert_eq!(q.items.iter().map(|i| i.id).collect::<Vec<_>>(), [b]);
    }

    #[test]
    fn every_change_is_to_be_saved_and_a_loaded_queue_is_not() {
        let changes: [fn(&mut QueueState); 9] = [
            |q| {
                q.add(new("b"), 2.0);
            },
            |q| q.started(1),
            |q| q.put_back(1),
            |q| q.done(1, made()),
            |q| q.failed(1, "no".into()),
            |q| q.stopped(1),
            |q| q.interrupted(1, "stopped".into()),
            |q| q.remove(1),
            |q| q.set_paused(true),
        ];
        let mut q = QueueState::default();
        q.add(new("a"), 1.0);
        for (n, change) in changes.iter().enumerate() {
            q.load(q.file());
            assert!(!q.dirty, "{n}: load");
            change(&mut q);
            assert!(q.dirty, "{n}");
        }
        q.add(new("c"), 3.0);
        let finished: [fn(&mut QueueState); 2] = [|q| q.retry(2), |q| q.clear_finished()];
        for change in finished {
            q.failed(2, "no".into());
            q.load(q.file());
            change(&mut q);
            assert!(q.dirty);
        }
    }
}

#[cfg(test)]
mod run_tests {
    use super::super::speak;
    use super::tests::new;
    use super::*;
    use crate::engine::protocol::{EngineError, Event};
    use serde_json::{Value, json};

    fn ready() -> AppState {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.shell.set_engine(EngineStatus::Ready { device: None, tts: Some("ready".into()), rvc: Some("ready".into()) });
        s
    }

    fn asked(s: &AppState) -> Vec<(String, Value)> {
        s.shell.asked.clone().unwrap()
    }

    fn answer(s: &mut AppState, id: u64, result: Result<Value, EngineError>) {
        speak::on_engine(s, &EngineMsg::Response { id, result });
    }

    fn event(name: &str, job: &str, data: Value) -> EngineMsg {
        EngineMsg::Event(Event { event: name.into(), job: Some(job.into()), data })
    }

    fn status(s: &AppState, id: u64) -> Status {
        s.queue.get(id).unwrap().status
    }

    #[test]
    fn a_lone_item_starts_at_once() {
        let mut s = ready();
        let id = add(&mut s, new("Hello."));
        assert!(pump(&mut s));
        assert_eq!(asked(&s), [("tts.generate".to_owned(), json!({ "text": "Hello." }))]);
        assert_eq!((s.queue.running(), s.speak.is_generating()), (Some(id), true));
        assert!(s.shell.toasts.is_empty());
    }

    #[test]
    fn a_second_item_waits_for_the_first() {
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let mut s = ready();
        add(&mut s, new("a"));
        pump(&mut s);
        let b = add(&mut s, new("b"));
        assert!(!pump(&mut s));
        assert_eq!((asked(&s).len(), s.queue.first_waiting()), (1, Some(b)));
        assert_eq!(s.shell.toasts.last().unwrap().text, tf("queue.added", &[("n", &1)]));
    }

    #[test]
    fn nothing_starts_while_the_queue_is_paused_or_something_else_works() {
        let mut s = ready();
        add(&mut s, new("a"));
        s.queue.set_paused(true);
        assert!(!pump(&mut s));
        s.queue.set_paused(false);
        s.shell.set_engine(EngineStatus::Starting { since: 0.0 });
        assert!(!pump(&mut s));
    }

    fn refusal(code: &str, reason: Option<&str>) -> EngineError {
        EngineError { reason: reason.map(str::to_owned), ..EngineError::new(code, "Why.") }
    }

    #[test]
    fn a_busy_engine_puts_the_item_back_until_its_next_message() {
        for (code, reason) in
            [("busy", "generation"), ("busy", "book"), ("not_ready", "loading"), ("not_ready", "paused")]
        {
            let mut s = ready();
            let id = add(&mut s, new("a"));
            pump(&mut s);
            answer(&mut s, 1, Err(refusal(code, Some(reason))));
            assert_eq!((status(&s, id), s.queue.get(id).unwrap().starts), (Status::Waiting, 0), "{code} {reason}");
            assert!(s.shell.toasts.is_empty() && !s.speak.is_generating());
            assert!(!pump(&mut s), "not before the engine says something");
            on_engine(&mut s, &event("tts.done", "job-9", json!({})));
            assert!(pump(&mut s));
        }
    }

    #[test]
    fn an_engine_that_will_never_be_ready_for_the_item_fails_it() {
        for reason in [None, Some("path.listed")] {
            let mut s = ready();
            let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
            pump(&mut s);
            answer(&mut s, 1, Err(refusal("not_ready", reason)));
            let item = s.queue.get(a).unwrap();
            assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some("Why.")), "{reason:?}");
            assert_eq!(s.shell.toasts.last().unwrap().text, "Why.");
            assert!(pump(&mut s));
            assert_eq!(s.queue.running(), Some(b));
        }
    }

    #[test]
    fn a_trained_voice_without_the_voice_training_part_fails_its_item() {
        let mut s = ready();
        s.shell.set_engine(EngineStatus::Ready {
            device: None,
            tts: Some("ready".into()),
            rvc: Some("missing".into()),
        });
        let a = add(&mut s, new("a"));
        pump(&mut s);
        answer(&mut s, 1, Err(refusal("not_ready", Some("loading"))));
        assert_eq!(status(&s, a), Status::Failed);
    }

    #[test]
    fn a_failed_item_lets_the_next_one_start() {
        for code in ["bad_request", "not_found"] {
            let mut s = ready();
            let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
            pump(&mut s);
            answer(&mut s, 1, Err(EngineError::new(code, "This voice is for personal use.")));
            let item = s.queue.get(a).unwrap();
            assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some("This voice is for personal use.")));
            assert_eq!(s.shell.toasts.last().unwrap().text, "This voice is for personal use.");
            assert!(pump(&mut s));
            assert_eq!(s.queue.running(), Some(b));
        }
    }

    #[test]
    fn a_finished_item_keeps_what_was_made_and_the_next_one_starts() {
        let mut s = ready();
        let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
        pump(&mut s);
        answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
        let data = json!({ "path": "/o/a.mp3", "path_play": "/o/a.wav", "duration_s": 2.0, "elapsed_s": 1.0 });
        speak::on_engine(&mut s, &event("tts.done", "job-1", data));
        let (item, take) = (s.queue.get(a).unwrap(), &s.speak.takes[0]);
        assert_eq!(
            (item.status, item.path.as_ref(), item.play.as_ref()),
            (Status::Done, Some(&take.path), Some(&take.play))
        );
        assert_eq!((item.duration_s, item.elapsed_s, item.personal), (2.0, Some(1.0), take.personal));
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(b));
    }

    #[test]
    fn a_job_that_ends_with_an_error_ends_its_item() {
        for (event_name, code, want) in [
            ("tts.error", "internal", Status::Failed),
            ("job.error", "internal", Status::Failed),
            ("tts.error", "cancelled", Status::Stopped),
            ("job.error", "cancelled", Status::Stopped),
        ] {
            let mut s = ready();
            let a = add(&mut s, new("a"));
            pump(&mut s);
            answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
            speak::on_engine(&mut s, &event(event_name, "job-1", json!({ "code": code, "message": "No." })));
            assert_eq!((status(&s, a), s.shell.toasts.len()), (want, usize::from(want == Status::Failed)));
        }
    }

    #[test]
    fn stop_marks_the_item_stopped() {
        let mut s = ready();
        let a = add(&mut s, new("a"));
        pump(&mut s);
        answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
        speak::cancel(&mut s);
        assert_eq!((status(&s, a), s.speak.is_generating()), (Status::Stopped, false));
    }

    #[test]
    fn a_stopped_item_does_not_come_back_when_the_engine_refused_it_or_ended() {
        let refused = || EngineMsg::Response { id: 1, result: Err(EngineError::new("busy", "x")) };
        let exited = || EngineMsg::Exited { code: Some(1), stderr_tail: String::new() };
        for msg in [refused(), exited()] {
            let mut s = ready();
            let a = add(&mut s, new("a"));
            pump(&mut s);
            speak::cancel(&mut s);
            assert_eq!(status(&s, a), Status::Running, "the job has no id yet");
            speak::on_engine(&mut s, &msg);
            assert_eq!((status(&s, a), s.speak.is_generating()), (Status::Stopped, false));
        }
    }

    #[test]
    fn a_late_message_changes_no_item() {
        let mut s = ready();
        let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
        pump(&mut s);
        answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
        speak::cancel(&mut s);
        pump(&mut s);
        let id = asked(&s).len() as u64;
        answer(&mut s, id, Ok(json!({ "job": "job-2" })));
        let done = json!({ "path": "/o/a.wav", "duration_s": 2.0 });
        for (name, data) in [("tts.done", done), ("tts.error", json!({ "code": "cancelled", "message": "" }))] {
            speak::on_engine(&mut s, &event(name, "job-1", data));
        }
        answer(&mut s, 1, Err(EngineError::new("busy", "x")));
        assert_eq!((status(&s, a), status(&s, b)), (Status::Stopped, Status::Running));

        s.queue.stopped(b);
        speak::on_engine(&mut s, &EngineMsg::Exited { code: Some(1), stderr_tail: String::new() });
        assert_eq!((status(&s, a), status(&s, b)), (Status::Stopped, Status::Stopped));
    }

    #[test]
    fn an_engine_that_exits_makes_the_item_wait_again() {
        let mut s = ready();
        let a = add(&mut s, new("a"));
        pump(&mut s);
        speak::on_engine(&mut s, &EngineMsg::Exited { code: Some(1), stderr_tail: String::new() });
        assert_eq!((status(&s, a), s.queue.get(a).unwrap().starts), (Status::Waiting, 1));
    }

    #[test]
    fn a_test_run_starts_items_but_neither_reads_nor_saves_the_queue() {
        let mut s = ready();
        add(&mut s, new("a"));
        assert!(settle(&mut s));
        assert!(!s.queue.loaded && s.queue.dirty && s.speak.is_generating());
    }
}
