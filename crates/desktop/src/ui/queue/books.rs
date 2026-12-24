use super::{Item, Kind, QueueState, Status};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TEXTS: &str = "queue-books";

/// The engine's method that a book's turn begins with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    #[serde(rename = "book.start")]
    Start,
    #[serde(rename = "book.add")]
    Add,
    #[serde(rename = "book.resume")]
    Resume,
    #[serde(rename = "book.reread")]
    Reread,
}

impl Step {
    pub fn method(self) -> &'static str {
        match self {
            Step::Start => "book.start",
            Step::Add => "book.add",
            Step::Resume => "book.resume",
            Step::Reread => "book.reread",
        }
    }
}

/// The sample that a role's voice is made from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Awaited {
    pub item: u64,
    /// The voice, once the item has made it.
    pub voice: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Book {
    pub step: Step,
    /// The engine's id of the book, once it has one.
    pub id: Option<String>,
    pub source: Option<PathBuf>,
    /// The request's `chapters`, until the app restarts; `text` is the file that holds them.
    pub chapters: Option<Arc<Value>>,
    pub text: Option<PathBuf>,
    /// The engine took the request: from then on the book is only resumed.
    pub begun: bool,
    pub interrupted: bool,
    pub audio_s: f32,
    /// By role, the voices that were still to be made when the book was added.
    pub awaits: BTreeMap<String, Awaited>,
    /// Of the chapters to read again and of new ones: their numbers in the file's list, which may have more chapters
    /// than the book.
    pub numbers: Vec<u32>,
    /// What a later version wrote.
    other: Map<String, Value>,
}

/// The file of an item's `chapters`, in the data folder.
pub(super) fn text_file(id: u64, now_unix: f64) -> PathBuf {
    format!("{TEXTS}/{id}-{:.0}.json", now_unix * 1000.0).into()
}

pub struct NewBook {
    pub step: Step,
    pub id: Option<String>,
    pub source: Option<PathBuf>,
    pub title: String,
    pub voice_id: String,
    pub voice: String,
    pub lang: String,
    pub preset: String,
    pub params: Value,
    pub chapters: Option<Value>,
    pub audio_s: f32,
    pub awaits: BTreeMap<String, Awaited>,
    pub numbers: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
enum BookKind {
    #[serde(rename = "book")]
    Book,
    /// A kind of its own: an app that knows only `book` would read it in the wrong voices.
    #[serde(rename = "book_voices")]
    AwaitsVoices,
    /// A kind of its own too: an app that knows one item for each book gives this one the events of the other.
    #[serde(rename = "book_more")]
    More,
}

impl BookKind {
    fn of(book: &Book) -> BookKind {
        match book.step {
            Step::Add | Step::Reread => BookKind::More,
            Step::Start | Step::Resume if book.awaits.is_empty() => BookKind::Book,
            Step::Start | Step::Resume => BookKind::AwaitsVoices,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Line {
    id: u64,
    kind: BookKind,
    status: Status,
    added: f64,
    /// The id of the item before it, 0 for none: its place in the file says nothing.
    #[serde(default)]
    after: Option<u64>,
    title: String,
    voice_id: String,
    voice: String,
    lang: String,
    #[serde(default)]
    preset: String,
    method: Step,
    params: Value,
    #[serde(default)]
    source: Option<PathBuf>,
    #[serde(default)]
    text: Option<PathBuf>,
    #[serde(default)]
    book: Option<String>,
    #[serde(default)]
    begun: bool,
    #[serde(default)]
    interrupted: bool,
    #[serde(default)]
    audio_s: f32,
    #[serde(default)]
    starts: u8,
    #[serde(default)]
    duration_s: f32,
    #[serde(default)]
    elapsed_s: Option<f32>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    awaits: BTreeMap<String, Awaited>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    numbers: Vec<u32>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Line {
    /// `None` for an item that is not a book.
    pub fn of(item: &Item, after: Option<u64>) -> Option<Line> {
        let (book, i) = (item.book.clone()?, item.clone());
        Some(Line {
            id: i.id,
            kind: BookKind::of(&book),
            status: i.status,
            added: i.added,
            after: Some(after.unwrap_or(0)),
            title: i.text,
            voice_id: i.voice_id,
            voice: i.voice,
            lang: i.lang,
            preset: i.preset,
            method: book.step,
            params: i.params,
            source: book.source,
            text: book.text,
            book: book.id,
            begun: book.begun,
            interrupted: book.interrupted,
            audio_s: book.audio_s,
            starts: i.starts,
            duration_s: i.duration_s,
            elapsed_s: i.elapsed_s,
            error: i.error,
            awaits: book.awaits,
            numbers: book.numbers,
            other: book.other,
        })
    }

    pub fn item(mut self) -> (Item, Option<u64>) {
        // Trial builds named the roles here, without the items that make their voices.
        let noted = self.params.as_object_mut().and_then(|p| p.remove("await_voices")).filter(|_| !self.begun);
        for role in noted.iter().flat_map(|roles| roles.as_array()).flatten().filter_map(Value::as_str) {
            self.awaits.entry(role.to_owned()).or_default();
        }
        let book = Book {
            step: self.method,
            id: self.book,
            source: self.source,
            chapters: None,
            text: self.text,
            begun: self.begun,
            interrupted: self.interrupted,
            audio_s: self.audio_s,
            awaits: self.awaits,
            numbers: self.numbers,
            other: self.other,
        };
        let item = Item {
            id: self.id,
            kind: Kind::Book,
            status: self.status,
            added: self.added,
            text: self.title,
            voice_id: self.voice_id,
            voice: self.voice,
            lang: self.lang,
            preset: self.preset,
            params: self.params,
            accent: None,
            starts: self.starts,
            path: None,
            play: None,
            duration_s: self.duration_s,
            elapsed_s: self.elapsed_s,
            personal: false,
            made_by: None,
            error: self.error,
            book: Some(book),
            job: None,
        };
        (item, self.after)
    }
}

/// Puts the others among the texts by the item each one follows, or by when it was added if that item is gone. An id
/// that comes twice stays with the first item that has it.
pub(super) fn in_order(texts: Vec<Item>, mut others: Vec<(Item, Option<u64>)>, next_id: &mut u64) -> Vec<Item> {
    struct Placed {
        id: u64,
        follows: Option<u64>,
        item: Item,
    }
    let mut placed: Vec<Placed> = texts.into_iter().map(|item| Placed { id: item.id, follows: None, item }).collect();
    others.sort_by(|(a, _), (b, _)| a.added.total_cmp(&b.added).then(a.id.cmp(&b.id)));
    while !others.is_empty() {
        let place = |after: Option<u64>| match after? {
            0 => Some(0),
            id => placed.iter().position(|p| p.id == id).map(|at| at + 1),
        };
        let known = others.iter().enumerate().find_map(|(n, (_, after))| place(*after).map(|at| (n, at)));
        let (n, mut at) = known.unwrap_or_else(|| {
            let added = others[0].0.added;
            (0, placed.iter().rposition(|p| p.item.added <= added).map_or(0, |at| at + 1))
        });
        let (item, after) = others.remove(n);
        let follows = after.filter(|_| known.is_some());
        while follows.is_some() && placed.get(at).is_some_and(|p| p.follows == follows) {
            at += 1;
        }
        placed.insert(at, Placed { id: item.id, follows, item });
    }
    let mut items: Vec<Item> = placed.into_iter().map(|p| p.item).collect();
    let mut seen = HashSet::new();
    for texts in [true, false] {
        for item in items.iter_mut().filter(|i| (i.kind == Kind::Speak) == texts) {
            if !seen.insert(item.id) {
                item.id = *next_id;
                *next_id = next_id.saturating_add(1);
                seen.insert(item.id);
            }
        }
    }
    items
}

impl Item {
    /// Its `chapters`, and the file that holds them.
    pub(super) fn texts(&self) -> Option<(Option<&Arc<Value>>, Option<&PathBuf>)> {
        match (&self.book, &self.job) {
            (Some(book), _) => Some((book.chapters.as_ref(), book.text.as_ref())),
            (_, Some(job)) => Some((job.chapters.as_ref(), job.text.as_ref())),
            _ => None,
        }
    }

    /// Chapters to read again, once the book is not being read: the book has another item for its reading.
    pub fn reads_again(&self) -> bool {
        self.unbegun(Step::Reread) && matches!(self.status, Status::Waiting | Status::Paused)
    }

    /// It has something to read that the rest of its book does not bring: chapters again, or new ones.
    pub fn reads_more(&self) -> bool {
        let new = self.unbegun(Step::Add) && matches!(self.status, Status::Waiting | Status::Paused);
        self.reads_again() || new
    }

    fn unbegun(&self, step: Step) -> bool {
        self.book.as_ref().is_some_and(|b| b.step == step && !b.begun)
    }

    /// It ended before its chapters were read, and only Try again or a new request for them brings them back.
    fn left_unread(&self, new: &NewBook) -> bool {
        let asked_anew = match new.step {
            Step::Add => self.unbegun(Step::Add),
            Step::Reread => self.unbegun(Step::Reread) && self.params["chapters"] == new.params["chapters"],
            Step::Start | Step::Resume => false,
        };
        let more = self.unbegun(Step::Add) || self.unbegun(Step::Reread);
        more && matches!(self.status, Status::Failed | Status::Stopped) && !asked_anew
    }

    fn is_book(&self, id: Option<&str>, source: Option<&Path>) -> bool {
        self.book.as_ref().is_some_and(|b| match (b.id.as_deref(), id) {
            (Some(own), Some(id)) => own == id,
            _ => source.is_some() && b.source.as_deref() == source,
        })
    }
}

impl QueueState {
    /// Adds a book, or puts it back in line: its earlier item goes, and a paused one runs next.
    pub fn put_book(&mut self, new: NewBook, now_unix: f64) -> u64 {
        let another = |i: &Item| new.id.is_none() && i.book.as_ref().is_some_and(|b| b.id.is_some());
        let stays = |i: &Item| i.reads_again() || new.step == Step::Resume && i.reads_more() || i.left_unread(&new);
        let of_it = |i: &Item| i.is_book(new.id.as_deref(), new.source.as_deref()) && !another(i) && !stays(i);
        // A paused book stays as it is until its chapters are read again.
        let held = |i: &Item| of_it(i) && i.status == Status::Paused && new.step != Step::Reread;
        let paused = self.items.iter().find(|i| held(i)).map(|i| i.id);
        self.keep(|i| !(held(i) || of_it(i) && i.status.finished()));
        let id = paused.unwrap_or(self.next_id);
        self.next_id = self.next_id.max(id + 1);
        let text = new.chapters.is_some().then(|| text_file(id, now_unix));
        self.items.push(Item {
            id,
            kind: Kind::Book,
            status: Status::Waiting,
            added: now_unix,
            text: new.title,
            voice_id: new.voice_id,
            voice: new.voice,
            lang: new.lang,
            preset: new.preset,
            params: new.params,
            accent: None,
            starts: 0,
            path: None,
            play: None,
            duration_s: 0.0,
            elapsed_s: None,
            personal: false,
            made_by: None,
            error: None,
            book: Some(Book {
                step: new.step,
                id: new.id,
                source: new.source,
                chapters: new.chapters.map(Arc::new),
                text,
                begun: false,
                interrupted: false,
                audio_s: new.audio_s,
                awaits: new.awaits,
                numbers: new.numbers,
                other: Map::new(),
            }),
            job: None,
        });
        self.dirty = true;
        if paused.is_some() {
            self.make_next(id);
        }
        id
    }

    /// A book that another program started: it is being read, and never waited here.
    pub fn adopt(&mut self, book: &str, mut new: NewBook, now_unix: f64) {
        let source = new.source.take();
        new.id = Some(book.to_owned());
        let id = self.put_book(new, now_unix);
        self.change_book(id, |b| b.source = source);
        self.goes_on(id, book);
    }

    /// The engine reads the item's book.
    pub fn goes_on(&mut self, id: u64, book: &str) {
        self.started(id);
        self.change_book(id, |b| b.interrupted = false);
        self.book_begun(id, book);
    }

    /// The item of a book, by the engine's id or, before the book has one, by its file: the one that runs, or else the
    /// last one.
    pub fn of_book(&self, id: Option<&str>, source: Option<&Path>) -> Option<&Item> {
        let its = |i: &&Item| i.is_book(id, source) && !i.reads_again();
        let runs = self.items.iter().find(|i| its(i) && i.status == Status::Running);
        let open = || self.items.iter().rev().find(|i| its(i) && !i.status.finished());
        let read = |i: &&Item| its(i) && !i.unbegun(Step::Reread);
        runs.or_else(open).or_else(|| self.items.iter().rev().find(read))
    }

    /// The items that read chapters of the book again.
    pub fn again<'a>(&'a self, book: &'a str) -> impl Iterator<Item = &'a Item> {
        self.items.iter().filter(move |i| i.reads_again() && i.is_book(Some(book), None))
    }

    /// The items that read chapters of the book which its other items do not bring.
    pub fn more<'a>(&'a self, book: &'a str) -> impl Iterator<Item = &'a Item> {
        self.items.iter().filter(move |i| i.reads_more() && i.is_book(Some(book), None))
    }

    fn set_all(&mut self, book: &str, status: Status, which: impl Fn(&Item) -> bool) {
        let its =
            |i: &&Item| matches!(i.status, Status::Waiting | Status::Paused) && i.is_book(Some(book), None) && which(i);
        let ids: Vec<u64> = self.items.iter().filter(its).map(|i| i.id).collect();
        for id in ids {
            self.change(id, |i| i.status = status);
        }
    }

    /// The book failed: its chapters keep their audio until it is read on.
    pub fn hold_again(&mut self, book: &str) {
        self.set_all(book, Status::Paused, Item::reads_again);
    }

    /// What the book's pause held goes on.
    pub fn release(&mut self, book: &str) {
        self.set_all(book, Status::Waiting, |_| true);
    }

    /// The book is cancelled, and all that waits for it with it.
    pub fn stop_book(&mut self, book: &str) {
        self.set_all(book, Status::Stopped, |_| true);
    }

    fn book_id(&self, id: u64) -> Option<String> {
        self.get(id)?.book.as_ref()?.id.clone()
    }

    /// The chapters that the item's request reads; `None` when their file is gone.
    pub fn chapters(&self, item: &Item) -> Option<Arc<Value>> {
        let (chapters, text) = item.texts()?;
        if let Some(chapters) = chapters {
            return Some(chapters.clone());
        }
        let folder = self.place.as_ref()?.path.parent()?;
        let text = folder.resolve(text?).ok()?.read().ok()?;
        serde_json::from_slice::<Value>(&text).ok().filter(Value::is_array).map(Arc::new)
    }

    /// The voices that the book is read with, as long as the user picks no other before the engine takes it.
    pub fn voices_made(&mut self, id: u64, params: Value, narrator: Option<(String, String)>) {
        self.change(id, |i| {
            i.params = params;
            if let Some((id, name)) = narrator {
                (i.voice_id, i.voice) = (id, name);
            }
        });
    }

    /// The books that wait for the voice of this item get it.
    pub fn voice_made(&mut self, item: u64, voice: &str) {
        self.change_awaited(|_, _, awaited| {
            if awaited.item == item {
                awaited.voice = Some(voice.to_owned());
            }
        });
    }

    /// The books of this file whose voice for the role was not made wait for another item.
    pub fn await_instead(&mut self, source: &Path, role: &str, item: u64) {
        self.change_awaited(|book, of, awaited| {
            if book == Some(source) && of == role && awaited.voice.is_none() {
                awaited.item = item;
            }
        });
    }

    fn change_awaited(&mut self, change: impl Fn(Option<&Path>, &str, &mut Awaited)) {
        for book in self.items.iter_mut().filter_map(|i| i.book.as_mut()) {
            for (role, awaited) in &mut book.awaits {
                change(book.source.as_deref(), role, awaited);
                self.dirty = true;
            }
        }
    }

    pub fn keep_chapters(&mut self, id: u64, chapters: Arc<Value>) {
        self.change(id, |i| {
            let own = i.book.as_mut().map(|b| &mut b.chapters).or(i.job.as_mut().map(|j| &mut j.chapters));
            if let Some(own) = own {
                *own = Some(chapters);
            }
        });
    }

    /// The engine took the item's request; the text is in the engine's own files from here on.
    pub fn book_begun(&mut self, id: u64, book: &str) {
        self.change_book(id, |b| {
            b.id = Some(book.to_owned());
            b.begun = true;
            (b.chapters, b.text) = (None, None);
            b.awaits.clear();
        });
        // The engine reads all that is not read yet, so nothing is left for a paused item of the book.
        self.keep(|i| i.id == id || i.status != Status::Paused || i.reads_more() || !i.is_book(Some(book), None));
        self.release(book);
    }

    pub fn book_paused(&mut self, id: u64, interrupted: bool) {
        self.change_book(id, |b| b.interrupted = interrupted);
        self.change(id, |i| (i.status, i.starts) = (Status::Paused, 0));
        if let Some(book) = self.book_id(id) {
            self.set_all(&book, Status::Paused, |_| true);
        }
    }

    pub fn book_done(&mut self, id: u64, duration_s: f32, elapsed_s: f32) {
        self.change(id, |i| {
            (i.status, i.duration_s, i.error) = (Status::Done, duration_s, None);
            i.elapsed_s = Some(elapsed_s).filter(|s| *s > 0.0);
        });
        if let Some(book) = self.book_id(id) {
            self.release(&book);
        }
        self.drop_oldest_finished();
    }

    /// A paused item runs next.
    pub fn go_on(&mut self, id: u64) {
        if self.get(id).is_some_and(|i| i.status == Status::Paused) {
            self.change_book(id, |b| b.interrupted = false);
            self.change(id, |i| i.status = Status::Waiting);
            self.make_next(id);
        }
    }

    pub fn forget_book(&mut self, book: &str) {
        self.keep(|i| i.status == Status::Running || !i.is_book(Some(book), None));
    }

    fn change_book(&mut self, id: u64, change: impl FnOnce(&mut Book)) {
        self.change(id, |i| {
            if let Some(book) = &mut i.book {
                change(book);
            }
        });
    }
}

#[cfg(test)]
pub(in crate::ui) mod tests {
    use super::super::{MAX_STARTS, store, store::by_the_released_version, tests::new};
    use super::*;
    use crate::engine::path::FullPath;
    use serde_json::json;

    pub fn book(name: &str) -> NewBook {
        NewBook {
            step: Step::Start,
            id: None,
            source: Some(format!("/books/{name}.epub").into()),
            title: name.into(),
            voice_id: "v".into(),
            voice: "V".into(),
            lang: "en".into(),
            preset: String::new(),
            params: json!({ "title": name, "voice_id": "v" }),
            chapters: Some(json!([{ "title": "One", "text": name }])),
            audio_s: 60.0,
            awaits: BTreeMap::new(),
            numbers: Vec::new(),
        }
    }

    pub(in crate::ui) fn names(q: &QueueState) -> Vec<&str> {
        q.items.iter().map(|i| i.text.as_str()).collect()
    }

    pub(in crate::ui) fn save(q: &mut QueueState, folder: &store::Folder) -> Value {
        q.follow(&folder.dir(), || Some(folder.path()));
        let (place, file) = q.take_save(|| Some(folder.path())).unwrap();
        store::save(&place, file).unwrap();
        serde_json::from_str(&folder.path().read_to_string().unwrap()).unwrap()
    }

    pub(in crate::ui) fn load(folder: &store::Folder) -> QueueState {
        let mut q = QueueState::default();
        q.read(folder.path());
        q
    }

    fn mixed() -> QueueState {
        let mut q = QueueState::default();
        q.add(new("a"), 1.0);
        q.put_book(book("B"), 2.0);
        q.add(new("c"), 3.0);
        q.put_book(book("D"), 4.0);
        q.put_book(book("E"), 5.0);
        q
    }

    #[test]
    fn a_book_comes_back_in_its_place_with_its_text() {
        let folder = store::Folder::new("book-back");
        let mut q = mixed();
        let saved = save(&mut q, &folder);
        let kinds: Vec<&str> = saved["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["speak", "speak", "book", "book", "book"], "as the released version writes them back");
        let mut line = saved["items"][2].clone();
        let text = line["text"].take();
        assert_eq!(text.as_str(), Some("queue-books/2-2000.json"));
        assert_eq!(
            line,
            json!({
                "id": 2, "kind": "book", "status": "waiting", "added": 2.0, "after": 1, "title": "B", "voice_id": "v",
                "voice": "V", "lang": "en", "preset": "", "method": "book.start",
                "params": { "title": "B", "voice_id": "v" }, "source": "/books/B.epub", "text": null, "book": null,
                "begun": false, "interrupted": false, "audio_s": 60.0, "starts": 0, "duration_s": 0.0,
                "elapsed_s": null, "error": null,
            })
        );
        let back = load(&folder);
        assert_eq!(names(&back), ["a", "B", "c", "D", "E"]);
        let item = back.get(2).unwrap();
        assert_eq!(*back.chapters(item).unwrap(), json!([{ "title": "One", "text": "B" }]));
        assert_eq!((item.status, &item.params, back.next_id), (Status::Waiting, &q.get(2).unwrap().params, 6));
    }

    #[test]
    fn a_text_gets_no_new_field() {
        let mut q = QueueState::default();
        q.add(new("a"), 1.0);
        let saved = json!(q.items[0]);
        let fields: Vec<&String> = saved.as_object().unwrap().keys().collect();
        let mut released = [
            "id",
            "kind",
            "status",
            "added",
            "text",
            "voice_id",
            "voice",
            "lang",
            "preset",
            "params",
            "accent",
            "starts",
            "path",
            "play",
            "duration_s",
            "elapsed_s",
            "personal",
            "made_by",
            "error",
        ];
        released.sort_unstable();
        let mut fields: Vec<&str> = fields.into_iter().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, released);
    }

    #[test]
    fn the_order_the_user_made_is_kept() {
        let folder = store::Folder::new("book-order");
        let mut q = mixed();
        q.make_next(5);
        q.make_next(4);
        save(&mut q, &folder);
        assert_eq!(names(&load(&folder)), ["D", "E", "a", "B", "c"]);
    }

    #[test]
    fn a_book_keeps_its_turn_after_the_released_version_had_the_file() {
        type Change = fn(&mut QueueState);
        let changes: [(Change, &[&str]); 4] = [
            (|_| (), &["a", "B", "c", "D", "E"]),
            (|q| _ = q.add(new("f"), 6.0), &["a", "B", "c", "D", "E", "f"]),
            (|q| q.remove(1), &["B", "c", "D", "E"]),
            (|q| q.keep(|i| i.kind != Kind::Speak), &["B", "D", "E"]),
        ];
        for (change, after) in changes {
            let folder = store::Folder::new("book-released");
            save(&mut mixed(), &folder);
            by_the_released_version(&folder, change);
            let q = load(&folder);
            assert_eq!(names(&q), after);
            assert!(q.items.iter().all(|i| i.id < q.next_id));
        }
    }

    #[test]
    fn a_repeated_id_is_given_to_one_item_only() {
        let folder = store::Folder::new("book-twice");
        save(&mut mixed(), &folder);
        by_the_released_version(&folder, |q| q.items[2].id = 4);
        let text = folder.path().read_to_string().unwrap().replace(r#""id":5"#, r#""id":2"#);
        folder.write(&text);
        let q = load(&folder);
        let ids: HashSet<u64> = q.items.iter().map(|i| i.id).collect();
        assert_eq!((q.items.len(), ids.len()), (5, 5), "{:?}", names(&q));
        assert_eq!(q.items.iter().find(|i| i.text == "c").unwrap().id, 4, "a text keeps its id");
        assert!(ids.iter().all(|id| *id < q.next_id));
    }

    #[test]
    fn fields_of_a_later_version_are_written_back() {
        let folder = store::Folder::new("book-fields");
        save(&mut mixed(), &folder);
        let text = folder.path().read_to_string().unwrap();
        folder.write(&text.replacen(r#""begun":false"#, r#""begun":false,"cover":{"z":1,"a":[2]}"#, 1));
        let mut q = load(&folder);
        q.make_next(2);
        q.set_paused(true);
        let saved = save(&mut q, &folder);
        assert_eq!(saved["items"][2]["cover"], json!({ "z": 1, "a": [2] }));
    }

    #[test]
    fn a_book_this_version_cannot_read_is_kept_as_it_is() {
        for (from, to) in [("book.start", "book.sing"), (r#""status":"waiting""#, r#""status":"dreaming""#)] {
            let folder = store::Folder::new("book-later");
            let mut q = QueueState::default();
            q.put_book(book("B"), 2.0);
            save(&mut q, &folder);
            let text = folder.path().read_to_string().unwrap().replace(from, to);
            folder.write(&text);
            let mut q = load(&folder);
            assert_eq!((q.items.len(), q.kept.len(), q.next_id), (0, 1, 2));
            q.set_paused(true);
            assert_eq!(save(&mut q, &folder)["items"], serde_json::from_str::<Value>(&text).unwrap()["items"]);
            assert_eq!(texts(&folder), 1, "its text may still be wanted");
        }
    }

    #[test]
    fn a_text_that_is_paused_is_no_item_of_this_version() {
        let mut q = QueueState::default();
        q.add(new("a"), 1.0);
        let text = json!(q.file()).to_string().replace("waiting", "paused");
        q.load(serde_json::from_str(&text).unwrap());
        assert_eq!((q.items.len(), q.kept.len()), (0, 1));
    }

    fn texts(folder: &store::Folder) -> usize {
        folder.dir().join("queue-books").read_dir().map_or(0, Iterator::count)
    }

    #[test]
    fn the_text_is_deleted_once_no_item_needs_it() {
        let folder = store::Folder::new("book-texts");
        let mut q = mixed();
        save(&mut q, &folder);
        assert_eq!(texts(&folder), 3);
        q.remove(2);
        q.started(4);
        q.book_begun(4, "d-1");
        save(&mut q, &folder);
        assert_eq!(texts(&folder), 1);
        let back = load(&folder);
        assert!(back.chapters(back.get(5).unwrap()).is_some());
        assert_eq!(back.chapters(back.get(4).unwrap()), None);
    }

    #[test]
    fn the_texts_of_a_queue_set_aside_stay() {
        let folder = store::Folder::new("book-aside");
        save(&mut mixed(), &folder);
        folder.write("{");
        let mut q = load(&folder);
        for _ in 0..2 {
            q.set_paused(!q.paused);
            save(&mut q, &folder);
        }
        assert_eq!(texts(&folder), 3);
    }

    #[test]
    fn a_book_whose_text_is_gone_stays_in_the_queue() {
        let folder = store::Folder::new("book-gone");
        save(&mut mixed(), &folder);
        folder.dir().join("queue-books").remove_dir_all().unwrap();
        let q = load(&folder);
        assert_eq!(names(&q), ["a", "B", "c", "D", "E"]);
        assert_eq!(q.chapters(q.get(2).unwrap()), None);
    }

    #[test]
    fn paths_in_the_data_folder_follow_it() {
        let (from, to) = (store::Folder::new("book-from"), store::Folder::new("book-to"));
        let mut q = QueueState::default();
        q.put_book(NewBook { source: Some(from.dir().join("imports/x.epub").to_path_buf()), ..book("B") }, 1.0);
        let saved = save(&mut q, &from);
        assert_eq!(saved["items"][0]["source"], "imports/x.epub");
        let name = PathBuf::from(saved["items"][0]["text"].as_str().unwrap());
        to.dir().join("queue-books").create_dir_all().unwrap();
        from.path().copy(&to.path()).unwrap();
        let copy = |folder: &store::Folder| -> FullPath { folder.dir().resolve(&name).unwrap() };
        copy(&from).copy(&copy(&to)).unwrap();
        let back = load(&to);
        let item = back.get(1).unwrap();
        let source = item.book.as_ref().unwrap().source.as_deref();
        assert_eq!(source, Some(to.dir().join("imports/x.epub").as_path()));
        assert!(back.chapters(item).is_some());
    }

    #[test]
    fn a_book_file_in_the_data_folder_is_named_from_there() {
        let folder = store::Folder::new("book-source");
        let inside = folder.dir().join("imports/19a-0/Моя книга.epub").to_path_buf();
        let outside = PathBuf::from(&book("B").source.unwrap());
        for (path, kept) in [(&inside, "imports/19a-0/Моя книга.epub"), (&outside, "/books/B.epub")] {
            let mut q = QueueState::default();
            let params = json!({ "title": "B", "source": path });
            q.put_book(NewBook { source: Some(path.clone()), params: params.clone(), ..book("B") }, 1.0);
            let saved = save(&mut q, &folder);
            assert_eq!(
                (&saved["items"][0]["source"], &saved["items"][0]["params"]["source"]),
                (&json!(kept), &json!(kept))
            );
            assert_eq!(q.get(1).unwrap().params, params, "the one in memory is sent as it was");
            let back = load(&folder);
            let read = back.get(1).unwrap().params["source"].as_str().unwrap();
            assert_eq!(Some(Path::new(read)), back.get(1).unwrap().book.as_ref().unwrap().source.as_deref());
            if path == &inside {
                assert_eq!(Path::new(read), inside);
            }
        }
    }

    #[test]
    fn after_a_restart_a_waiting_book_waits_and_one_being_read_is_paused() {
        let folder = store::Folder::new("book-restart");
        let mut q = mixed();
        q.started(2);
        q.book_begun(2, "b-1");
        save(&mut q, &folder);
        let q = load(&folder);
        let item = q.get(2).unwrap();
        assert_eq!((item.status, item.book.as_ref().unwrap().interrupted), (Status::Paused, true));
        assert_eq!((q.first_waiting(), q.get(4).unwrap().status), (Some(1), Status::Waiting));
    }

    #[test]
    fn a_book_the_engine_did_not_take_yet_waits_again_after_a_restart() {
        let folder = store::Folder::new("book-asked");
        let mut q = QueueState::default();
        q.put_book(book("B"), 1.0);
        for n in 1..=MAX_STARTS {
            q.started(1);
            save(&mut q, &folder);
            q = load(&folder);
            let status = if n < MAX_STARTS { Status::Waiting } else { Status::Failed };
            assert_eq!(q.get(1).unwrap().status, status);
        }
    }

    #[test]
    fn a_paused_book_holds_nothing_and_goes_on_before_the_others() {
        let mut q = mixed();
        q.started(1);
        q.stopped(1);
        q.started(2);
        q.book_begun(2, "b-1");
        q.book_paused(2, false);
        assert_eq!((q.running(), q.first_waiting(), q.open()), (None, Some(3), 3));
        q.clear_finished();
        assert!(q.get(2).is_some(), "a paused book is not finished");
        q.started(3);
        q.go_on(2);
        assert_eq!((q.first_waiting(), q.open()), (Some(2), 4));
    }

    #[test]
    fn a_book_has_one_item() {
        let mut q = mixed();
        q.started(2);
        q.book_begun(2, "b-1");
        q.book_done(2, 60.0, 20.0);
        let again = NewBook { step: Step::Reread, id: Some("b-1".into()), chapters: None, ..book("B") };
        let id = q.put_book(again, 6.0);
        assert_eq!((names(&q), id), (vec!["a", "c", "D", "E", "B"], 6));
        q.started(6);
        q.book_begun(6, "b-1");
        q.book_paused(6, false);
        let resumed = NewBook { step: Step::Resume, id: Some("b-1".into()), chapters: None, ..book("B") };
        assert_eq!(q.put_book(resumed, 7.0), 6, "a paused one stays the same item");
        assert_eq!(q.first_waiting(), Some(6), "and runs next");
    }

    /// Two rows of the book `b-1`: item 1 reads it, item 2 reads more of it.
    fn two_rows(first: (Step, bool, Status), second: (Step, bool, Status)) -> QueueState {
        let mut q = QueueState::default();
        let row = |step| NewBook { step, id: Some("b-1".into()), ..book("B") };
        q.put_book(row(first.0), 1.0);
        q.put_book(NewBook { params: json!({ "chapters": [5] }), numbers: vec![6], ..row(second.0) }, 2.0);
        for (id, (_, begun, status)) in [(1, first), (2, second)] {
            q.change_book(id, |b| b.begun = begun);
            q.change(id, |i| i.status = status);
        }
        q
    }

    /// The kinds in the file, by the items' ids.
    fn kinds(saved: &Value) -> Vec<(u64, &str)> {
        let items = saved["items"].as_array().unwrap().iter();
        let mut kinds: Vec<_> = items.map(|i| (i["id"].as_u64().unwrap(), i["kind"].as_str().unwrap())).collect();
        kinds.sort_unstable();
        kinds
    }

    #[test]
    fn of_two_rows_of_a_book_the_released_version_sees_the_one_that_reads_it() {
        use Status::*;
        let folder = store::Folder::new("book-two");
        for (step, begun) in [(Step::Start, true), (Step::Resume, false), (Step::Resume, true)] {
            for reads in [Waiting, Running, Paused, Stopped, Failed, Done] {
                for more in [Step::Reread, Step::Add] {
                    for (taken, status) in [false, true]
                        .into_iter()
                        .flat_map(|taken| [Waiting, Running, Paused, Stopped, Failed, Done].map(|to| (taken, to)))
                        .filter(|(_, status)| (reads, *status) != (Running, Running))
                    {
                        for behind in [false, true] {
                            let case = format!("{step:?} {begun} {reads:?}, {more:?} {taken} {status:?}, {behind}");
                            let mut q = two_rows((step, begun, reads), (more, taken, status));
                            if behind {
                                q.items.swap(0, 1);
                            }
                            assert_eq!(kinds(&save(&mut q, &folder)), [(1, "book"), (2, "book_more")], "{case}");
                            let there = by_the_released_version(&folder, |_| ());
                            assert_eq!((there.items.len(), there.items[0].id, there.kept.len()), (1, 1, 1), "{case}");
                            let back = load(&folder);
                            assert_eq!((back.items.len(), back.get(1).is_some()), (2, true), "{case}");
                            assert_eq!(back.get(2).unwrap().params, q.get(2).unwrap().params, "{case}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_row_that_reads_more_keeps_its_kind_for_its_whole_life() {
        let folder = store::Folder::new("book-took");
        let mut q = two_rows((Step::Resume, false, Status::Waiting), (Step::Reread, false, Status::Waiting));
        q.make_next(2);
        let more = [(1, "book"), (2, "book_more")];
        assert_eq!(kinds(&save(&mut q, &folder)), more);
        q.started(2);
        q.book_begun(2, "b-1");
        assert_eq!(kinds(&save(&mut q, &folder)), more, "the engine took it");
        q.book_paused(2, false);
        assert_eq!(kinds(&save(&mut q, &folder)), more);
        q.go_on(2);
        q.started(2);
        q.book_done(2, 60.0, 20.0);
        assert_eq!(kinds(&save(&mut q, &folder)), more);
    }

    #[test]
    fn a_row_that_reads_more_saved_as_a_book_is_read_and_gets_its_kind() {
        let folder = store::Folder::new("book-earlier");
        let mut q = two_rows((Step::Start, true, Status::Done), (Step::Reread, true, Status::Paused));
        let new = save(&mut q, &folder);
        folder.write(&new.to_string().replace("book_more", "book"));
        let mut back = load(&folder);
        let item = back.get(2).unwrap();
        let book = item.book.as_ref().unwrap();
        assert_eq!((item.status, book.step, book.begun, &book.numbers), (Status::Paused, Step::Reread, true, &vec![6]));
        back.set_paused(true);
        assert_eq!(save(&mut back, &folder)["items"], new["items"]);
    }
}
