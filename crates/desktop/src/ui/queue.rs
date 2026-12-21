pub mod store;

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
}

impl Default for QueueState {
    fn default() -> Self {
        QueueState { items: Vec::new(), paused: false, next_id: 1, loaded: false, dirty: false, refused: false }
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
        }
    }

    pub fn retry(&mut self, id: u64) {
        let again = |i: &Item| i.id == id && matches!(i.status, Status::Failed | Status::Stopped);
        let Some(at) = self.items.iter().position(again) else { return };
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
        *self = QueueState {
            items: file.items,
            paused: file.paused,
            next_id: file.next_id,
            loaded: true,
            dirty: false,
            refused: self.refused,
        };
    }

    fn change(&mut self, id: u64, change: impl FnOnce(&mut Item)) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            change(item);
            self.dirty = true;
        }
    }

    fn keep(&mut self, keep: impl FnMut(&Item) -> bool) {
        let before = self.items.len();
        self.items.retain(keep);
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
}
