use super::{Item, QueueState, Status};
use crate::engine::path::FullPath;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub struct File {
    pub version: u32,
    pub paused: bool,
    #[serde(default)]
    pub paused_why: Option<String>,
    pub next_id: u64,
    pub items: Vec<Item>,
}

pub fn path() -> Option<FullPath> {
    crate::ui::onboarding::data_dir_in_use().map(|dir| dir.join("queue.json"))
}

fn read(text: &str) -> Option<File> {
    serde_json::from_str::<File>(text).ok().filter(|f| f.version == VERSION)
}

#[derive(Clone)]
pub struct Place {
    pub path: FullPath,
    /// The file there could not be read: a damaged one, one from a newer version, or a read error.
    unreadable: Arc<AtomicBool>,
}

impl Place {
    pub fn new(path: FullPath, unreadable: bool) -> Place {
        Place { path, unreadable: Arc::new(AtomicBool::new(unreadable)) }
    }
}

/// The queue in the file, and whether there is a file that could not be read.
pub fn open(path: &FullPath, engine_stopped: &str) -> (Option<File>, bool) {
    match path.read_to_string() {
        Ok(text) => {
            let mut file = read(&text).map(|file| wait_again(file, engine_stopped));
            if let (Some(file), Some(folder)) = (&mut file, path.parent()) {
                each_result(&mut file.items, |path| {
                    let path = if path.is_relative() { slashes(path)? } else { path.to_path_buf() };
                    folder.resolve(path).ok().map(|full| full.to_path_buf())
                });
            }
            let unreadable = file.is_none();
            (file, unreadable)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (None, false),
        Err(e) => {
            eprintln!("mimvox: the queue could not be read: {e}");
            (None, true)
        }
    }
}

/// Changes the results' paths; one that `change` gives nothing for stays.
fn each_result(items: &mut [Item], change: impl Fn(&Path) -> Option<PathBuf>) {
    for path in items.iter_mut().flat_map(|i| [&mut i.path, &mut i.play]).flatten() {
        if let Some(new) = change(path) {
            *path = new;
        }
    }
}

fn inside(path: &Path, folder: &FullPath) -> Option<PathBuf> {
    // The engine gets the plain form of the folder and names its results by that.
    let plain = folder.plain().ok();
    let names = path.strip_prefix(folder).ok().or_else(|| path.strip_prefix(plain?).ok())?;
    Some(names.to_path_buf())
}

/// Windows separates names with `\`, which the other systems read as part of a name; `/` works on all.
fn slashes(relative: &Path) -> Option<PathBuf> {
    relative.to_str().map(|path| path.replace('\\', "/").into())
}

/// The results in the folder `from` are in `to` now.
pub fn moved(items: &mut [Item], from: &FullPath, to: &FullPath) {
    each_result(items, |path| to.resolve(inside(path, from)?).ok().map(|full| full.to_path_buf()));
}

fn wait_again(file: File, engine_stopped: &str) -> File {
    let mut queue = QueueState::default();
    queue.load(file);
    let running: Vec<u64> = queue.items.iter().filter(|i| i.status == Status::Running).map(|i| i.id).collect();
    for id in running {
        queue.interrupted(id, engine_stopped.to_owned());
    }
    queue.file()
}

/// Two writes at once would share one `.part` file, and an older queue could land last.
pub fn save_in_background(place: Place, file: File, failed: impl FnOnce() + Send + 'static) {
    static NEWEST: Mutex<Option<(Place, File)>> = Mutex::new(None);
    static WRITING: Mutex<()> = Mutex::new(());
    *NEWEST.lock().unwrap_or_else(|e| e.into_inner()) = Some((place, file));
    std::thread::spawn(move || {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let Some((place, file)) = NEWEST.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if let Err(e) = save(&place, file) {
            eprintln!("mimvox: the queue could not be saved: {e}");
            failed();
        }
    });
}

/// The results in the queue's folder are saved relative to it, so they are found after the folder moves.
fn save(place: &Place, mut file: File) -> io::Result<()> {
    if let Some(folder) = place.path.parent() {
        each_result(&mut file.items, |path| slashes(&inside(path, &folder)?));
    }
    let text = serde_json::to_string(&file)?;
    if place.unreadable.load(Ordering::Relaxed) {
        match place.path.rename(&place.path.with_file_name("queue.unreadable.json")?) {
            Ok(()) => eprintln!("mimvox: queue.json could not be read and was kept as queue.unreadable.json"),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        place.unreadable.store(false, Ordering::Relaxed);
    }
    place.path.write_whole(text)
}

#[cfg(test)]
pub(super) struct Folder(FullPath);

#[cfg(test)]
impl Folder {
    pub fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("mimvox-queue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(FullPath::full(dir).unwrap())
    }

    pub fn dir(&self) -> FullPath {
        self.0.clone()
    }

    pub fn path(&self) -> FullPath {
        self.0.join("queue.json")
    }

    pub fn write(&self, text: &str) {
        self.path().write(text).unwrap();
    }
}

#[cfg(test)]
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = self.0.remove_dir_all();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MAX_STARTS, Made, listen, tests::new};
    use super::*;

    #[test]
    fn a_saved_queue_comes_back_and_a_running_item_waits_again() {
        let mut q = QueueState::default();
        let a = q.add(new("a"), 1.0);
        q.started(a);
        let text = serde_json::to_string(&q.file()).unwrap();
        let f = wait_again(read(&text).unwrap(), "stopped");
        assert_eq!((f.items[0].status, f.items[0].starts, f.next_id), (Status::Waiting, 1, 2));
    }

    #[test]
    fn the_third_stop_of_the_app_in_a_row_fails_the_item() {
        let mut q = QueueState::default();
        let a = q.add(new("a"), 1.0);
        for _ in 0..MAX_STARTS {
            q.started(a);
            let text = serde_json::to_string(&q.file()).unwrap();
            q.load(wait_again(read(&text).unwrap(), "stopped"));
        }
        let item = q.get(a).unwrap();
        assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some("stopped")));
    }

    #[test]
    fn only_a_file_that_is_there_and_not_ours_to_read_is_set_aside() {
        let folder = Folder::new("which");
        let ours = serde_json::to_string(&QueueState::default().file()).unwrap();
        let newer = ours.replace(r#""version":1"#, r#""version":2"#);
        assert_ne!(ours, newer);
        assert!(matches!(open(&folder.path(), ""), (None, false)));
        for (text, readable) in [(ours.as_str(), true), (newer.as_str(), false), ("{", false), ("", false)] {
            folder.write(text);
            let (file, unreadable) = open(&folder.path(), "");
            assert_eq!((file.is_some(), unreadable), (readable, !readable), "{text}");
        }
        folder.path().write([0xff, 0xfe]).unwrap();
        assert!(matches!(open(&folder.path(), ""), (None, true)));
    }

    #[test]
    fn the_first_save_keeps_a_queue_that_could_not_be_read() {
        let folder = Folder::new("aside");
        let aside = folder.path().with_file_name("queue.unreadable.json").unwrap();
        aside.write("older").unwrap();
        // Readable by the time of the save, as after a read error that passed.
        let ours = serde_json::to_string(&QueueState::default().file()).unwrap();
        folder.write(&ours);
        let place = Place::new(folder.path(), true);
        for _ in 0..2 {
            save(&place, QueueState::default().file()).unwrap();
            assert!(read(&folder.path().read_to_string().unwrap()).is_some());
            assert_eq!(aside.read_to_string().unwrap(), ours);
            folder.write(&ours.replace("false", "true"));
        }
    }

    #[test]
    fn an_unreadable_queue_that_is_gone_does_not_stop_the_save() {
        let folder = Folder::new("gone");
        save(&Place::new(folder.path(), true), QueueState::default().file()).unwrap();
        assert!(folder.path().is_file());
    }

    #[test]
    fn nothing_is_written_while_the_unreadable_queue_cannot_be_set_aside() {
        let folder = Folder::new("kept");
        folder.write("damaged");
        let aside = folder.path().with_file_name("queue.unreadable.json").unwrap();
        aside.create_dir_all().unwrap();
        aside.join("full").write("").unwrap();
        let place = Place::new(folder.path(), true);
        for _ in 0..2 {
            assert!(save(&place, QueueState::default().file()).is_err());
            assert_eq!(folder.path().read_to_string().unwrap(), "damaged");
        }
    }

    #[test]
    fn a_save_that_failed_is_made_again() {
        let folder = Folder::new("full");
        let mut q = QueueState::default();
        q.follow(&folder.dir(), || Some(folder.path()));
        q.add(new("a"), 1.0);
        // A folder in the file's place fails the write, as a full disk does.
        folder.path().create_dir_all().unwrap();
        let (place, file) = q.take_save(|| Some(folder.path())).unwrap();
        let (failed, heard) = std::sync::mpsc::channel();
        save_in_background(place, file, move || failed.send(()).unwrap());
        assert!(heard.recv().is_ok() && q.take_save(|| Some(folder.path())).is_none());
        q.not_saved();
        assert!(q.take_save(|| Some(folder.path())).is_some());
    }

    /// A queue with one finished item whose result is `path`.
    fn with_result(path: PathBuf) -> QueueState {
        let mut q = QueueState::default();
        let id = q.add(new("a"), 1.0);
        q.started(id);
        q.done(
            id,
            Made { path: path.clone(), play: path, duration_s: 1.0, elapsed_s: None, personal: false, made_by: None },
        );
        q
    }

    fn result(folder: &Folder) -> PathBuf {
        folder.dir().join("outputs").create_dir_all().unwrap();
        let path = folder.dir().join("outputs/a.wav");
        path.write("").unwrap();
        path.to_path_buf()
    }

    #[test]
    fn a_result_is_found_again_in_a_copy_of_the_folder() {
        let (from, to) = (Folder::new("made-in"), Folder::new("copied-to"));
        save(&Place::new(from.path(), false), with_result(result(&from)).file()).unwrap();
        let there = result(&to);
        from.path().copy(&to.path()).unwrap();
        from.dir().remove_dir_all().unwrap();

        let mut s = crate::state::AppState::default();
        s.playbar.opened = Some(Vec::new());
        s.queue.read(to.path());
        listen::pick(&mut s, 1);
        assert_eq!((s.playbar.opened, s.queue.items.len()), (Some(vec![there]), 1));
    }

    #[test]
    fn only_a_path_inside_the_folder_is_saved_relative_to_it() {
        let folder = Folder::new("relative");
        let outside = std::env::temp_dir().join("mimvox-elsewhere.wav");
        for (path, relative) in [(result(&folder), true), (outside, false)] {
            save(&Place::new(folder.path(), false), with_result(path.clone()).file()).unwrap();
            let saved = read(&folder.path().read_to_string().unwrap()).unwrap();
            assert_eq!(saved.items[0].path.as_ref().unwrap().is_relative(), relative);
            assert_eq!(saved.items[0].path, saved.items[0].play);
            let item = &open(&folder.path(), "").0.unwrap().items[0];
            assert_eq!((item.path.as_ref(), item.play.as_ref()), (Some(&path), Some(&path)));
        }
    }

    #[test]
    fn a_relative_path_is_saved_with_slashes_and_read_with_either_separator() {
        let folder = Folder::new("separators");
        let path = result(&folder);
        save(&Place::new(folder.path(), false), with_result(path.clone()).file()).unwrap();
        let slashes = folder.path().read_to_string().unwrap();
        assert!(slashes.contains(r#""path":"outputs/a.wav""#), "{slashes}");
        let backslashes = slashes.replace("outputs/a.wav", r"outputs\\a.wav");
        for text in [slashes, backslashes] {
            folder.write(&text);
            let item = &open(&folder.path(), "").0.unwrap().items[0];
            assert_eq!((item.path.as_ref(), item.play.as_ref()), (Some(&path), Some(&path)), "{text}");
        }
    }

    #[test]
    fn a_queue_saved_with_full_paths_reads() {
        let folder = Folder::new("full-paths");
        let path = result(&folder);
        folder.write(&serde_json::to_string(&with_result(path.clone()).file()).unwrap());
        assert_eq!(open(&folder.path(), "").0.unwrap().items[0].path, Some(path));
    }

    #[test]
    fn the_queue_in_memory_follows_its_folder() {
        let (from, to) = (Folder::new("memory-from"), Folder::new("memory-to"));
        let outside = std::env::temp_dir().join("mimvox-elsewhere.wav");
        for (path, after) in [(result(&from), result(&to)), (outside.clone(), outside)] {
            let mut q = with_result(path);
            q.place = Some(Place::new(from.path(), false));
            save(&Place::new(to.path(), false), q.file()).unwrap();
            q.read(to.path());
            assert_eq!((q.items[0].path.as_ref(), q.items[0].play.as_ref()), (Some(&after), Some(&after)));
        }
    }

    #[test]
    fn a_folder_without_the_queue_does_not_take_its_results() {
        let (from, to) = (Folder::new("stays"), Folder::new("empty"));
        let path = result(&from);
        let mut q = with_result(path.clone());
        q.place = Some(Place::new(from.path(), false));
        q.read(to.path());
        assert_eq!(q.items[0].path, Some(path));
    }
}
