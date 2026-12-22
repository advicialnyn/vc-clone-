use super::{Item, QueueState, Status};
use crate::engine::path::FullPath;
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub struct File {
    pub version: u32,
    pub paused: bool,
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
            let file = read(&text).map(|file| wait_again(file, engine_stopped));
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
pub fn save_in_background(place: Place, file: File) {
    static NEWEST: Mutex<Option<(Place, File)>> = Mutex::new(None);
    static WRITING: Mutex<()> = Mutex::new(());
    *NEWEST.lock().unwrap_or_else(|e| e.into_inner()) = Some((place, file));
    std::thread::spawn(|| {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let Some((place, file)) = NEWEST.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if let Err(e) = save(&place, &file) {
            eprintln!("mimvox: the queue could not be saved: {e}");
        }
    });
}

fn save(place: &Place, file: &File) -> io::Result<()> {
    let text = serde_json::to_string(file)?;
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
    use super::super::{MAX_STARTS, tests::new};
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
            save(&place, &QueueState::default().file()).unwrap();
            assert!(read(&folder.path().read_to_string().unwrap()).is_some());
            assert_eq!(aside.read_to_string().unwrap(), ours);
            folder.write(&ours.replace("false", "true"));
        }
    }

    #[test]
    fn an_unreadable_queue_that_is_gone_does_not_stop_the_save() {
        let folder = Folder::new("gone");
        save(&Place::new(folder.path(), true), &QueueState::default().file()).unwrap();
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
            assert!(save(&place, &QueueState::default().file()).is_err());
            assert_eq!(folder.path().read_to_string().unwrap(), "damaged");
        }
    }
}
