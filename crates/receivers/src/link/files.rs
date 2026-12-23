use std::collections::HashMap;
use std::io::{self, Read, Seek};
use std::time::{SystemTime, UNIX_EPOCH};

use mimvox_engine_client::path::FullPath;
use serde_json::Value;

use crate::channel::HashedFile;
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
            return Ok(HashedFile { sha256: known.sha256.clone(), size, file });
        }
        let file = HashedFile::read(file)?;
        self.0.insert(path.clone(), Known { modified, size: file.size, sha256: file.sha256.clone() });
        Ok(file)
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
