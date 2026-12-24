use super::{Item, Kind, QueueState, Status};
use crate::engine::protocol::EngineError;
use crate::i18n::t;
use crate::state::AppState;
use crate::ui::components::Tone;
use crate::ui::shell;
use crate::ui::speed::Rate;
use crate::ui::theme::Palette;
use crate::ui::{book, design, history, redub, speak, train};
use rune::El;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::any::Any;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// How the jobs of one kind are made and shown; the queue does the rest.
pub struct Maker {
    /// The engine's methods that a turn of this kind begins with.
    pub methods: &'static [&'static str],
    pub label: fn() -> String,
    /// Asks the engine for the job. False when it did not start: it failed with a reason, or it waits on.
    pub begin: fn(&mut AppState, &Item) -> bool,
    pub cancel: fn(&mut AppState),
    /// The work left, as `speed::time_for` counts it.
    pub left: fn(&AppState, &Item) -> (Option<Rate>, f32),
    pub row: fn(&AppState, Palette, &Item) -> Row,
    /// What Stop or Remove asks first; `None` where nothing is lost.
    pub asks: fn(&Item) -> Option<Question>,
    pub pauses: Option<Pauses>,
    /// Why Try again is refused.
    pub not_again: fn(&AppState, &Item) -> Option<String>,
}

/// For a kind whose jobs can stop and go on later.
pub struct Pauses {
    /// A turn with this method goes on from where the job stopped.
    pub method: &'static str,
    pub can_pause: fn(&AppState) -> bool,
    /// Pause was pressed, and the engine has not paused yet.
    pub pausing: fn(&AppState) -> bool,
    /// Asks the engine to pause; `QueueState::job_paused` follows when it did.
    pub pause: fn(&mut AppState),
    /// Why the paused job cannot go on now.
    pub blocked: fn(&AppState, &Item) -> Option<String>,
    /// Asks the engine to delete what the paused job goes on from. The kind removes the item when that is done.
    pub discard: fn(&mut AppState, &Item),
}

pub struct Question {
    pub said: String,
    pub yes: String,
    pub no: String,
    /// What Remove does, before it is pressed.
    pub help: String,
}

impl Question {
    pub fn remove(said: String) -> Self {
        Self { said, yes: t("queue.remove"), no: t("trash.cancel"), help: t("queue.remove_help") }
    }
}

#[derive(Default)]
pub struct Row {
    pub said: String,
    /// 0 to 1, while it is made.
    pub part: Option<f32>,
    pub play: Option<El>,
    /// Before Stop, Try again and Remove, which every row has.
    pub buttons: Vec<El>,
}

/// A new kind needs its name in [`Kind`] and a line here.
pub fn maker(kind: Kind) -> Option<&'static Maker> {
    match kind {
        Kind::Speak | Kind::Book => None,
        Kind::Dub => Some(&redub::turn::MAKER),
        Kind::Train => Some(&train::turn::MAKER),
        Kind::Design => Some(&design::turn::MAKER),
        Kind::Cast => Some(&book::search::MAKER),
        Kind::Role => Some(&book::samples::MAKER),
    }
}

/// The notes of the kind itself; the queue only keeps them. They are read once after each change, not for each frame.
#[derive(Clone, Debug, Default)]
pub struct About {
    value: Value,
    read: OnceLock<Arc<dyn Any + Send + Sync>>,
}

impl About {
    pub fn read<T: DeserializeOwned + Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let read = || -> Arc<dyn Any + Send + Sync> { Arc::new(T::deserialize(&self.value).unwrap_or_default()) };
        self.read.get_or_init(read).clone().downcast().unwrap_or_default()
    }
}

impl From<Value> for About {
    fn from(value: Value) -> Self {
        Self { value, read: OnceLock::new() }
    }
}

impl PartialEq for About {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

/// What an item that is neither a text nor a book holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub method: &'static str,
    pub source: Option<PathBuf>,
    pub video: Option<PathBuf>,
    pub about: About,
    /// The request's `chapters`, until the app restarts; `text` is the file that holds them.
    pub chapters: Option<Arc<Value>>,
    pub text: Option<PathBuf>,
    /// Made, but the user has not used it yet and it is nowhere else: only Remove takes the row away.
    pub needed: bool,
    /// What a later version wrote.
    other: Map<String, Value>,
}

pub struct NewJob {
    pub kind: Kind,
    pub title: String,
    pub voice_id: String,
    pub voice: String,
    pub lang: String,
    /// Names the speed that is measured for such jobs.
    pub preset: String,
    pub method: &'static str,
    /// The whole request: later changes on the screen do not reach it.
    pub params: Value,
    pub source: Option<PathBuf>,
    pub about: Value,
    /// The texts of a book, which are too long for `params`.
    pub chapters: Option<Value>,
}

impl NewJob {
    pub fn item(self, id: u64, now_unix: f64) -> Item {
        let text = self.chapters.is_some().then(|| super::books::text_file(id, now_unix));
        Item {
            id,
            kind: self.kind,
            status: Status::Waiting,
            added: now_unix,
            text: self.title,
            voice_id: self.voice_id,
            voice: self.voice,
            lang: self.lang,
            preset: self.preset,
            params: self.params,
            accent: None,
            starts: 0,
            path: None,
            play: None,
            duration_s: 0.0,
            elapsed_s: None,
            personal: false,
            made_by: None,
            error: None,
            book: None,
            job: Some(Job {
                method: self.method,
                source: self.source,
                video: None,
                about: self.about.into(),
                chapters: self.chapters.map(Arc::new),
                text,
                needed: false,
                other: Map::new(),
            }),
        }
    }
}

#[derive(Default)]
pub struct Made {
    pub path: Option<PathBuf>,
    pub video: Option<PathBuf>,
    pub duration_s: f32,
    pub elapsed_s: f32,
    pub personal: bool,
    pub needed: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Line {
    id: u64,
    kind: Kind,
    status: Status,
    added: f64,
    /// The id of the item before it, 0 for none: its place in the file says nothing.
    #[serde(default)]
    after: Option<u64>,
    title: String,
    #[serde(default)]
    voice_id: String,
    #[serde(default)]
    voice: String,
    #[serde(default)]
    lang: String,
    #[serde(default)]
    preset: String,
    method: String,
    params: Value,
    #[serde(default)]
    source: Option<PathBuf>,
    #[serde(default)]
    about: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<PathBuf>,
    #[serde(default)]
    needed: bool,
    #[serde(default)]
    starts: u8,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    video: Option<PathBuf>,
    #[serde(default)]
    duration_s: f32,
    #[serde(default)]
    elapsed_s: Option<f32>,
    #[serde(default)]
    personal: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Line {
    /// `None` for a text or a book.
    pub fn of(item: &Item, after: Option<u64>) -> Option<Line> {
        let (job, i) = (item.job.clone()?, item.clone());
        Some(Line {
            id: i.id,
            kind: i.kind,
            status: i.status,
            added: i.added,
            after: Some(after.unwrap_or(0)),
            title: i.text,
            voice_id: i.voice_id,
            voice: i.voice,
            lang: i.lang,
            preset: i.preset,
            method: job.method.to_owned(),
            params: i.params,
            source: job.source,
            about: job.about.value,
            text: job.text,
            needed: job.needed,
            starts: i.starts,
            path: i.path,
            video: job.video,
            duration_s: i.duration_s,
            elapsed_s: i.elapsed_s,
            personal: i.personal,
            error: i.error,
            other: job.other,
        })
    }

    /// `None` for a job that this version does not make.
    pub fn item(self) -> Option<(Item, Option<u64>)> {
        let method = maker(self.kind)?.methods.iter().find(|m| **m == self.method)?;
        let new = NewJob {
            kind: self.kind,
            title: self.title,
            voice_id: self.voice_id,
            voice: self.voice,
            lang: self.lang,
            preset: self.preset,
            method,
            params: self.params,
            source: self.source,
            about: self.about,
            chapters: None,
        };
        let mut item = new.item(self.id, self.added);
        (item.status, item.starts, item.path) = (self.status, self.starts, self.path);
        (item.duration_s, item.elapsed_s) = (self.duration_s, self.elapsed_s);
        (item.personal, item.error) = (self.personal, self.error);
        if let Some(job) = &mut item.job {
            (job.video, job.needed, job.other, job.text) = (self.video, self.needed, self.other, self.text);
        }
        Some((item, self.after))
    }
}

impl Item {
    fn pauses(&self) -> Option<&'static Pauses> {
        maker(self.kind)?.pauses.as_ref()
    }

    /// Its next turn goes on from where the job stopped.
    pub fn goes_on(&self) -> bool {
        self.job.as_ref().is_some_and(|job| self.pauses().is_some_and(|pauses| pauses.method == job.method))
    }
}

impl Item {
    /// The app was closed while the job was made, and another turn begins it anew: it waits for the user.
    pub fn is_interrupted(&self) -> bool {
        self.job.is_some() && self.status == Status::Paused && !self.goes_on()
    }
}

impl QueueState {
    /// The job stopped and can go on: its next turn sends `params`.
    pub fn job_paused(&mut self, id: u64, params: Value) {
        let Some(pauses) = self.get(id).and_then(Item::pauses) else { return };
        self.next_turn(id, pauses.method, params);
        self.change(id, |i| (i.status, i.starts) = (Status::Paused, 0));
    }

    /// The app was closed during the job, or before a job that the engine's stop ended was made again.
    pub fn app_closed(&mut self, id: u64) {
        let theirs = |i: &Item| i.job.as_ref().is_some_and(|job| job.about.value["theirs"] == true);
        if self.get(id).is_some_and(theirs) {
            self.stopped(id);
        } else {
            self.change(id, |i| (i.status, i.starts) = (Status::Paused, 0));
        }
    }

    /// What the item sends at its next turn.
    pub fn next_turn(&mut self, id: u64, method: &'static str, params: Value) {
        self.change(id, |i| {
            i.params = params;
            if let Some(job) = &mut i.job {
                job.method = method;
            }
        });
    }

    pub fn add_job(&mut self, new: NewJob, now_unix: f64) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(new.item(id, now_unix));
        self.dirty = true;
        id
    }

    pub fn job_done(&mut self, id: u64, made: Made) {
        self.change(id, |i| {
            (i.status, i.error, i.path) = (Status::Done, None, made.path);
            (i.duration_s, i.personal) = (made.duration_s, made.personal);
            i.elapsed_s = Some(made.elapsed_s).filter(|s| *s > 0.0);
            i.params = json!({});
            if let Some(job) = &mut i.job {
                (job.video, job.needed) = (made.video, made.needed);
                (job.chapters, job.text) = (None, None);
            }
        });
        self.drop_oldest_finished();
    }

    /// The user used what was made, or has to look at it again.
    pub fn need(&mut self, id: u64, needed: bool) {
        if self.get(id).and_then(|i| i.job.as_ref()).is_some_and(|job| job.needed != needed) {
            self.change(id, |i| {
                if let Some(job) = &mut i.job {
                    job.needed = needed;
                }
            });
        }
    }

    /// What was made is gone; Try again makes it with `params`.
    pub fn job_lost(&mut self, id: u64, params: Value, why: String) {
        self.need(id, false);
        self.change(id, |i| (i.status, i.error, i.params) = (Status::Failed, Some(why), params));
    }

    pub fn note_job(&mut self, id: u64, about: Value) {
        let about = About::from(about);
        if self.get(id).and_then(|i| i.job.as_ref()).is_some_and(|job| job.about != about) {
            self.change(id, |i| {
                if let Some(job) = &mut i.job {
                    job.about = about;
                }
            });
        }
    }
}

/// Puts a job in line; it starts at once when nothing is made and nothing waits.
pub fn add(s: &mut AppState, new: NewJob) -> u64 {
    let id = s.queue.add_job(new, history::now_unix());
    super::pump(s);
    if s.queue.get(id).is_some_and(|i| i.status == Status::Waiting) {
        super::say_added(s);
    }
    id
}

/// Ends the job that is being made, unless its item ended already.
pub fn end(s: &mut AppState, id: u64, end: impl FnOnce(&mut QueueState)) {
    if s.queue.running() == Some(id) {
        end(&mut s.queue);
    }
}

pub fn fail(s: &mut AppState, id: u64, why: String) {
    s.queue.failed(id, why.clone());
    shell::toast(s, Tone::Danger, why);
}

/// The engine refused the request or gave the job up; `why` says it to the user. True when the item failed: it is
/// put back when the engine is busy, and stopped when the user cancelled it.
pub fn not_made(s: &mut AppState, id: u64, e: &EngineError, why: String) -> bool {
    if s.queue.running() != Some(id) {
        return false;
    }
    if e.code == "cancelled" {
        s.queue.stopped(id);
    } else if speak::engine_not_free(s, id, e) {
        s.queue.refuse(id);
    } else {
        fail(s, id, why);
        return true;
    }
    false
}

pub fn cancel(s: &mut AppState) {
    let kind = s.queue.running().and_then(|id| s.queue.get(id)).map(|i| i.kind);
    if let Some(maker) = kind.and_then(maker) {
        (maker.cancel)(s);
    }
}

pub fn not_again(s: &AppState, item: &Item) -> Option<String> {
    (maker(item.kind)?.not_again)(s, item)
}

pub fn question(item: &Item) -> Option<Question> {
    (maker(item.kind)?.asks)(item)
}

/// Stops the job that is being made, discards a paused one, and takes any other off the list.
pub fn stop_or_remove(s: &mut AppState, id: u64) {
    let Some(item) = s.queue.get(id).cloned() else { return };
    match (item.status, item.pauses()) {
        (Status::Running, _) => cancel(s),
        (Status::Paused | Status::Waiting, Some(pauses)) if item.goes_on() => (pauses.discard)(s, &item),
        _ => s.queue.remove(id),
    }
}

/// A job that waits to go on is paused again at once.
pub fn pause(s: &mut AppState, id: u64) {
    let Some(item) = s.queue.get(id) else { return };
    match (item.status, item.pauses()) {
        (Status::Running, Some(pauses)) => (pauses.pause)(s),
        (Status::Waiting, _) if item.goes_on() => {
            let params = item.params.clone();
            s.queue.job_paused(id, params);
        }
        _ => {}
    }
}

/// The paused job goes on now, or before all others that wait.
pub fn resume(s: &mut AppState, id: u64) {
    let blocked = s.queue.get(id).and_then(|i| (i.pauses()?.blocked)(s, i));
    if let Some(why) = blocked {
        return shell::toast(s, Tone::Warning, why);
    }
    s.queue.change(id, |i| i.error = None);
    s.queue.go_on(id);
    super::pump(s);
    if s.queue.get(id).is_some_and(|i| i.status == Status::Waiting) {
        super::say_added(s);
    }
}

#[cfg(test)]
pub(in crate::ui) mod tests {
    use super::super::books::tests::{book, load, names, save};
    use super::super::{MAX_STARTS, store, store::by_the_released_version, tests::new};
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    pub fn job(name: &str) -> NewJob {
        NewJob {
            kind: Kind::Dub,
            title: name.into(),
            voice_id: "v".into(),
            voice: "V".into(),
            lang: "de".into(),
            preset: "edit dub sound".into(),
            method: "redub.dub",
            params: json!({ "path": format!("/films/{name}"), "voice_id": "v" }),
            source: Some(format!("/films/{name}").into()),
            about: json!({ "mode": "dub" }),
            chapters: None,
        }
    }

    fn mixed() -> QueueState {
        let mut q = QueueState::default();
        q.add(new("a"), 1.0);
        q.add_job(job("B"), 2.0);
        q.add(new("c"), 3.0);
        q.put_book(book("D"), 4.0);
        q.add_job(job("E"), 5.0);
        q
    }

    #[test]
    fn the_long_text_of_a_job_has_its_own_file() {
        let folder = store::Folder::new("job-text");
        let mut q = QueueState::default();
        let texts = json!([{ "title": "One", "text": "Long." }]);
        let id = q.add_job(NewJob { chapters: Some(texts.clone()), ..job("A") }, 1.5);
        let saved = save(&mut q, &folder);
        assert_eq!(saved["items"][0]["text"], "queue-books/1-1500.json");
        let mut back = load(&folder);
        assert_eq!(back.chapters(back.get(id).unwrap()).as_deref(), Some(&texts));
        back.started(id);
        back.job_done(id, Made::default());
        save(&mut back, &folder);
        assert!(!folder.dir().join("queue-books").join("1-1500.json").exists(), "nobody needs it any more");
    }

    #[test]
    fn a_job_comes_back_in_its_place() {
        let folder = store::Folder::new("job-back");
        let mut q = mixed();
        let saved = save(&mut q, &folder);
        let kinds: Vec<&str> = saved["items"].as_array().unwrap().iter().map(|i| i["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["speak", "speak", "dub", "book", "dub"], "the texts first");
        assert_eq!(
            saved["items"][2],
            json!({
                "id": 2, "kind": "dub", "status": "waiting", "added": 2.0, "after": 1, "title": "B", "voice_id": "v",
                "voice": "V", "lang": "de", "preset": "edit dub sound", "method": "redub.dub",
                "params": { "path": "/films/B", "voice_id": "v" }, "source": "/films/B", "about": { "mode": "dub" },
                "needed": false, "starts": 0, "path": null, "video": null, "duration_s": 0.0, "elapsed_s": null, "personal": false,
                "error": null,
            })
        );
        assert_eq!((&saved["version"], &saved["next_id"]), (&json!(1), &json!(6)));
        let back = load(&folder);
        assert_eq!(names(&back), ["a", "B", "c", "D", "E"]);
        for at in [1, 4] {
            assert_eq!(back.items[at], q.items[at]);
        }
    }

    #[test]
    fn the_released_version_keeps_the_jobs_and_their_places() {
        type Change = fn(&mut QueueState);
        let changes: [(Change, &[&str]); 3] = [
            (|_| (), &["a", "B", "c", "D", "E"]),
            (|q| q.remove(1), &["B", "c", "D", "E"]),
            (|q| q.items.retain(|i| i.kind != Kind::Speak), &["B", "D", "E"]),
        ];
        for (change, after) in changes {
            let folder = store::Folder::new("job-released");
            save(&mut mixed(), &folder);
            by_the_released_version(&folder, change);
            let q = load(&folder);
            assert_eq!(names(&q), after);
            assert!(q.items.iter().all(|i| i.id < q.next_id));
        }
    }

    #[test]
    fn a_repeated_id_is_given_to_one_item_only() {
        let folder = store::Folder::new("job-twice");
        save(&mut mixed(), &folder);
        by_the_released_version(&folder, |q| q.items.iter_mut().find(|i| i.text == "c").unwrap().id = 5);
        let text = folder.path().read_to_string().unwrap().replace(r#""id":4"#, r#""id":2"#);
        folder.write(&text);
        let q = load(&folder);
        let ids: HashSet<u64> = q.items.iter().map(|i| i.id).collect();
        assert_eq!((q.items.len(), ids.len()), (5, 5), "{:?}", names(&q));
        assert_eq!(q.items.iter().find(|i| i.text == "c").unwrap().id, 5, "a text keeps its id");
        assert!(ids.iter().all(|id| *id < q.next_id));
    }

    #[test]
    fn a_job_this_version_cannot_make_is_kept_as_it_is() {
        let changes = [
            ("redub.dub", "redub.sing"),
            (r#""status":"waiting""#, r#""status":"dreaming""#),
            (r#""kind":"dub""#, r#""kind":"train""#),
            (r#""method":"redub.dub","#, ""),
        ];
        for (from, to) in changes {
            let folder = store::Folder::new("job-later");
            let mut q = QueueState::default();
            q.add_job(job("B"), 2.0);
            save(&mut q, &folder);
            let text = folder.path().read_to_string().unwrap();
            assert!(text.contains(from));
            let text = text.replace(from, to);
            folder.write(&text);
            let mut q = load(&folder);
            assert_eq!((q.items.len(), q.kept.len(), q.next_id), (0, 1, 2), "{to}");
            q.set_paused(true);
            assert_eq!(save(&mut q, &folder)["items"], serde_json::from_str::<Value>(&text).unwrap()["items"]);
        }
    }

    #[test]
    fn fields_of_a_later_version_are_written_back() {
        let folder = store::Folder::new("job-fields");
        save(&mut mixed(), &folder);
        let text = folder.path().read_to_string().unwrap();
        folder.write(&text.replacen(r#""about":"#, r#""cover":{"z":1,"a":[2]},"about":"#, 1));
        let mut q = load(&folder);
        q.set_paused(true);
        assert_eq!(save(&mut q, &folder)["items"][2]["cover"], json!({ "z": 1, "a": [2] }));
    }

    #[test]
    fn paths_in_the_data_folder_are_named_from_there() {
        let (from, to) = (store::Folder::new("job-from"), store::Folder::new("job-to"));
        let full = |folder: &store::Folder, name: &'static str| folder.dir().join(name).to_path_buf();
        let mut q = QueueState::default();
        let image = |path: PathBuf| json!({ "path": path, "start": 1.0 });
        let params = json!({ "path": full(&from, "imports/1/film.mp4"),
            "images": [image(full(&from, "imports/2/a.jpg")), image("/photos/b.jpg".into())] });
        let source = Some(full(&from, "imports/1/film.mp4"));
        q.add_job(NewJob { params, source, ..job("B") }, 1.0);
        q.add_job(job("C"), 2.0);
        q.started(2);
        let made = Made {
            path: Some(full(&from, "outputs/x.wav")),
            video: Some(full(&from, "outputs/x.mp4")),
            ..Default::default()
        };
        q.job_done(2, made);
        let saved = save(&mut q, &from);
        let (first, second) = (&saved["items"][0], &saved["items"][1]);
        assert_eq!((&first["source"], &first["params"]["path"]), (&json!("imports/1/film.mp4"), &first["source"]));
        assert_eq!(first["params"]["images"][0]["path"], "imports/2/a.jpg");
        assert_eq!(first["params"]["images"][1]["path"], "/photos/b.jpg");
        assert_eq!((&second["path"], &second["video"]), (&json!("outputs/x.wav"), &json!("outputs/x.mp4")));
        assert_eq!((&second["source"], &second["params"]), (&json!("/films/C"), &json!({})));

        from.path().copy(&to.path()).unwrap();
        let back = load(&to);
        let first = back.get(1).unwrap();
        assert_eq!(first.job.as_ref().unwrap().source, Some(full(&to, "imports/1/film.mp4")));
        assert_eq!(Path::new(first.params["path"].as_str().unwrap()), full(&to, "imports/1/film.mp4"));
        assert_eq!(Path::new(first.params["images"][0]["path"].as_str().unwrap()), full(&to, "imports/2/a.jpg"));
        assert_eq!(back.get(2).unwrap().job.as_ref().unwrap().video, Some(full(&to, "outputs/x.mp4")));
    }

    /// A job of each kind that begins again at another turn.
    fn one_of_each() -> [NewJob; 5] {
        [Kind::Dub, Kind::Train, Kind::Design, Kind::Cast, Kind::Role].map(|kind| NewJob {
            kind,
            method: maker(kind).unwrap().methods[0],
            ..job("B")
        })
    }

    fn statuses(q: &QueueState) -> Vec<Status> {
        q.items.iter().map(|i| i.status).collect()
    }

    #[test]
    fn a_job_cut_off_by_closing_the_app_keeps_its_place_until_the_user_asks() {
        for new_job in one_of_each() {
            let kind = new_job.kind;
            let folder = store::Folder::new("job-closed");
            let mut q = QueueState::default();
            q.add_job(job("before"), 1.0);
            q.add_job(new_job, 2.0);
            q.add(new("after"), 3.0);
            q.started(2);
            let running = save(&mut q, &folder);
            assert_eq!(running["items"][2]["status"], "running", "as every build so far saved it");
            for _ in 0..=MAX_STARTS {
                q = load(&folder);
                assert_eq!(names(&q), ["before", "B", "after"], "{kind:?}");
                assert_eq!(statuses(&q), [Status::Waiting, Status::Paused, Status::Waiting], "{kind:?}");
                assert!(q.get(2).unwrap().is_interrupted() && q.kept.is_empty(), "{kind:?}");
                q.dirty = true;
                let saved = save(&mut q, &folder);
                let mut was = running["items"][2].clone();
                (was["status"], was["starts"]) = (json!("paused"), json!(0));
                assert_eq!(saved["items"][2], was, "{kind:?}: no new field");
                by_the_released_version(&folder, |_| ());
            }
            q.retry(2);
            assert_eq!((statuses(&q), q.first_waiting()), (vec![Status::Waiting; 3], Some(2)), "as Resume does");
        }
    }

    #[test]
    fn the_engine_stopping_puts_a_job_back_and_closing_before_its_next_start_holds_it() {
        for new_job in one_of_each() {
            let folder = store::Folder::new("job-stopped");
            let mut q = QueueState::default();
            q.add_job(new_job, 1.0);
            q.started(1);
            q.cut_off(1, "stopped".into());
            assert_eq!(statuses(&q), [Status::Waiting]);
            save(&mut q, &folder);
            assert_eq!(statuses(&load(&folder)), [Status::Paused]);
        }
    }

    #[test]
    fn a_search_of_another_program_is_over_when_the_app_closes() {
        let folder = store::Folder::new("job-theirs");
        let mut q = QueueState::default();
        let theirs = NewJob { about: json!({ "theirs": true }), ..one_of_each().into_iter().nth(3).unwrap() };
        q.add_job(theirs, 1.0);
        q.started(1);
        save(&mut q, &folder);
        assert_eq!(statuses(&load(&folder)), [Status::Stopped], "this app has nothing to start it with");
    }
}
