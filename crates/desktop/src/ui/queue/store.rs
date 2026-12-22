use super::{Item, QueueState, Status};
use crate::engine::path::FullPath;
use serde::{Deserialize, Serialize};
use std::io;
use std::sync::Mutex;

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

/// A damaged file, or one from a newer version.
fn unreadable(found: &io::Result<String>) -> bool {
    match found {
        Ok(text) => read(text).is_none(),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

pub fn parse(text: &str, engine_stopped: &str) -> File {
    let mut queue = QueueState::default();
    if let Some(file) = read(text) {
        queue.load(file);
    }
    let running: Vec<u64> = queue.items.iter().filter(|i| i.status == Status::Running).map(|i| i.id).collect();
    for id in running {
        queue.interrupted(id, engine_stopped.to_owned());
    }
    queue.file()
}

/// Two writes at once would share one `.part` file, and an older queue could land last.
pub fn save_in_background(file: File) {
    static NEWEST: Mutex<Option<File>> = Mutex::new(None);
    static WRITING: Mutex<()> = Mutex::new(());
    *NEWEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    std::thread::spawn(|| {
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(file) = NEWEST.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let Some(path) = path() else { return };
        if let Err(e) = save(&path, &file) {
            eprintln!("mimvox: the queue could not be saved: {e}");
        }
    });
}

fn save(path: &FullPath, file: &File) -> io::Result<()> {
    let text = serde_json::to_string(file)?;
    if unreadable(&path.read_to_string()) {
        path.rename(&path.with_file_name("queue.unreadable.json")?)?;
        eprintln!("mimvox: queue.json could not be read and was kept as queue.unreadable.json");
    }
    path.write_whole(text)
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
        let f = parse(&text, "stopped");
        assert_eq!((f.items[0].status, f.items[0].starts, f.next_id), (Status::Waiting, 1, 2));
    }

    #[test]
    fn a_damaged_or_newer_file_gives_an_empty_queue() {
        for text in ["", "{", "[]", r#"{"version":2,"paused":false,"next_id":9,"items":[]}"#] {
            let f = parse(text, "stopped");
            assert!(f.items.is_empty() && f.next_id == 1 && !f.paused, "{text}");
        }
    }

    #[test]
    fn the_third_stop_of_the_app_in_a_row_fails_the_item() {
        let mut q = QueueState::default();
        let a = q.add(new("a"), 1.0);
        for _ in 0..MAX_STARTS {
            q.started(a);
            let text = serde_json::to_string(&q.file()).unwrap();
            q.load(parse(&text, "stopped"));
        }
        let item = q.get(a).unwrap();
        assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some("stopped")));
    }

    #[test]
    fn only_a_file_that_is_there_and_not_ours_to_read_is_set_aside() {
        let ours = serde_json::to_string(&QueueState::default().file()).unwrap();
        let newer = ours.replace(r#""version":1"#, r#""version":2"#);
        assert_ne!(ours, newer);
        assert!(!unreadable(&Err(io::ErrorKind::NotFound.into())));
        assert!(!unreadable(&Ok(ours)));
        assert!(unreadable(&Ok(newer)));
        assert!(unreadable(&Ok("{".into())));
        assert!(unreadable(&Err(io::ErrorKind::InvalidData.into())));
    }

    #[test]
    fn a_save_keeps_an_unreadable_queue_beside_the_new_one() {
        let dir = std::env::temp_dir().join(format!("mimvox-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = FullPath::full(dir.join("queue.json")).unwrap();
        let aside = dir.join("queue.unreadable.json");
        std::fs::write(&aside, "older").unwrap();
        path.write("damaged").unwrap();
        for _ in 0..2 {
            save(&path, &QueueState::default().file()).unwrap();
            assert!(read(&path.read_to_string().unwrap()).is_some());
            assert_eq!(std::fs::read_to_string(&aside).unwrap(), "damaged");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
