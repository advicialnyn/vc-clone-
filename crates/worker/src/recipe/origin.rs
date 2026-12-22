use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::Path;

/// The comments the engine writes into a WAV of generated speech, and of speech whose origin it could not read.
const AI: &str = "AI-generated with Mimvox";
const UNREAD: &str = "Mimvox: the origin of this sound is not known";
const LARGEST_LIST: u64 = 1 << 20;

/// The engine's reason to refuse a recording in Commercial mode, by the comments in the file.
pub(super) fn refusal(wav: &Path) -> Option<&'static str> {
    let Ok(comments) = comments(wav) else { return Some("voice_origin_unknown") };
    if comments.iter().any(|comment| is_personal(comment)) {
        return Some("personal_voice");
    }
    comments.iter().any(|comment| comment == UNREAD).then_some("voice_origin_unknown")
}

/// Generated without a licence; the engine names those of commercial speech after the words.
fn is_personal(comment: &str) -> bool {
    let Some(rest) = comment.strip_prefix(AI) else { return false };
    let licences = rest.strip_prefix(", licence ").or_else(|| rest.strip_prefix(", licences "));
    let is_licence = |label: &str| {
        let number = label.strip_prefix("MVX-").filter(|digits| digits.len() == 7);
        number.and_then(|digits| digits.parse().ok()).is_some_and(|number: u32| (1..1 << 20).contains(&number))
    };
    !licences.is_some_and(|labels| labels.split(", ").all(is_licence))
}

fn comments(wav: &Path) -> Result<Vec<String>> {
    let mut file = File::open(wav)?;
    let end = file.metadata()?.len();
    let mut at = 12;
    let mut comments = Vec::new();
    while at + 8 <= end {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let size = size(&head);
        if &head[..4] == b"LIST" {
            if size > LARGEST_LIST {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut list = vec![0; size as usize];
            file.read_exact(&mut list)?;
            comments.extend(in_list(&list)?);
        }
        at += 8 + size + size % 2;
    }
    Ok(comments)
}

fn in_list(list: &[u8]) -> Result<Vec<String>> {
    let Some(mut rest) = list.strip_prefix(b"INFO") else { return Ok(Vec::new()) };
    let mut comments = Vec::new();
    while let Some((head, after)) = rest.split_first_chunk::<8>() {
        let size = size(head) as usize;
        let text = after.get(..size).ok_or_else(|| Error::from(ErrorKind::InvalidData))?;
        if &head[..4] == b"ICMT" {
            let text = text.split(|&byte| byte == 0).next().unwrap_or_default();
            comments.push(String::from_utf8_lossy(text).into_owned());
        }
        rest = after.get(size + size % 2..).unwrap_or_default();
    }
    Ok(comments)
}

fn size(head: &[u8; 8]) -> u64 {
    let [.., a, b, c, d] = *head;
    u32::from_le_bytes([a, b, c, d]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_comments_are_the_engines() {
        let engine = include_str!("../../../../engine/src/mimvox_engine/audio_util.py");
        assert!(
            engine.contains(&format!("AI_TAG = \"{AI}\"")) && engine.contains(&format!("UNREAD_TAG = \"{UNREAD}\""))
        );
    }

    #[test]
    fn only_speech_with_its_licences_named_is_commercial() {
        for (rest, personal) in [
            ("", true),
            (", licence MVX-0427193", false),
            (", licences MVX-0000001, MVX-0427193", false),
            (", licence MVX-0000000", true),
            (", licence MVX-1048576", true),
            (", licence MVX-04271931", true),
            (", licence MVX-0427193 and more", true),
            (", licences MVX-0000001, Personal", true),
        ] {
            assert_eq!(is_personal(&format!("{AI}{rest}")), personal, "{rest}");
        }
        assert!(!is_personal("My own recording"));
    }
}
