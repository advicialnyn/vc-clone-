use super::components::{Button, Tone, progress_bar};
use super::theme::{Palette, ty};
use super::voices::kit;
use super::{events, shell};
use crate::engine::path::FullPath;
use crate::i18n::{t, tf};
use crate::state::AppState;
use rune::{El, row, text};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Files the user picked, copied where the engine may read them.
pub const IMPORTS: &str = "imports";
/// What the engine writes before it is copied where the user asked.
pub const EXPORTS: &str = "exports";
const PART: &str = ".part";
const CHUNK: usize = 1 << 20;

#[derive(Default)]
pub struct HandoffState {
    copying: Option<Copying>,
}

struct Copying {
    name: String,
    got: u64,
    total: u64,
    cancel: Arc<AtomicBool>,
}

/// The App Store build's engine runs in the sandbox without the right to open a file the user picked: it gets a copy
/// in `<data>/imports/<id>/` under the same name. The normal build passes the files on as they are.
pub fn bring_in(
    s: &mut AppState,
    files: Vec<PathBuf>,
    then: impl FnOnce(&mut AppState, Vec<FullPath>) + Send + 'static,
) {
    let files = shell::openable(s, files);
    if !crate::flavour::APP_STORE || files.is_empty() {
        return then(s, files);
    }
    if s.handoff.copying.is_some() {
        shell::toast(s, Tone::Neutral, t("handoff.busy"));
        return;
    }
    let dir = match new_folder(&s.shell.data_dir.join(IMPORTS)) {
        Ok(dir) => dir,
        Err(e) => return shell::toast(s, Tone::Danger, super::errors::logged(&t("handoff.failed"), e)),
    };
    let total = files.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
    let cancel = Arc::new(AtomicBool::new(false));
    let name = files.first().map(|f| super::formats::file_name(f)).unwrap_or_default();
    s.handoff.copying = Some(Copying { name, got: 0, total, cancel: cancel.clone() });
    let work = move || {
        let got = Arc::new(AtomicU64::new(0));
        let shown = got.clone();
        let progress = events::Latest::new(move |s: &mut AppState, ()| {
            let Some(c) = &mut s.handoff.copying else { return false };
            c.got = shown.load(Ordering::Relaxed);
            true
        });
        let result = copy_in(&files, &dir, &cancel, |n| {
            got.fetch_add(n, Ordering::Relaxed);
            progress.send(());
        });
        move |s: &mut AppState| {
            s.handoff.copying = None;
            match result {
                Ok(copies) => then(s, copies),
                Err(e) => {
                    let _ = dir.remove_dir_all();
                    if !cancel.load(Ordering::Relaxed) {
                        let said = if full(&e) { t("handoff.no_space") } else { t("handoff.failed") };
                        shell::toast(s, Tone::Danger, super::errors::logged(&said, e));
                    }
                }
            }
        }
    };
    // Without a running app (the tests) nothing would carry the answer back: the work is done at once.
    if events::app().is_none() {
        return work()(s);
    }
    std::thread::spawn(move || events::post(work()));
}

fn full(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::StorageFull
}

/// A new, empty folder in `parent`.
fn new_folder(parent: &FullPath) -> io::Result<FullPath> {
    parent.create_dir_all()?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    for n in 0..100u32 {
        let dir = parent.child(format!("{stamp:x}-{n}")).map_err(io::Error::other)?;
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free folder name"))
}

/// Each file into `dir` under its own name. A file reaches its name only when it is whole; on an error or a cancel
/// nothing half-written stays. `progress` gets the bytes copied since its last call.
fn copy_in(
    files: &[FullPath],
    dir: &FullPath,
    cancel: &AtomicBool,
    progress: impl FnMut(u64),
) -> io::Result<Vec<FullPath>> {
    copy_in_by(files, dir, cancel, progress, same_disk)
}

fn copy_in_by(
    files: &[FullPath],
    dir: &FullPath,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
    clonable: fn(&FullPath, &FullPath) -> bool,
) -> io::Result<Vec<FullPath>> {
    let mut copies = Vec::with_capacity(files.len());
    for (i, file) in files.iter().enumerate() {
        let name = file.as_path().file_name().ok_or_else(|| io::Error::other("no file name"))?;
        // Two picked files may share a name: the later ones get a folder of their own.
        let into = if copies.iter().any(|c: &FullPath| c.as_path().file_name() == Some(name)) {
            let sub = dir.child(i.to_string()).map_err(io::Error::other)?;
            sub.create_dir_all()?;
            sub
        } else {
            dir.clone()
        };
        let to = into.child(name).map_err(io::Error::other)?;
        let part = into.child(format!("{}{PART}", name.to_string_lossy())).map_err(io::Error::other)?;
        let copied = if clonable(file, &into) {
            // A clone on APFS: no time, no space.
            file.copy(&part).map(|n| progress(n))
        } else {
            copy_bytes(file, &part, cancel, &mut progress)
        };
        if let Err(e) = copied.and_then(|()| part.rename(&to)) {
            let _ = part.remove_file();
            return Err(e);
        }
        copies.push(to);
    }
    Ok(copies)
}

#[cfg(unix)]
fn same_disk(file: &FullPath, dir: &FullPath) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((file.metadata(), dir.metadata()), (Ok(a), Ok(b)) if a.dev() == b.dev())
}

#[cfg(not(unix))]
fn same_disk(_: &FullPath, _: &FullPath) -> bool {
    false
}

fn copy_bytes(from: &FullPath, to: &FullPath, cancel: &AtomicBool, progress: &mut impl FnMut(u64)) -> io::Result<()> {
    let mut src = from.open()?;
    let mut dst = to.create()?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            return dst.sync_all();
        }
        dst.write_all(&buf[..n])?;
        progress(n as u64);
    }
}

fn cancel(s: &mut AppState) {
    if let Some(c) = &s.handoff.copying {
        c.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn banner(s: &AppState, p: Palette) -> Option<El> {
    let c = s.handoff.copying.as_ref()?;
    let share = if c.total == 0 { 0.0 } else { (c.got as f64 / c.total as f64).min(1.0) as f32 };
    let stop = Button::new(t("data.cancel")).small().key("handoff-cancel").on_press(cancel).build(p);
    let said = tf("handoff.copying", &[("name", &c.name)]);
    let line = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(said).key("handoff-said").role("status").font(ty::CAPTION).color(p.text).truncate().grow(1.0))
        .child(stop);
    let card = kit::card(&p).key("handoff").gap(8.0).child(line).child(progress_bar(p, Some(share)));
    Some(rune::el().w_full().px(16.0).child(card))
}

/// Where the engine writes a file the user asked to save at `dest`.
#[derive(Debug)]
pub struct Export {
    pub engine_path: FullPath,
    pub dest: FullPath,
}

/// The App Store build's engine may write only in the data folder: it writes in `<data>/exports/<id>/`, and
/// [`Export::finish`] copies the file to `dest`. The normal build writes at `dest` itself.
pub fn export_to(data: &FullPath, dest: FullPath) -> io::Result<Export> {
    if !crate::flavour::APP_STORE {
        return Ok(Export { engine_path: dest.clone(), dest });
    }
    let name = dest.as_path().file_name().ok_or_else(|| io::Error::other("no file name"))?;
    let engine_path = new_folder(&data.join(EXPORTS))?.child(name).map_err(io::Error::other)?;
    Ok(Export { engine_path, dest })
}

impl Export {
    /// Writes straight into `dest`: the sandbox lets the app write the file the user named, not a `.part` beside it.
    /// A copy that fails leaves no half file. Returns the size.
    pub fn finish(self) -> io::Result<u64> {
        if self.engine_path == self.dest {
            return self.dest.metadata().map(|m| m.len());
        }
        let copied = copy_out(&self.engine_path, &self.dest);
        self.discard();
        copied
    }

    /// Drops what the engine wrote, as after a cancel.
    pub fn discard(&self) {
        if self.engine_path != self.dest
            && let Some(dir) = self.engine_path.parent()
        {
            let _ = dir.remove_dir_all();
        }
    }
}

/// The app's own copy of `from` to `dest`. In the App Store build straight into `dest`, without a `.part` beside it,
/// and a copy that fails is removed.
pub fn copy_out(from: &FullPath, dest: &FullPath) -> io::Result<u64> {
    if !crate::flavour::APP_STORE {
        return from.copy_whole(dest);
    }
    let copied = from.copy(dest);
    if copied.is_err() {
        let _ = dest.remove_file();
    }
    copied
}

/// At start: nothing in `exports` is still wanted, and an import that no saved work names (a Redub session, a book
/// draft, a photo list: the JSON files of the data folder and of `book-drafts`) is gone.
pub fn clean_up(data: &FullPath) {
    if !crate::flavour::APP_STORE {
        return;
    }
    let _ = data.join(EXPORTS).remove_dir_all();
    let Ok(dirs) = data.join(IMPORTS).read_dir() else { return };
    let saved = saved_texts(data);
    for (dir, _) in dirs {
        if !saved.contains(&*dir.as_path().to_string_lossy()) {
            let _ = dir.remove_dir_all();
        }
    }
}

fn saved_texts(data: &FullPath) -> String {
    let mut all = String::new();
    for folder in [data.clone(), data.join("book-drafts")] {
        let Ok(files) = folder.read_dir() else { continue };
        for (file, _) in files.filter(|(f, _)| f.extension().is_some_and(|e| e == "json")) {
            // As serde_json writes a path: a `/` is not escaped, a `"` or `\` would be.
            all.extend(file.read_to_string().ok().map(|text| text.replace("\\\\", "\\")));
            all.push('\n');
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> FullPath {
        let dir = FullPath::full(std::env::temp_dir()).unwrap().child(format!("mimvox-handoff-{name}")).unwrap();
        let _ = dir.remove_dir_all();
        dir.create_dir_all().unwrap();
        dir
    }

    fn names(dir: &FullPath) -> Vec<String> {
        let mut all = Vec::new();
        for (path, _) in dir.read_dir().unwrap() {
            if path.is_dir() {
                all.extend(names(&path));
            } else {
                all.push(path.as_path().file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        all.sort();
        all
    }

    /// A dialog or a drop whose files skip `bring_in` would hand the engine a path the sandbox keeps from it.
    #[test]
    fn every_picked_file_goes_through_bring_in() {
        let sources = [
            ("book.rs", include_str!("book.rs")),
            ("check.rs", include_str!("check.rs")),
            ("formats.rs", include_str!("formats.rs")),
            ("photos.rs", include_str!("photos.rs")),
            ("record.rs", include_str!("record.rs")),
            ("redub.rs", include_str!("redub.rs")),
            ("refclip.rs", include_str!("refclip.rs")),
            ("refmedia.rs", include_str!("refmedia.rs")),
            ("voiceimport.rs", include_str!("voiceimport.rs")),
        ];
        for (name, code) in sources {
            let picks = code.matches(".pick_file()").count() + code.matches(".pick_files()").count();
            let funnelled = code.matches("handoff::bring_in(").count();
            assert!(funnelled >= picks.max(1), "{name}: {picks} dialogs, {funnelled} bring_in");
            assert!(!code.contains("shell::openable("), "{name} opens files past bring_in");
        }
    }

    #[test]
    fn a_name_survives() {
        let (outside, inside) = (folder("name-out"), folder("name-in"));
        let a = outside.child("Моя книга.txt").unwrap();
        let b = outside.child("sub").unwrap();
        b.create_dir_all().unwrap();
        let b = b.child("Моя книга.txt").unwrap();
        a.write("one").unwrap();
        b.write("two").unwrap();
        let copies = copy_in(&[a, b], &inside, &AtomicBool::new(false), |_| {}).unwrap();
        assert!(copies.iter().all(|c| c.as_path().file_name().unwrap() == "Моя книга.txt"));
        assert_eq!(copies[0].read_to_string().unwrap(), "one");
        assert_eq!(copies[1].read_to_string().unwrap(), "two");
        assert!(copies.iter().all(|c| c.as_path().starts_with(inside.as_path())));
    }

    #[test]
    fn nothing_half_written_stays_after_a_cancel() {
        let (outside, inside) = (folder("cancel-out"), folder("cancel-in"));
        let big = outside.child("big.wav").unwrap();
        big.write(vec![7u8; 3 * CHUNK]).unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let progress = |n: u64| {
            seen += n;
            cancel.store(true, Ordering::Relaxed);
        };
        let e = copy_in_by(&[big], &inside, &cancel, progress, |_, _| false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert_eq!(seen, CHUNK as u64);
        assert_eq!(names(&inside), Vec::<String>::new());
    }

    #[test]
    fn nothing_half_written_stays_after_a_failure() {
        let (outside, inside) = (folder("fail-out"), folder("fail-in"));
        let good = outside.child("good.wav").unwrap();
        good.write("x").unwrap();
        let gone = outside.child("gone.wav").unwrap();
        assert!(copy_in(&[good, gone], &inside, &AtomicBool::new(false), |_| {}).is_err());
        assert!(!names(&inside).iter().any(|n| n.ends_with(PART)), "{:?}", names(&inside));
    }

    #[test]
    fn an_export_does_not_write_beside_its_destination() {
        let (data, out) = (folder("export-data"), folder("export-out"));
        let dest = out.child("take.mp3").unwrap();
        let export = export_to(&data, dest.clone()).unwrap();
        if crate::flavour::APP_STORE {
            assert!(export.engine_path.as_path().starts_with(data.join(EXPORTS).as_path()));
            assert_eq!(export.engine_path.as_path().file_name(), dest.as_path().file_name());
        } else {
            assert_eq!(export.engine_path, dest);
        }
        export.engine_path.write("sound").unwrap();
        assert_eq!(export.finish().unwrap(), 5);
        assert_eq!(names(&out), ["take.mp3"]);
        assert_eq!(dest.read_to_string().unwrap(), "sound");
        if crate::flavour::APP_STORE {
            assert_eq!(names(&data.join(EXPORTS)), Vec::<String>::new());
        }
    }

    #[test]
    #[cfg(feature = "appstore")]
    fn a_restored_redub_session_still_has_its_file() {
        let data = folder("clean");
        let imports = data.join(IMPORTS);
        let (redub, draft, gone) =
            (new_folder(&imports).unwrap(), new_folder(&imports).unwrap(), new_folder(&imports).unwrap());
        let film = redub.child("Фільм.mp4").unwrap();
        let book = draft.child("book.txt").unwrap();
        for f in [&film, &book, &gone.child("old.mp4").unwrap()] {
            f.write("x").unwrap();
        }
        data.join("redub-session.json").write(serde_json::json!({ "file": { "path": film }}).to_string()).unwrap();
        data.join("book-drafts").create_dir_all().unwrap();
        data.join("book-drafts")
            .child("index.json")
            .unwrap()
            .write(serde_json::json!([[book, "x"]]).to_string())
            .unwrap();
        new_folder(&data.join(EXPORTS)).unwrap();
        clean_up(&data);
        assert!(film.is_file() && book.is_file());
        assert!(!gone.exists() && !data.join(EXPORTS).exists());
    }
}
