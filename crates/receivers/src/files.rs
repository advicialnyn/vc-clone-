//! The files a host sent to a receiver: kept by their hash, given to the engine under names from a fixed list.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Seek, SeekFrom};

use mimvox_engine_client::path::FullPath;

use crate::wire::FileRef;

pub const MAX_FILE: u64 = 64 << 20;
const LIMIT: u64 = 2 << 30;
/// Of a trained voice: all but the last are as long as this, which passes in 7 s at 5 Mbit/s.
pub const PART: u64 = 4 << 20;
pub const MAX_VOICE: u64 = 1 << 30;
const VOICES_LIMIT: u64 = 2 << 30;
/// The engine reads a file of this name as numbers, never as a pickle: `voicefile.py`.
const SUFFIX: &str = "voice";

pub const REFERENCE: &str = "reference";
pub const PROMPT: &str = "prompt";
pub const TIMBRE: &str = "timbre";
pub const VOICE: &str = "voice";
pub const OUT: &str = "out";

/// Where the engine finds the files of one block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    pub reference: FullPath,
    pub timbre: Option<FullPath>,
}

/// The clips of one voice in a folder; `prompt` is the hash it was sent with, for the engine rewrites it there.
struct Voice {
    size: u64,
    prompt: Option<String>,
}

/// A trained voice, or as much of it as has come.
struct Trained {
    sha256: String,
    size: u64,
    parts: Vec<(String, bool)>,
}

impl Trained {
    fn is_whole(&self) -> bool {
        self.parts.iter().all(|(_, here)| *here)
    }
}

/// One host's files, in a folder of their own that goes with it.
pub struct Files {
    root: FullPath,
    limit: u64,
    held: HashMap<String, u64>,
    voices: HashMap<String, Voice>,
    /// The oldest first.
    trained: Vec<Trained>,
    made: u64,
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The name in a voice's folder that goes with a role.
fn name(role: &str) -> Option<&'static str> {
    match role {
        REFERENCE => Some("reference.wav"),
        PROMPT => Some("reference.omnivoice.json"),
        TIMBRE => Some("timbre.wav"),
        _ => None,
    }
}

/// Whether a block may come with these files: one of each role at most, under its one name.
pub fn acceptable(files: &[FileRef]) -> bool {
    let count = |role: &str| files.iter().filter(|f| f.role == role).count();
    files.iter().all(|f| name(&f.role) == Some(&f.name) && is_hash(&f.sha256) && f.size <= MAX_FILE)
        && count(REFERENCE) == 1
        && count(PROMPT) <= 1
        && count(TIMBRE) <= 1
}

/// Whether these are the parts of a trained voice of `size` bytes, in their order.
pub fn is_voice(sha256: &str, size: u64, parts: &[FileRef]) -> bool {
    let length = |at: usize| (size - at as u64 * PART).min(PART);
    is_hash(sha256)
        && (1..=MAX_VOICE).contains(&size)
        && parts.len() as u64 == size.div_ceil(PART)
        && parts
            .iter()
            .enumerate()
            .all(|(at, p)| p.role == VOICE && p.name == at.to_string() && is_hash(&p.sha256) && p.size == length(at))
}

fn private_folder(dir: &FullPath) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    dir.create_dir_with(&builder)
}

fn gone(done: io::Result<()>) -> io::Result<()> {
    done.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

fn base(data_dir: &FullPath) -> FullPath {
    data_dir.join("tmp/receiver")
}

/// The folder of one host's files, made by [`Files::new`].
pub fn root(data_dir: &FullPath, number: u64) -> FullPath {
    base(data_dir).child(number.to_string()).expect("a number is one name")
}

/// Deletes what every host sent, also before an earlier end of this program.
pub fn clear(data_dir: &FullPath) -> io::Result<()> {
    gone(base(data_dir).remove_dir_all())
}

impl Files {
    pub fn new(root: FullPath) -> io::Result<Self> {
        gone(root.remove_dir_all())?;
        private_folder(&root)?;
        let (held, voices, trained) = (HashMap::new(), HashMap::new(), Vec::new());
        Ok(Self { root, limit: LIMIT, held, voices, trained, made: 0 })
    }

    pub fn root(&self) -> FullPath {
        self.root.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty() && self.trained.is_empty()
    }

    pub fn has_trained_voices(&self) -> bool {
        !self.trained.is_empty()
    }

    /// Where a trained voice is once all of it has come; nothing is there before.
    pub fn trained_voice(&self, sha256: &str) -> Option<FullPath> {
        let voice = self.trained.iter().find(|t| t.sha256 == sha256 && t.is_whole())?;
        self.root.child(format!("{}.{SUFFIX}", voice.sha256)).ok().filter(FullPath::is_file)
    }

    fn coming(&self, sha256: &str) -> io::Result<FullPath> {
        Ok(self.root.child(format!("{sha256}.part"))?)
    }

    /// The hashes of the parts still to be sent of a voice that [`is_voice`].
    pub fn lacking_of_voice(&mut self, sha256: &str, size: u64, parts: &[FileRef]) -> io::Result<Vec<String>> {
        private_folder(&self.root)?;
        let root = self.root.clone();
        let there = |t: &Trained| {
            let name = if t.is_whole() { SUFFIX } else { "part" };
            let file = root.child(format!("{}.{name}", t.sha256)).ok().and_then(|p| p.metadata().ok());
            file.is_some_and(|m| m.len() == t.size)
        };
        self.trained.retain(there);
        if !self.trained.iter().any(|t| t.sha256 == sha256) {
            while self.trained.iter().map(|t| t.size).sum::<u64>() + size > VOICES_LIMIT {
                let old = self.trained.remove(0);
                self.delete(&old.sha256)?;
            }
            self.coming(sha256)?.create()?.set_len(size)?;
            let parts = parts.iter().map(|p| (p.sha256.clone(), false)).collect();
            self.trained.push(Trained { sha256: sha256.to_owned(), size, parts });
        }
        let mut lacking: Vec<String> = Vec::new();
        let voice = self.trained.iter().find(|t| t.sha256 == sha256);
        for (part, _) in voice.iter().flat_map(|v| &v.parts).filter(|(_, here)| !here) {
            if !lacking.contains(part) {
                lacking.push(part.clone());
            }
        }
        Ok(lacking)
    }

    pub fn lacks_part(&self, sha256: &str) -> bool {
        self.trained.iter().any(|t| t.parts.iter().any(|(part, here)| part == sha256 && !here))
    }

    /// Takes a part that was received whole and has this hash. Tells which voices are complete with it.
    pub fn keep_part(&mut self, sha256: &str, mut from: std::fs::File) -> io::Result<Vec<String>> {
        let mut complete = Vec::new();
        for at in 0..self.trained.len() {
            let name = self.trained[at].sha256.clone();
            let path = self.coming(&name)?;
            for part in 0..self.trained[at].parts.len() {
                if self.trained[at].parts[part].0 != sha256 || self.trained[at].parts[part].1 {
                    continue;
                }
                let mut to = path.open_with(fs::OpenOptions::new().write(true))?;
                to.seek(SeekFrom::Start(part as u64 * PART))?;
                from.rewind()?;
                io::copy(&mut from, &mut to)?;
                self.trained[at].parts[part].1 = true;
                if self.trained[at].is_whole() {
                    drop(to);
                    path.rename(&self.root.child(format!("{name}.{SUFFIX}"))?)?;
                    complete.push(name.clone());
                }
            }
        }
        Ok(complete)
    }

    fn delete(&self, sha256: &str) -> io::Result<()> {
        gone(self.coming(sha256)?.remove_file())?;
        gone(self.root.child(format!("{sha256}.{SUFFIX}"))?.remove_file())
    }

    pub fn forget_trained_voices(&mut self) -> io::Result<()> {
        std::mem::take(&mut self.trained).iter().try_for_each(|t| self.delete(&t.sha256))
    }

    fn kept(&self, sha256: &str) -> io::Result<FullPath> {
        Ok(self.root.child(sha256)?)
    }

    /// The hashes still to be sent for a block, with room made for them. The engine empties its `tmp` when it
    /// starts, so what is held is looked up on the disk each time.
    pub fn lacking(&mut self, files: &[FileRef]) -> io::Result<Vec<String>> {
        private_folder(&self.root)?;
        let root = self.root.clone();
        let there = |sha: &str, size: u64| {
            root.child(sha).is_ok_and(|p| p.metadata().is_ok_and(|m| m.is_file() && m.len() == size))
        };
        self.held.retain(|sha, size| there(sha, *size));
        self.voices.retain(|voice, _| root.child(voice).is_ok_and(|p| p.is_dir()));
        let mut lacking: Vec<String> = Vec::new();
        for file in files {
            if !self.held.contains_key(&file.sha256) && !lacking.contains(&file.sha256) {
                lacking.push(file.sha256.clone());
            }
        }
        let coming: u64 = files.iter().filter(|f| lacking.contains(&f.sha256)).map(|f| f.size).sum();
        if !lacking.is_empty() && self.used() + coming > self.limit {
            self.forget_all_but(files)?;
        }
        Ok(lacking)
    }

    fn used(&self) -> u64 {
        self.held.values().sum::<u64>() + self.voices.values().map(|v| v.size).sum::<u64>()
    }

    fn forget_all_but(&mut self, files: &[FileRef]) -> io::Result<()> {
        let old = self.held.keys().filter(|sha| !files.iter().any(|f| f.sha256 == **sha));
        for sha in old.cloned().collect::<Vec<_>>() {
            gone(self.kept(&sha)?.remove_file())?;
            self.held.remove(&sha);
        }
        for voice in self.voices.keys().cloned().collect::<Vec<_>>() {
            gone(self.root.child(&voice)?.remove_dir_all())?;
            self.voices.remove(&voice);
        }
        Ok(())
    }

    /// Takes a file that was received whole and has this hash.
    pub fn keep(&mut self, sha256: &str, size: u64, file: tempfile::NamedTempFile) -> io::Result<()> {
        if !is_hash(sha256) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        file.persist(self.kept(sha256)?.as_path()).map_err(|e| e.error)?;
        self.held.insert(sha256.to_owned(), size);
        Ok(())
    }

    /// The files beside each other under their names. The same clips stay untouched in the same folder from block to
    /// block: the models remember a voice by the path and time of its clip.
    pub fn place(&mut self, files: &[FileRef]) -> io::Result<Placed> {
        let of = |role: &str| files.iter().find(|f| f.role == role);
        let reference = of(REFERENCE).ok_or(io::ErrorKind::InvalidInput)?;
        let timbre = of(TIMBRE);
        let voice = format!("voice-{}-{}", reference.sha256, timbre.map_or("", |t| &t.sha256[..16]));
        let folder = self.root.child(&voice)?;
        let size: u64 = files.iter().map(|f| self.held.get(&f.sha256).copied().unwrap_or(f.size)).sum();
        let before = self.voices.get(&voice).map_or(0, |v| v.size);
        if self.used() + size.saturating_sub(before) > self.limit {
            self.forget_all_but(files)?;
        }
        if !self.voices.contains_key(&voice) || !folder.is_dir() {
            let part = self.root.join("voice.part");
            gone(part.remove_dir_all())?;
            private_folder(&part)?;
            self.kept(&reference.sha256)?.copy(&part.join("reference.wav"))?;
            if let Some(timbre) = timbre {
                self.kept(&timbre.sha256)?.copy(&part.join("timbre.wav"))?;
            }
            gone(folder.remove_dir_all())?;
            part.rename(&folder)?;
            self.voices.insert(voice.clone(), Voice { size, prompt: None });
        }
        if let Some(voice) = self.voices.get_mut(&voice) {
            voice.size = voice.size.max(size);
            if let Some(prompt) = of(PROMPT)
                && voice.prompt.as_ref() != Some(&prompt.sha256)
            {
                self.root.child(&prompt.sha256)?.copy_whole(&folder.join("reference.omnivoice.json"))?;
                voice.prompt = Some(prompt.sha256.clone());
            }
        }
        Ok(Placed { reference: folder.join("reference.wav"), timbre: timbre.map(|_| folder.join("timbre.wav")) })
    }

    /// Where the engine writes the next result.
    pub fn next_out(&mut self) -> io::Result<FullPath> {
        self.made += 1;
        Ok(self.root.child(format!("made-{}.wav", self.made))?)
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = self.root.remove_dir_all();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use sha2::{Digest, Sha256};

    use super::*;

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn file(role: &str, name: &str, bytes: &[u8]) -> FileRef {
        FileRef { role: role.into(), name: name.into(), sha256: sha(bytes), size: bytes.len() as u64 }
    }

    struct Fixture {
        files: Files,
        dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let files = Files::new(root(&FullPath::full(dir.path()).unwrap(), 1)).unwrap();
            Self { files, dir }
        }

        fn receive(&mut self, bytes: &[u8]) {
            let mut part = tempfile::NamedTempFile::new_in(self.files.root.as_path()).unwrap();
            part.write_all(bytes).unwrap();
            self.files.keep(&sha(bytes), bytes.len() as u64, part).unwrap();
        }
    }

    #[test]
    fn only_the_names_of_a_voice_are_taken() {
        let good = [
            file(REFERENCE, "reference.wav", b"a"),
            file(PROMPT, "reference.omnivoice.json", b"b"),
            file(TIMBRE, "timbre.wav", b"c"),
        ];
        assert!(acceptable(&good));
        for name in [
            "../reference.wav",
            "reference_uk.wav",
            "reference.wav\0",
            "reference.wav.",
            "C:reference.wav",
            "/etc/passwd",
            "",
            "timbre.wav",
        ] {
            assert!(!acceptable(&[file(REFERENCE, name, b"a")]), "{name:?}");
        }
        assert!(!acceptable(&[]), "no voice");
        assert!(!acceptable(&[good[0].clone(), good[0].clone()]), "twice");
        assert!(!acceptable(&[good[0].clone(), file("model", "model.wav", b"a")]), "an unknown role");
        assert!(!acceptable(&[FileRef { size: MAX_FILE + 1, ..good[0].clone() }]));
        assert!(!acceptable(&[FileRef { size: u64::MAX, ..good[0].clone() }]));
        for hash in ["", "../../x", &"A".repeat(64), &"g".repeat(64), &"a".repeat(63)] {
            assert!(!acceptable(&[FileRef { sha256: hash.into(), ..good[0].clone() }]), "{hash:?}");
        }
    }

    #[test]
    fn a_voice_is_asked_for_once_and_its_clip_is_not_touched_again() {
        let mut f = Fixture::new();
        let voice = [file(REFERENCE, "reference.wav", b"clip"), file(PROMPT, "reference.omnivoice.json", b"{}")];
        assert_eq!(f.files.lacking(&voice).unwrap(), [sha(b"clip"), sha(b"{}")]);
        f.receive(b"clip");
        assert_eq!(f.files.lacking(&voice).unwrap(), [sha(b"{}")]);
        f.receive(b"{}");
        let placed = f.files.place(&voice).unwrap();
        let prompt = placed.reference.with_file_name("reference.omnivoice.json").unwrap();
        assert_eq!(placed.reference.read().unwrap(), b"clip");
        assert_eq!(prompt.read().unwrap(), b"{}");
        let written = placed.reference.metadata().unwrap().modified().unwrap();
        prompt.write("the engine's own").unwrap();
        assert!(f.files.lacking(&voice).unwrap().is_empty());
        assert_eq!(f.files.place(&voice).unwrap(), placed);
        assert_eq!(prompt.read().unwrap(), b"the engine's own");

        let other = [voice[0].clone(), file(PROMPT, "reference.omnivoice.json", b"{1}")];
        f.files.lacking(&other).unwrap();
        f.receive(b"{1}");
        assert_eq!(f.files.place(&other).unwrap(), placed);
        assert_eq!(prompt.read().unwrap(), b"{1}");
        assert_eq!(placed.reference.metadata().unwrap().modified().unwrap(), written);
    }

    #[test]
    fn files_the_engine_removed_are_asked_for_again() {
        let mut f = Fixture::new();
        let voice = [file(REFERENCE, "reference.wav", b"clip")];
        f.files.lacking(&voice).unwrap();
        f.receive(b"clip");
        f.files.place(&voice).unwrap();
        fs::remove_dir_all(f.dir.path().join("tmp")).unwrap();
        assert_eq!(f.files.lacking(&voice).unwrap(), [sha(b"clip")]);
        f.receive(b"clip");
        assert_eq!(f.files.place(&voice).unwrap().reference.read().unwrap(), b"clip");
    }

    #[test]
    fn old_voices_make_room_for_new_ones() {
        let mut f = Fixture::new();
        f.files.limit = 100;
        for bytes in [[7u8; 40], [8u8; 40], [7u8; 40]] {
            let voice = [file(REFERENCE, "reference.wav", &bytes)];
            assert_eq!(f.files.lacking(&voice).unwrap().len(), 1);
            f.receive(&bytes);
            f.files.place(&voice).unwrap();
            assert_eq!(f.files.used(), 80);
            assert_eq!(fs::read_dir(f.files.root.as_path()).unwrap().count(), 2);
        }
    }

    fn on_disk(dir: &std::path::Path) -> u64 {
        let entries = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
        entries.map(|p| if p.is_dir() { on_disk(&p) } else { p.metadata().unwrap().len() }).sum()
    }

    #[test]
    fn voices_of_files_that_are_here_already_stay_within_the_limit() {
        let mut f = Fixture::new();
        f.files.limit = 150;
        let bytes = |first: char, i: u8| format!("{first}{i:09}").into_bytes();
        for (r, t) in [(0, 0), (1, 1), (2, 2), (0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)] {
            let (clip, timbre) = (bytes('r', r), bytes('t', t));
            let voice = [file(REFERENCE, "reference.wav", &clip), file(TIMBRE, "timbre.wav", &timbre)];
            let lacking = f.files.lacking(&voice).unwrap();
            for bytes in [&clip, &timbre].into_iter().filter(|b| lacking.contains(&sha(b))) {
                f.receive(bytes);
            }
            let placed = f.files.place(&voice).unwrap();
            assert_eq!(placed.timbre.unwrap().read().unwrap(), timbre);
            assert!(on_disk(f.files.root.as_path()) <= 150, "{r} {t}: {}", on_disk(f.files.root.as_path()));
        }
    }

    #[test]
    fn a_false_size_and_a_later_transcript_count_as_what_they_are() {
        let mut f = Fixture::new();
        f.files.limit = 100;
        for i in 0..4u8 {
            let (clip, prompt) = ([i; 10], [i + 10; 20]);
            let mut voice = vec![FileRef { size: 1, ..file(REFERENCE, "reference.wav", &clip) }];
            f.files.lacking(&voice).unwrap();
            f.receive(&clip);
            f.files.place(&voice).unwrap();
            voice.push(FileRef { size: 1, ..file(PROMPT, "reference.omnivoice.json", &prompt) });
            if f.files.lacking(&voice).unwrap().contains(&sha(&clip)) {
                f.receive(&clip);
            }
            f.receive(&prompt);
            f.files.place(&voice).unwrap();
            assert!(on_disk(f.files.root.as_path()) <= 100, "{i}: {}", on_disk(f.files.root.as_path()));
        }
    }

    #[test]
    fn nothing_is_left_after_a_host() {
        let mut f = Fixture::new();
        f.receive(b"clip");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(f.files.root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        let root = f.files.root.clone();
        drop(f.files);
        assert!(!root.exists());
    }
}
