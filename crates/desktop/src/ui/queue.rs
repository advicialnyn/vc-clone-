pub mod books;
pub mod jobs;
pub mod listen;
pub(super) mod models;
pub mod store;
pub mod view;

use super::components::Tone;
use super::shell::{self, EngineStatus};
use super::{book, events, history, modules, playbar, receiver, redub, speak, train};
use crate::engine::EngineMsg;
use crate::engine::path::FullPath;
use crate::engine::protocol::NativeVoice;
use crate::i18n::{t, tf};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::path::PathBuf;

pub const MAX_STARTS: u8 = 3;
pub const KEEP_FINISHED: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Waiting,
    Running,
    Paused,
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
    Book,
    /// A job of the Edit tab.
    Dub,
    Train,
    /// A take of the Design tab.
    Design,
    /// The search for who speaks in a book.
    Cast,
    /// A new voice for a role of a book.
    Role,
}

/// The engine does not say when a take of another program is made.
const ASK_AGAIN_S: f64 = 10.0;
/// A model loads in minutes even from a slow disk: one still loading after half an hour never will.
const LOADING_LIMIT_S: f64 = 1800.0;

/// Speak's choice of the English accent, which `params` leave out where it does not apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accent {
    pub native: bool,
    pub speaker: NativeVoice,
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
    pub accent: Option<Accent>,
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
    /// The id of the model that made the item, as the engine names it.
    #[serde(default)]
    pub made_by: Option<String>,
    /// Why it failed; on a waiting item, why the queue paused at it.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(skip)]
    pub book: Option<books::Book>,
    #[serde(skip)]
    pub job: Option<jobs::Job>,
}

pub struct New {
    pub text: String,
    pub voice_id: String,
    pub voice: String,
    pub lang: String,
    pub preset: String,
    pub params: serde_json::Value,
    pub accent: Option<Accent>,
}

pub struct Made {
    pub path: PathBuf,
    pub play: PathBuf,
    pub duration_s: f32,
    pub elapsed_s: Option<f32>,
    pub personal: bool,
    pub made_by: Option<String>,
}

pub struct QueueState {
    /// Oldest first.
    pub items: Vec<Item>,
    /// Items of a later version, only written back.
    kept: Vec<Box<RawValue>>,
    pub paused: bool,
    /// The engine's sentence, when the queue paused itself.
    paused_why: Option<String>,
    next_id: u64,
    loaded: bool,
    dirty: bool,
    place: Option<store::Place>,
    /// Items from this id on were added after the file was read.
    first_new: u64,
    refused: bool,
    /// When a refused item is tried again even if the engine says nothing, on the app clock.
    ask_at: Option<f64>,
    loading: Option<Loading>,
    /// The view asks before it clears the finished items.
    asks: Option<Ask>,
    menu: Option<models::Menu>,
    /// The item whose whole text shows.
    open_row: Option<u64>,
    /// The last item the player played; `None` is before the first item.
    pub cursor: Option<u64>,
    pub(super) play_req: Option<listen::PlayReq>,
}

/// The item that waits for a model, on the app clock.
struct Loading {
    item: u64,
    since: f64,
    asked: f64,
}

/// What the tab asks before it removes something.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Clear,
    Remove(u64),
}

impl Default for QueueState {
    fn default() -> Self {
        QueueState {
            items: Vec::new(),
            kept: Vec::new(),
            paused: false,
            paused_why: None,
            next_id: 1,
            loaded: false,
            dirty: false,
            place: None,
            first_new: 0,
            refused: false,
            ask_at: None,
            loading: None,
            asks: None,
            menu: None,
            open_row: None,
            cursor: None,
            play_req: None,
        }
    }
}

impl Item {
    /// JSON does not keep the last digit of `added`.
    fn same(&self, other: &Item) -> bool {
        self.id == other.id && self.text == other.text && (self.added - other.added).abs() < 0.001
    }

    /// Made, and not used yet: nothing but Remove takes it off the list.
    pub fn needed(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.needed)
    }

    fn can_go(&self) -> bool {
        self.status.finished() && !self.needed()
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
            accent: new.accent,
            starts: 0,
            path: None,
            play: None,
            duration_s: 0.0,
            elapsed_s: None,
            personal: false,
            made_by: None,
            error: None,
            book: None,
            job: None,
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

    /// What waits or is being made; a paused item holds nothing up.
    pub fn open(&self) -> usize {
        self.items.iter().filter(|i| matches!(i.status, Status::Waiting | Status::Running)).count()
    }

    pub fn started(&mut self, id: u64) {
        self.menu.take_if(|menu| *menu == models::Menu::Change(id));
        self.change(id, |i| {
            i.status = Status::Running;
            i.starts = i.starts.saturating_add(1);
            i.error = None;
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
            i.made_by = made.made_by;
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

    /// The item keeps its place, and the queue pauses: the next items would hardly fit either.
    pub fn out_of_memory(&mut self, id: u64, why: String) {
        self.put_back(id);
        self.change(id, |i| i.error = Some(why.clone()));
        self.play_again(id);
        if !self.paused {
            self.paused = true;
            self.paused_why = Some(why);
        }
    }

    /// The item will not run out of memory as it did: the pause it caused ends, one the user made stays.
    pub fn memory_eased(&mut self, id: u64) {
        if !self.get(id).is_some_and(|i| i.status == Status::Waiting && i.error.is_some()) {
            return;
        }
        self.change(id, |i| i.error = None);
        if self.paused_why.is_some() {
            self.set_paused(false);
        }
    }

    /// The same reason in the language the app has now: the engine's sentence was in the one before.
    pub fn memory_said_again(&mut self) {
        let why = t("errors.no_memory");
        let held = self.items.iter_mut().filter(|i| i.status == Status::Waiting).filter_map(|i| i.error.as_mut());
        for said in held.chain(self.paused_why.as_mut()) {
            said.clone_from(&why);
            self.dirty = true;
        }
    }

    pub fn paused_why(&self) -> Option<&str> {
        self.paused_why.as_deref()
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

    /// The app or the engine stopped. What the engine keeps, to go on from later, is paused.
    pub fn cut_off(&mut self, id: u64, why: String) {
        if self.get(id).and_then(|i| i.book.as_ref()).is_some_and(|b| b.begun) {
            self.book_paused(id, true);
        } else if self.get(id).is_some_and(Item::goes_on) {
            self.change(id, |i| (i.status, i.starts) = (Status::Paused, 0));
        } else {
            self.interrupted(id, why);
        }
    }

    pub fn retry(&mut self, id: u64) {
        if self.get(id).is_some_and(Item::is_interrupted) {
            return self.go_on(id);
        }
        let again = |i: &Item| i.id == id && matches!(i.status, Status::Failed | Status::Stopped);
        let Some(at) = self.items.iter().position(again) else { return };
        self.play_again(id);
        let item = self.items.remove(at);
        self.items.push(Item { status: Status::Waiting, starts: 0, error: None, ..item });
        self.dirty = true;
    }

    /// The item goes before the others that wait.
    pub fn make_next(&mut self, id: u64) {
        let waiting = |i: &Item| i.status == Status::Waiting;
        let first = self.items.iter().position(waiting);
        let at = self.items.iter().position(|i| i.id == id && waiting(i));
        if let (Some(first), Some(at)) = (first, at)
            && first < at
        {
            self.items[first..=at].rotate_right(1);
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.memory_eased(id);
        self.keep(|i| i.id != id);
    }

    pub fn clear_finished(&mut self) {
        self.keep(|i| !i.can_go());
    }

    pub fn set_paused(&mut self, on: bool) {
        self.dirty |= self.paused != on;
        self.paused = on;
        if !on {
            self.paused_why = None;
            self.items.iter_mut().filter(|i| i.status == Status::Waiting).for_each(|i| i.error = None);
        }
    }

    pub fn file(&self) -> store::File {
        store::File {
            version: store::VERSION,
            paused: self.paused,
            paused_why: self.paused_why.clone(),
            next_id: self.next_id,
            items: self.items.clone(),
            kept: self.kept.clone(),
        }
    }

    pub fn load(&mut self, file: store::File) {
        // Results of earlier runs do not start by themselves; what still waits does.
        let cursor = file.items.iter().rfind(|i| i.status.finished()).map(|i| i.id);
        *self = QueueState {
            items: file.items,
            kept: file.kept,
            paused: file.paused,
            paused_why: file.paused_why,
            next_id: file.next_id,
            loaded: true,
            dirty: false,
            place: self.place.take(),
            first_new: self.first_new,
            refused: self.refused,
            ask_at: self.ask_at,
            loading: self.loading.take(),
            asks: None,
            menu: None,
            open_row: None,
            cursor,
            play_req: None,
        };
    }

    /// True when it read a queue. The folder in use can change without a restart: in onboarding, or when the data moves.
    pub(super) fn follow(&mut self, data_dir: &FullPath, path: impl FnOnce() -> Option<FullPath>) -> bool {
        let here = self.place.as_ref().is_some_and(|place| place.path.parent().as_ref() == Some(data_dir));
        if self.loaded && here && !self.dirty {
            return false;
        }
        let was = self.place.as_ref().map(|place| &place.path);
        let Some(path) = path().filter(|path| Some(path) != was) else { return false };
        self.read(path);
        true
    }

    /// What to write and where; a change made while the folder is away or another one stays to be saved.
    fn take_save(&mut self, path: impl FnOnce() -> Option<FullPath>) -> Option<(store::Place, store::File)> {
        if !self.dirty {
            return None;
        }
        let path = path()?;
        let place = self.place.clone().filter(|place| place.path == path)?;
        self.dirty = false;
        Some((place, self.file()))
    }

    /// The question about removing goes when the user does something else.
    pub fn stop_asking(&mut self) {
        self.asks = None;
    }

    pub fn not_saved(&mut self) {
        self.dirty = true;
    }

    /// Reads the queue of the data folder now in use.
    fn read(&mut self, path: FullPath) {
        let (file, unreadable) = store::open(&path, &t("queue.engine_stopped"));
        let to = path.parent();
        let from = self.place.replace(store::Place::new(path, unreadable)).and_then(|place| place.path.parent());
        let moved = |file: &store::File| file.items.iter().any(|i| self.items.iter().any(|own| own.same(i)));
        match file {
            Some(file) if !moved(&file) => self.join(file),
            file => {
                if let (Some(_), Some(from), Some(to)) = (file, from, to) {
                    store::moved(&mut self.items, &from, &to);
                }
                self.dirty |= !(self.items.is_empty() && self.kept.is_empty());
                self.loaded = true;
            }
        }
        self.first_new = self.next_id;
    }

    /// The items added in this run keep their ids: a job may be making one of them.
    fn join(&mut self, mut file: store::File) {
        let new: Vec<Item> = self.items.iter().filter(|i| i.id >= self.first_new).cloned().collect();
        let added = !new.is_empty();
        let cursor = self.cursor.filter(|id| new.iter().any(|i| i.id == *id));
        if added {
            file.items.iter_mut().for_each(|i| {
                i.id += self.next_id;
                let awaits = i.book.iter_mut().flat_map(|b| b.awaits.values_mut());
                awaits.for_each(|awaited| awaited.item += self.next_id);
            });
            file.next_id += self.next_id;
            let by_user = file.paused && file.paused_why.is_none() || self.paused && self.paused_why.is_none();
            file.paused |= self.paused;
            file.paused_why = file.paused_why.or(self.paused_why.take()).filter(|_| !by_user);
            file.items.extend(new);
        }
        self.load(file);
        self.cursor = cursor.or(self.cursor);
        self.dirty = added;
    }

    /// The engine cannot take the item now; it is asked again after the engine's next message.
    pub fn refuse(&mut self, id: u64) {
        self.put_back(id);
        self.refused = true;
    }

    /// The engine says that a model still loads. False once that takes too long to believe.
    pub fn still_loads(&mut self, id: u64, now: f64) -> bool {
        let same = self.loading.take().filter(|l| l.item == id && now - l.asked < 6.0 * ASK_AGAIN_S);
        let since = same.map_or(now, |l| l.since);
        let waits = now - since < LOADING_LIMIT_S;
        self.loading = waits.then_some(Loading { item: id, since, asked: now });
        waits
    }

    /// The engine has just said so of an item, whatever its status shows.
    fn waits_for_loading(&self) -> bool {
        self.refused && self.loading.is_some()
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

    fn full(&self) -> bool {
        self.items.iter().filter(|i| i.can_go()).count() >= KEEP_FINISHED
    }

    fn drop_oldest_finished(&mut self) {
        let mut extra = self.items.iter().filter(|i| i.can_go()).count().saturating_sub(KEEP_FINISHED);
        self.keep(|i| {
            let drop = extra > 0 && i.can_go();
            extra -= usize::from(drop);
            !drop
        });
    }
}

pub fn add(s: &mut AppState, new: New) -> u64 {
    let alone = no_texts(s);
    let id = s.queue.add(new, history::now_unix());
    if alone {
        play_last_next(s);
    }
    if s.queue.open() > 1 || held_back(s) {
        say_added(s);
    }
    id
}

pub(super) fn say_added(s: &mut AppState) {
    let waiting = s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
    shell::toast(s, Tone::Neutral, tf("queue.added", &[("n", &waiting)]));
}

/// The queue plays only texts, so nothing else keeps a text from being the next to play.
fn no_texts(s: &AppState) -> bool {
    let open = |i: &Item| i.kind == Kind::Speak && matches!(i.status, Status::Waiting | Status::Running);
    !s.queue.items.iter().any(open)
}

pub fn retry(s: &mut AppState, id: u64) {
    if !s.queue.get(id).is_some_and(|item| jobs::not_again(s, item).is_none()) {
        return;
    }
    let alone = no_texts(s);
    book::samples::asked_again(s, id);
    s.queue.retry(id);
    if alone && !no_texts(s) {
        play_last_next(s);
    }
}

pub fn retry_failed(s: &mut AppState) {
    let failed: Vec<u64> = s.queue.items.iter().filter(|i| i.status == Status::Failed).map(|i| i.id).collect();
    for id in failed {
        retry(s, id);
    }
}

/// The queue starts nothing now, however many items wait.
fn held_back(s: &AppState) -> bool {
    s.queue.paused || modules::busy_job(s).is_some()
}

/// What is added now waits its turn.
pub(super) fn waits_turn(s: &AppState) -> bool {
    s.queue.open() > 0 || held_back(s)
}

/// The last item is the only one to make: it is the next to play, unless an item of the queue plays now.
fn play_last_next(s: &mut AppState) {
    let playing = s.playbar.now.as_ref().filter(|n| n.status == playbar::Status::Playing);
    let (plays, item_plays) = (playing.is_some(), playing.is_some_and(|n| n.item.is_some()));
    if item_plays || !s.settings.autoplay {
        return;
    }
    s.queue.cursor = s.queue.items.iter().rev().nth(1).map(|i| i.id);
    s.playbar.listening = true;
    if !(plays && held_back(s)) {
        shell::stop_audio(s);
    }
}

pub fn pump(s: &mut AppState) -> bool {
    if s.queue.paused
        || s.queue.refused
        || !matches!(s.shell.engine, EngineStatus::Ready { .. })
        || s.queue.running().is_some()
        || modules::busy_job(s).is_some()
        || receiver::on(s)
    {
        return false;
    }
    let mut changed = false;
    while let Some(item) = s.queue.first_waiting().and_then(|id| s.queue.get(id)).cloned() {
        let started = match item.kind {
            Kind::Speak => speak::start(s, &item),
            Kind::Book => book::turn::begin(s, &item),
            kind => jobs::maker(kind).is_some_and(|maker| (maker.begin)(s, &item)),
        };
        if started {
            s.queue.started(item.id);
            return true;
        }
        // An item that cannot be made has failed by now, and the next one gets the turn.
        if s.queue.first_waiting() == Some(item.id) {
            break;
        }
        changed = true;
    }
    changed
}

/// Written before it returns: the app is about to close.
pub fn save_now(s: &mut AppState) {
    let own = s.queue.place.as_ref().map(|place| place.path.clone());
    let path = || if s.shell.scripted() { own } else { store::path() };
    if let Some((place, file)) = s.queue.take_save(path) {
        store::save_last(place, file);
    }
}

pub fn asks_again_at(s: &AppState) -> Option<f64> {
    s.queue.ask_at
}

pub fn settle(s: &mut AppState) -> bool {
    let mut read = !s.shell.scripted() && s.queue.follow(&s.shell.data_dir, store::path);
    read |= train::turn::listed(s);
    if s.queue.ask_at.is_some_and(|at| at <= s.shell.now) {
        s.queue.refused = false;
    }
    let started = pump(s);
    s.queue.ask_at = s.queue.refused.then(|| s.queue.ask_at.unwrap_or(s.shell.now + ASK_AGAIN_S));
    if !s.shell.scripted()
        && let Some((place, file)) = s.queue.take_save(store::path)
    {
        store::save_in_background(place, file, || events::post_quietly(|s| s.queue.not_saved()));
    }
    read || started
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    if matches!(msg, EngineMsg::Event(_) | EngineMsg::Ready(_)) {
        s.queue.refused = false;
    }
    let ends = |ev: &crate::engine::protocol::Event| !ev.event.ends_with("progress");
    if s.queue.full() && matches!(msg, EngineMsg::Event(ev) if ends(ev)) {
        redub::turn::keep_lines(s);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;

    pub(in crate::ui) fn new(text: &str) -> New {
        New {
            text: text.into(),
            voice_id: "v".into(),
            voice: "V".into(),
            lang: "en".into(),
            preset: String::new(),
            params: json!({ "text": text }),
            accent: None,
        }
    }
    fn made() -> Made {
        Made {
            path: "/o/a.mp3".into(),
            play: "/o/a.wav".into(),
            duration_s: 3.0,
            elapsed_s: Some(1.0),
            personal: false,
            made_by: None,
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
    fn a_waiting_item_made_next_goes_before_the_others_that_wait() {
        let mut q = QueueState::default();
        for text in ["done", "running", "a", "b", "c"] {
            q.add(new(text), 1.0);
        }
        q.started(1);
        q.done(1, made());
        q.started(2);
        q.cursor = Some(2);
        q.load(q.file());
        q.cursor = Some(2);
        for id in [1, 2, 3, 99] {
            q.make_next(id);
            assert_eq!((texts(&q), q.dirty), (vec!["done", "running", "a", "b", "c"], false), "{id}");
        }
        q.make_next(5);
        assert_eq!((texts(&q), q.dirty), (vec!["done", "running", "c", "a", "b"], true));
        assert_eq!((q.cursor, q.first_waiting()), (Some(2), Some(5)));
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

    fn texts(q: &QueueState) -> Vec<&str> {
        q.items.iter().map(|i| i.text.as_str()).collect()
    }

    #[test]
    fn another_folder_brings_its_queue_and_keeps_what_was_added_in_this_run() {
        let (first, second) = (store::Folder::new("first"), store::Folder::new("second"));
        let mut old = QueueState::default();
        old.add(new("old"), 1.0);
        first.write(&serde_json::to_string(&old.file()).unwrap());
        let mut picked = QueueState::default();
        picked.add(new("theirs"), 2.0);
        second.write(&serde_json::to_string(&picked.file()).unwrap());

        let mut q = QueueState::default();
        q.read(first.path());
        assert_eq!((texts(&q), q.dirty), (vec!["old"], false));
        let mine = q.add(new("mine"), 3.0);
        q.set_paused(true);
        q.read(second.path());
        assert_eq!((texts(&q), q.dirty, q.paused), (vec!["theirs", "mine"], true, true));
        assert_eq!(q.get(mine).unwrap().text, "mine", "its job knows it by this id");
        let next = q.add(new("next"), 4.0);
        let mut ids: Vec<u64> = q.items.iter().map(|i| i.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!((ids.len(), q.get(next).unwrap().text.as_str()), (3, "next"));
    }

    #[test]
    fn the_cursor_stays_on_an_item_of_this_run_when_the_folder_changes() {
        for (on_mine, after) in [(true, "mine"), (false, "ended")] {
            let (first, second) = (store::Folder::new("cursor-one"), store::Folder::new("cursor-two"));
            saved(&first, "old");
            saved(&second, "theirs");
            let mut q = QueueState::default();
            q.read(first.path());
            let (mine, ended) = (q.add(new("mine"), 2.0), q.add(new("ended"), 3.0));
            q.stopped(mine);
            q.stopped(ended);
            q.cursor = Some(if on_mine { mine } else { 1 });
            q.read(second.path());
            assert_eq!(q.get(q.cursor.unwrap()).unwrap().text, after);
        }
    }

    fn saved(folder: &store::Folder, text: &str) {
        let mut q = QueueState::default();
        q.add(new(text), 1.0);
        folder.write(&serde_json::to_string(&q.file()).unwrap());
    }

    #[test]
    fn the_queue_is_read_again_only_when_the_folder_changes() {
        let (first, second) = (store::Folder::new("one"), store::Folder::new("two"));
        saved(&first, "first");
        saved(&second, "second");
        let mut q = QueueState::default();
        assert!(q.follow(&first.dir(), || Some(first.path())));
        assert!(!q.follow(&first.dir(), || panic!("looked up with nothing to save")));
        q.set_paused(true);
        assert!(!q.follow(&first.dir(), || Some(first.path())));
        assert!(q.take_save(|| Some(second.path())).is_none() && q.dirty, "never over a queue that was not read");
        assert!(q.take_save(|| Some(first.path())).is_some() && !q.dirty);

        assert!(q.follow(&second.dir(), || Some(second.path())));
        assert_eq!(texts(&q), ["second"]);
    }

    #[test]
    fn a_folder_that_was_away_does_not_bring_removed_items_back() {
        let (folder, fallback) = (store::Folder::new("away"), store::Folder::new("fallback"));
        saved(&folder, "a");
        let mut q = QueueState::default();
        q.follow(&folder.dir(), || Some(folder.path()));
        q.remove(1);
        assert!(!q.follow(&fallback.dir(), || None));
        assert!(q.take_save(|| None).is_none() && q.dirty);

        assert!(!q.follow(&folder.dir(), || Some(folder.path())));
        assert!(q.items.is_empty());
        let (place, file) = q.take_save(|| Some(folder.path())).unwrap();
        assert!(place.path == folder.path() && file.items.is_empty());
    }

    #[test]
    fn a_queue_that_moved_with_its_folder_is_not_doubled() {
        let (from, to) = (store::Folder::new("from"), store::Folder::new("to"));
        let mut q = QueueState::default();
        q.read(from.path());
        q.add(new("a"), 1.1);
        q.add(new("b"), 2.2);
        to.write(&serde_json::to_string(&q.file()).unwrap());
        q.remove(2);
        q.read(to.path());
        assert_eq!((texts(&q), q.dirty), (vec!["a"], true));
    }

    #[test]
    fn a_folder_without_a_readable_queue_takes_the_one_in_memory() {
        let (from, to, damaged) = (store::Folder::new("held"), store::Folder::new("none"), store::Folder::new("bad"));
        let mut old = QueueState::default();
        old.add(new("a"), 1.0);
        from.write(&serde_json::to_string(&old.file()).unwrap());
        damaged.write("{");
        let mut q = QueueState::default();
        q.read(from.path());
        for folder in [to, damaged] {
            q.dirty = false;
            q.read(folder.path());
            assert_eq!((texts(&q), q.dirty), (vec!["a"], true));
        }
    }

    #[test]
    fn every_change_is_to_be_saved_and_a_loaded_queue_is_not() {
        let changes: [fn(&mut QueueState); 10] = [
            |q| {
                q.add(new("b"), 2.0);
            },
            |q| q.started(1),
            |q| q.put_back(1),
            |q| q.done(1, made()),
            |q| q.failed(1, "no".into()),
            |q| q.stopped(1),
            |q| q.interrupted(1, "stopped".into()),
            |q| q.set_paused(true),
            |q| q.out_of_memory(1, "no room".into()),
            |q| q.remove(1),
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

    fn engine(tts: &str, rvc: &str) -> AppState {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.shell.set_engine(EngineStatus::Ready { device: None, tts: Some(tts.into()), rvc: Some(rvc.into()) });
        s
    }

    fn ready() -> AppState {
        engine("ready", "ready")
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
    fn a_made_item_keeps_the_model_that_the_engine_names() {
        for (data, wanted) in
            [(json!({ "path": "/o/a.wav", "model": "holos" }), Some("holos")), (json!({ "path": "/o/a.wav" }), None)]
        {
            let mut s = ready();
            let id = add(&mut s, new("a"));
            pump(&mut s);
            answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
            speak::on_engine(&mut s, &event("tts.done", "job-1", data));
            assert_eq!((status(&s, id), s.queue.get(id).unwrap().made_by.as_deref()), (Status::Done, wanted));
        }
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
        for (code, reason, tts, rvc) in [
            ("busy", "generation", "ready", "ready"),
            ("busy", "book", "ready", "ready"),
            ("not_ready", "loading", "loading", "ready"),
            ("not_ready", "loading", "ready", "loading"),
            ("not_ready", "paused", "ready", "ready"),
        ] {
            let mut s = engine(tts, rvc);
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

    /// Seconds until the item fails, while the engine refuses it for `reason`; `None` when it still waits after a day.
    fn gives_up_after(s: &mut AppState, a: u64, reason: &str) -> Option<f64> {
        let start = s.shell.now;
        while s.shell.now - start < 86400.0 {
            settle(s);
            let asked = asked(s).len() as u64;
            if s.queue.running().is_some() {
                answer(s, asked, Err(refusal("not_ready", Some(reason))));
            }
            if status(s, a) == Status::Failed {
                return Some(s.shell.now - start);
            }
            s.shell.now += 5.0;
        }
        None
    }

    #[test]
    fn a_model_that_loads_is_waited_for_far_longer_than_any_loads_and_not_for_ever() {
        for (tts, rvc) in [("ready", "ready"), ("ready", "missing"), ("loading", "ready")] {
            let mut s = engine(tts, rvc);
            let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
            let gave_up = gives_up_after(&mut s, a, "loading").unwrap();
            assert!((1800.0..1900.0).contains(&gave_up), "{tts} {rvc}: {gave_up}");
            assert_eq!(s.queue.get(a).unwrap().error, Some(t("speak.still_loading")));
            assert_eq!(s.shell.toasts.last().unwrap().text, t("speak.still_loading"));
            s.queue.stopped(b);
            s.queue.retry(a);
            assert!(gives_up_after(&mut s, a, "loading").unwrap() >= 1800.0, "Try again waits as long");
        }
    }

    #[test]
    fn a_training_that_the_app_knows_of_is_waited_for_to_its_end() {
        let mut s = engine("paused", "ready");
        let a = add(&mut s, new("a"));
        assert_eq!(gives_up_after(&mut s, a, "paused"), None);
        let mut s = engine("ready", "ready");
        let a = add(&mut s, new("a"));
        assert!(gives_up_after(&mut s, a, "paused").unwrap() >= 1800.0);
    }

    #[test]
    fn two_loadings_apart_are_not_one_long_one() {
        let mut s = engine("ready", "ready");
        let a = add(&mut s, new("a"));
        for _ in 0..3 {
            pump(&mut s);
            let asked = asked(&s).len() as u64;
            answer(&mut s, asked, Err(refusal("not_ready", Some("loading"))));
            assert_eq!(status(&s, a), Status::Waiting);
            s.shell.now += 1000.0;
            s.queue.refused = false;
        }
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

    const NO_ROOM: &str = "VoxCPM2 cannot run now: there is not enough free RAM for it.";

    fn runs_out_of_memory(s: &mut AppState, event_name: &str) {
        assert!(pump(s));
        let id = asked(s).len() as u64;
        answer(s, id, Ok(json!({ "job": "job-1" })));
        speak::on_engine(s, &event(event_name, "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
    }

    #[test]
    fn an_item_that_does_not_fit_in_memory_waits_in_its_place_and_pauses_the_queue() {
        for event_name in ["tts.error", "job.error"] {
            let mut s = ready();
            let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
            for _ in 0..=MAX_STARTS {
                runs_out_of_memory(&mut s, event_name);
                assert_eq!((status(&s, a), s.queue.get(a).unwrap().starts), (Status::Waiting, 0), "{event_name}");
                assert_eq!((s.queue.first_waiting(), status(&s, b)), (Some(a), Status::Waiting));
                assert!(s.queue.paused && !s.speak.is_generating() && !pump(&mut s));
                assert_eq!(s.queue.paused_why(), Some(NO_ROOM));
                assert_eq!(s.queue.get(a).unwrap().error.as_deref(), Some(NO_ROOM));
                assert_eq!(s.shell.toasts.last().unwrap().text, NO_ROOM);
                s.queue.set_paused(false);
                assert_eq!((s.queue.paused_why(), s.queue.get(a).unwrap().error.as_deref()), (None, None));
            }
            assert!(pump(&mut s));
            assert_eq!(s.queue.running(), Some(a));
        }
    }

    fn is_made(s: &mut AppState) {
        let id = asked(s).len() as u64;
        answer(s, id, Ok(json!({ "job": "job-1" })));
        speak::on_engine(s, &event("tts.done", "job-1", json!({ "path": "/o/a.wav" })));
    }

    /// The queue with a text for each language and model, on an engine that has these models installed.
    fn with_models(installed: &[&str], texts: &[(&str, &str)]) -> (AppState, Vec<u64>) {
        let mut s = ready();
        speak::demo_models(&mut s);
        s.shell.speech_models.retain(|m| installed.contains(&m.id.as_str()));
        let mut ids = Vec::new();
        for (lang, model) in texts {
            let (exact, model) = (*model == "holos", if *model == "holos" { "auto" } else { model });
            let params = json!({ "model": model, "exact_stress": exact });
            ids.push(add(&mut s, New { lang: (*lang).into(), params, ..new("a") }));
        }
        (s, ids)
    }

    #[test]
    fn a_text_that_does_not_fit_in_memory_fails_when_another_text_needs_another_model() {
        let (mut s, ids) = with_models(&["voxcpm", "zonos"], &[("en", "voxcpm"), ("en", "zonos")]);
        let (a, b) = (ids[0], ids[1]);
        runs_out_of_memory(&mut s, "tts.error");
        assert_eq!((status(&s, a), s.queue.get(a).unwrap().error.as_deref()), (Status::Failed, Some(NO_ROOM)));
        assert_eq!((s.queue.paused, s.queue.paused_why()), (false, None));

        s.queue.items[0].added = 1.0;
        let mut restarted = QueueState::default();
        restarted.load(serde_json::from_value(json!(s.queue.file())).unwrap());
        assert_eq!((restarted.paused, restarted.get(a), restarted.first_waiting()), (false, s.queue.get(a), Some(b)));

        s.queue.memory_eased(a);
        s.queue.memory_said_again();
        assert_eq!((status(&s, a), s.queue.get(a).unwrap().error.as_deref()), (Status::Failed, Some(NO_ROOM)));
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(b));
        retry_failed(&mut s);
        assert_eq!((status(&s, a), &s.queue.get(a).unwrap().error), (Status::Waiting, &None));
        is_made(&mut s);
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(a));
    }

    #[test]
    fn a_users_pause_stays_when_the_text_that_does_not_fit_fails() {
        let (mut s, ids) = with_models(&["voxcpm", "zonos"], &[("en", "voxcpm"), ("en", "zonos")]);
        pump(&mut s);
        answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
        s.queue.set_paused(true);
        speak::on_engine(&mut s, &event("tts.error", "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
        assert_eq!((status(&s, ids[0]), s.queue.paused, s.queue.paused_why()), (Status::Failed, true, None));
        assert!(!pump(&mut s));
        s.queue.set_paused(false);
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(ids[1]));
    }

    #[test]
    fn the_queue_pauses_for_memory_only_when_all_that_waits_needs_the_same_model() {
        let all: &[&str] = &["omnivoice", "voxcpm", "chatterbox", "zonos", "dots", "qwen"];
        let (en_auto, uk_auto) = (("en", "auto"), ("uk", "auto"));
        for (installed, texts, said, pauses) in [
            (all, vec![("en", "zonos"), ("uk", "zonos"), ("en", "zonos")], None, true),
            (all, vec![("en", "zonos"), ("en", "zonos"), ("en", "voxcpm")], None, false),
            (all, vec![("en", "voxcpm"), en_auto], None, false),
            // Auto takes another model once the first ran out of memory, when one speaks the language.
            (all, vec![en_auto, en_auto], None, false),
            (&["omnivoice"], vec![en_auto, uk_auto], None, true),
            (&["omnivoice"], vec![("en", "omnivoice"), en_auto], None, true),
            (&["omnivoice", "voxcpm"], vec![uk_auto, uk_auto], None, true),
            (&["omnivoice", "voxcpm"], vec![uk_auto, en_auto], None, false),
            // HolosTTS reads Ukrainian with exact stress.
            (all, vec![("uk", "holos"), ("uk", "holos")], None, true),
            (&["omnivoice"], vec![("uk", "omnivoice"), ("uk", "holos")], None, false),
            // What the engine said counts more than what the app expects of Auto.
            (all, vec![en_auto, ("en", "zonos")], Some("zonos"), true),
            (all, vec![en_auto, ("en", "omnivoice")], Some("zonos"), false),
        ] {
            let (mut s, ids) = with_models(installed, &texts);
            pump(&mut s);
            answer(&mut s, 1, Ok(json!({ "job": "job-1", "model": said })));
            speak::on_engine(&mut s, &event("tts.error", "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
            let ended = if pauses { Status::Waiting } else { Status::Failed };
            assert_eq!((s.queue.paused, status(&s, ids[0])), (pauses, ended), "{texts:?} {said:?} of {installed:?}");
        }
    }

    #[test]
    fn texts_for_a_model_that_does_not_fit_never_block_those_for_a_smaller_one() {
        let (big, small) = (("en", "voxcpm"), ("en", "zonos"));
        let (mut s, ids) = with_models(&["voxcpm", "zonos"], &[big, small, big, big, small, big]);
        for (n, id) in ids.iter().enumerate() {
            if n % 3 == 1 {
                assert!(pump(&mut s));
                assert_eq!(s.queue.running(), Some(*id));
                is_made(&mut s);
                assert_eq!(status(&s, *id), Status::Done, "{n}");
            } else {
                runs_out_of_memory(&mut s, "tts.error");
                assert_eq!((status(&s, *id), s.queue.paused), (Status::Failed, false), "{n}");
            }
        }
        assert_eq!(s.queue.open(), 0);
    }

    #[test]
    fn a_request_refused_for_memory_pauses_the_queue_too() {
        let mut s = ready();
        let (a, _) = (add(&mut s, new("a")), add(&mut s, new("b")));
        pump(&mut s);
        answer(&mut s, 1, Err(EngineError::new("no_memory", NO_ROOM)));
        assert_eq!((status(&s, a), s.queue.paused_why()), (Status::Waiting, Some(NO_ROOM)));
    }

    #[test]
    fn a_lone_item_that_does_not_fit_in_memory_fails_and_the_next_text_is_made() {
        let mut s = ready();
        let done = add(&mut s, new("done"));
        s.queue.stopped(done);
        let a = add(&mut s, new("a"));
        runs_out_of_memory(&mut s, "tts.error");
        let item = s.queue.get(a).unwrap();
        assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some(NO_ROOM)));
        assert_eq!((s.queue.paused, s.queue.paused_why()), (false, None));
        assert_eq!(s.shell.toasts.last().unwrap().text, NO_ROOM);
        let b = add(&mut s, new("with another model"));
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(b));
    }

    #[test]
    fn a_text_added_while_a_lone_item_is_made_keeps_that_item_from_failing_for_memory() {
        let mut s = ready();
        let a = add(&mut s, new("a"));
        pump(&mut s);
        answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
        let b = add(&mut s, new("b"));
        speak::on_engine(&mut s, &event("tts.error", "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
        assert_eq!((status(&s, a), status(&s, b)), (Status::Waiting, Status::Waiting));
        assert_eq!((pump(&mut s), s.queue.paused_why()), (false, Some(NO_ROOM)));
    }

    #[test]
    fn an_item_that_starts_has_no_reason_from_before() {
        let mut s = ready();
        let (a, _) = (add(&mut s, new("a")), add(&mut s, new("b")));
        runs_out_of_memory(&mut s, "tts.error");
        // As a queue file can have it: the reason, and no pause.
        s.queue.paused = false;
        assert!(pump(&mut s) && s.queue.get(a).unwrap().error.is_none());
        speak::on_engine(&mut s, &EngineMsg::Exited { code: Some(1), stderr_tail: String::new() });
        assert_eq!((status(&s, a), &s.queue.get(a).unwrap().error), (Status::Waiting, &None));
    }

    #[test]
    fn a_users_pause_stays_the_users_when_the_running_item_runs_out_of_memory() {
        let begun = |others: bool| {
            let mut s = ready();
            let a = add(&mut s, new("a"));
            let b = others.then(|| add(&mut s, new("b")));
            pump(&mut s);
            answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
            s.queue.set_paused(true);
            speak::on_engine(&mut s, &event("tts.error", "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
            assert_eq!((s.queue.paused, s.queue.paused_why()), (true, None));
            (s, a, b)
        };
        let (mut s, a, _) = begun(true);
        assert_eq!((status(&s, a), s.queue.get(a).unwrap().error.as_deref()), (Status::Waiting, Some(NO_ROOM)));
        s.queue.set_paused(false);
        assert_eq!(s.queue.get(a).unwrap().error, None);
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(a), "one Resume is enough");

        let (mut s, a, b) = begun(true);
        s.queue.memory_eased(a);
        assert_eq!((s.queue.paused, s.queue.get(a).unwrap().error.as_deref()), (true, None));
        s.queue.remove(a);
        assert!(s.queue.paused && !pump(&mut s) && s.queue.first_waiting() == b);

        let (s, a, _) = begun(false);
        assert_eq!(status(&s, a), Status::Failed);
    }

    #[test]
    fn a_pause_for_memory_ends_with_the_item_it_paused_at_and_no_other() {
        let paused = || {
            let mut s = ready();
            let ids = ["a", "b", "c"].map(|text| add(&mut s, new(text)));
            runs_out_of_memory(&mut s, "tts.error");
            (s, ids)
        };
        let (mut s, [a, b, _]) = paused();
        s.queue.memory_eased(b);
        s.queue.remove(b);
        assert_eq!((s.queue.paused, s.queue.paused_why()), (true, Some(NO_ROOM)));
        s.queue.dirty = false;
        s.queue.memory_eased(a);
        assert_eq!((s.queue.paused, s.queue.paused_why(), s.queue.dirty), (false, None, true));
        assert_eq!(s.queue.get(a).unwrap().error, None);
        assert!(pump(&mut s));
        assert_eq!(s.queue.running(), Some(a));

        let (mut s, [a, b, c]) = paused();
        s.queue.remove(b);
        s.queue.remove(c);
        assert!(s.queue.paused);
        s.queue.remove(a);
        assert_eq!((s.queue.paused, s.queue.paused_why(), s.queue.items.len()), (false, None, 0));
    }

    #[test]
    fn a_reason_about_memory_follows_the_apps_language() {
        use crate::i18n::{Lang, set_for_thread};
        for by_user in [false, true] {
            set_for_thread(Lang::En);
            let mut s = ready();
            let (a, b) = (add(&mut s, new("a")), add(&mut s, new("b")));
            pump(&mut s);
            answer(&mut s, 1, Ok(json!({ "job": "job-1" })));
            s.queue.set_paused(by_user);
            speak::on_engine(&mut s, &event("tts.error", "job-1", json!({ "code": "no_memory", "message": NO_ROOM })));
            s.queue.dirty = false;
            set_for_thread(Lang::Uk);
            shell::language_changed(&mut s);
            let why = t("errors.no_memory");
            assert_eq!(s.queue.paused_why(), (!by_user).then_some(why.as_str()));
            assert_eq!((s.queue.get(a).unwrap().error.as_ref(), &s.queue.get(b).unwrap().error), (Some(&why), &None));
            assert!(s.queue.dirty);
        }
        set_for_thread(Lang::En);
    }

    #[test]
    fn a_users_pause_joined_with_a_pause_for_memory_is_the_users() {
        let folder = store::Folder::new("both-paused");
        for user_first in [false, true] {
            let mut s = ready();
            add(&mut s, new("a"));
            add(&mut s, new("b"));
            runs_out_of_memory(&mut s, "tts.error");
            let mut other = QueueState::default();
            other.add(new("c"), 1.0);
            other.set_paused(true);
            let (saved, mut q) = if user_first { (other, s.queue) } else { (s.queue, other) };
            folder.write(&serde_json::to_string(&saved.file()).unwrap());
            q.read(folder.path());
            assert_eq!((q.items.len(), q.paused, q.paused_why()), (3, true, None), "{user_first}");
        }
    }

    #[test]
    fn a_sentence_about_memory_with_another_code_fails_the_item() {
        let mut s = ready();
        let a = add(&mut s, new("a"));
        pump(&mut s);
        answer(&mut s, 1, Err(EngineError::new("internal", NO_ROOM)));
        assert_eq!((status(&s, a), s.queue.paused), (Status::Failed, false));
    }

    #[test]
    fn a_pause_for_memory_and_its_reason_are_saved_and_a_users_pause_has_none() {
        let mut s = ready();
        add(&mut s, new("a"));
        add(&mut s, new("b"));
        s.queue.set_paused(true);
        assert_eq!((s.queue.paused, s.queue.paused_why()), (true, None));
        s.queue.set_paused(false);
        runs_out_of_memory(&mut s, "tts.error");
        let text = serde_json::to_string(&s.queue.file()).unwrap();
        let mut q = QueueState::default();
        q.load(serde_json::from_str(&text).unwrap());
        assert_eq!((q.paused, q.paused_why()), (true, Some(NO_ROOM)));

        let mut old: Value = serde_json::from_str(&text).unwrap();
        old.as_object_mut().unwrap().remove("paused_why");
        q.load(serde_json::from_value(old).unwrap());
        assert_eq!((q.paused, q.paused_why()), (true, None), "a queue saved before reasons were");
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
    fn the_computer_stays_awake_only_while_an_item_is_made() {
        let awake = |s: &mut AppState| {
            let mut asked = false;
            s.shell.work.update(false, || unreachable!());
            s.shell.work.update(true, || {
                asked = true;
                std::sync::mpsc::channel().0
            });
            asked
        };
        let hear = |s: &mut AppState, msg: EngineMsg| shell::engine_says(s, &msg);
        let done = || event("tts.done", "job-1", json!({ "path": "/o/a.wav", "duration_s": 2.0 }));
        let mut s = ready();
        for text in ["a", "b", "c"] {
            add(&mut s, new(text));
        }
        assert!(!awake(&mut s), "nothing is made yet");
        pump(&mut s);
        assert!(awake(&mut s));
        let id = asked(&s).len() as u64;
        hear(&mut s, EngineMsg::Response { id, result: Ok(json!({ "job": "job-1" })) });
        s.queue.set_paused(true);
        assert!(awake(&mut s), "the item of a paused queue is still being made");
        hear(&mut s, done());
        pump(&mut s);
        assert!(!awake(&mut s), "paused");

        s.queue.set_paused(false);
        pump(&mut s);
        let id = asked(&s).len() as u64;
        hear(&mut s, EngineMsg::Response { id, result: Err(EngineError::new("busy", "x")) });
        assert_eq!((s.queue.running(), awake(&mut s)), (None, false), "it waits for other work");

        hear(&mut s, event("models", "", json!({})));
        pump(&mut s);
        let id = asked(&s).len() as u64;
        hear(&mut s, EngineMsg::Response { id, result: Ok(json!({ "job": "job-2" })) });
        assert!(awake(&mut s));
        hear(&mut s, event("tts.error", "job-2", json!({ "code": "internal", "message": "No." })));
        assert!(!awake(&mut s), "it failed");
    }

    #[test]
    fn a_test_run_starts_items_but_neither_reads_nor_saves_the_queue() {
        let mut s = ready();
        add(&mut s, new("a"));
        assert!(settle(&mut s));
        assert!(!s.queue.loaded && s.queue.dirty && s.speak.is_generating());
    }
}
