use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use mimvox_engine_client::path::FullPath;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::channel::{HashedFile, hex};
use crate::files::{PART, VOICE};
use crate::wire::FileRef;

/// The hashes of the clips already read: a voice speaks thousands of blocks.
#[derive(Default)]
pub struct Files(HashMap<FullPath, Known>);

struct Known {
    modified: SystemTime,
    size: u64,
    sha256: String,
}

fn told(role: &str, name: &str, file: &HashedFile) -> FileRef {
    FileRef { role: role.into(), name: name.into(), sha256: file.sha256.clone(), size: file.size }
}

fn path(asked: &Value) -> io::Result<FullPath> {
    Ok(FullPath::full(asked.as_str().unwrap_or_default())?)
}

impl Files {
    /// The clips of a block, opened, and how the receiver is told of them.
    pub fn of(&mut self, asked: &Value) -> io::Result<(Vec<FileRef>, Vec<HashedFile>)> {
        let clip = path(&asked["reference"])?;
        let reference = self.clip(&clip)?;
        let mut refs = vec![told("reference", "reference.wav", &reference)];
        let transcript = transcript(&clip, &reference);
        let mut files = vec![reference];
        if let Some(transcript) = transcript {
            refs.push(told("prompt", "reference.omnivoice.json", &transcript));
            files.push(transcript);
        }
        if !asked["timbre"].is_null() {
            let timbre = self.clip(&path(&asked["timbre"])?)?;
            refs.push(told("timbre", "timbre.wav", &timbre));
            files.push(timbre);
        }
        Ok((refs, files))
    }

    fn clip(&mut self, path: &FullPath) -> io::Result<HashedFile> {
        let file = path.open()?;
        let about = file.metadata()?;
        let (modified, size) = (about.modified()?, about.len());
        if let Some(known) = self.0.get(path).filter(|k| k.modified == modified && k.size == size) {
            return Ok(HashedFile { sha256: known.sha256.clone(), size, file, start: 0 });
        }
        let file = HashedFile::read(file)?;
        self.0.insert(path.clone(), Known { modified, size: file.size, sha256: file.sha256.clone() });
        Ok(file)
    }
}

/// A trained voice, read once; it goes over in parts, so that a clip or a break does not wait for all of it.
pub struct Voice {
    file: File,
    pub sha256: String,
    pub size: u64,
    pub parts: Vec<FileRef>,
}

impl Voice {
    pub fn read(path: FullPath) -> io::Result<Self> {
        let mut file = path.open()?;
        let (mut whole, mut parts, mut size) = (Sha256::new(), Vec::new(), 0);
        loop {
            let mut part = Vec::new();
            file.by_ref().take(PART).read_to_end(&mut part)?;
            if part.is_empty() {
                break;
            }
            whole.update(&part);
            size += part.len() as u64;
            let sha256 = hex(&Sha256::digest(&part));
            parts.push(FileRef { role: VOICE.into(), name: parts.len().to_string(), sha256, size: part.len() as u64 });
        }
        Ok(Self { file, sha256: hex(&whole.finalize()), size, parts })
    }

    pub fn part(self: &Arc<Self>, sha256: &str) -> Option<Part> {
        let at = self.parts.iter().position(|p| p.sha256 == sha256)?;
        Some(Part { of: Arc::downgrade(self), at })
    }
}

/// Opened only when it is its turn: a large voice has hundreds.
pub struct Part {
    of: Weak<Voice>,
    at: usize,
}

impl Part {
    /// Nothing once the voice is not wanted any more.
    pub fn open(&self) -> Option<io::Result<HashedFile>> {
        let voice = self.of.upgrade()?;
        let FileRef { sha256, size, .. } = voice.parts[self.at].clone();
        let start = self.at as u64 * PART;
        Some(voice.file.try_clone().map(|file| HashedFile { file, sha256, size, start }))
    }
}

/// What the engine wrote down of the clip, unless it is of an older one: `sig` is the clip's time in ns and its size.
fn transcript(clip: &FullPath, opened: &HashedFile) -> Option<HashedFile> {
    let modified = opened.file.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mut file = HashedFile::read(clip.with_extension("omnivoice.json").open().ok()?).ok()?;
    file.file.rewind().ok()?;
    let mut text = String::new();
    file.file.read_to_string(&mut text).ok()?;
    let said: Value = serde_json::from_str(&text).ok()?;
    let sig = &said["sig"];
    let fits = sig[0].as_u64().map(u128::from) == Some(modified.as_nanos()) && sig[1].as_u64() == Some(opened.size);
    fits.then_some(file)
}
