use mimvox_licence::cloud::Kind;
use serde_json::Value;

use super::{Failure, Part};

/// Every param of `tts.generate`.
const SPEAK: [&str; 12] = [
    "voice_id",
    "text",
    "expressiveness",
    "voice_match",
    "quality",
    "speed",
    "language",
    "output_format",
    "accent",
    "native_voice",
    "exact_stress",
    "model",
];
/// Every param of `book.start`.
const BOOK: [&str; 20] = [
    "title",
    "source",
    "format",
    "chapters",
    "voice_id",
    "language",
    "expressiveness",
    "voice_match",
    "quality",
    "speed",
    "accent",
    "native_voice",
    "output_format",
    "m4b",
    "read_titles",
    "ref",
    "voices",
    "cast",
    "exact_stress",
    "model",
];
const CHAPTER: [&str; 3] = ["title", "text", "number"];

/// Refuses a param the engine's method does not have: the engine ignores it, and the customer would pay for work
/// without it.
pub(super) fn only(params: &Value, known: &[&str], what: &str) -> Result<(), Failure> {
    let params = params.as_object().ok_or_else(Failure::unreadable_params)?;
    let unknown: Vec<_> = params.keys().map(String::as_str).filter(|name| !known.contains(name)).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(Failure::new("bad_request", format!("{what} in the cloud cannot be made with: {}.", unknown.join(", "))))
}

/// The params of a text or a book, whose model, text and stress `check_paid` and `check_texts` hold to the price.
pub(super) fn check_spoken(part: &Part) -> Result<(), Failure> {
    let params = &part.recipe.params;
    if part.recipe.kind == Kind::Speak {
        only(params, &SPEAK, "A text")?;
    } else {
        only(params, &BOOK, "A book")?;
        for chapter in params["chapters"].as_array().into_iter().flatten() {
            only(chapter, &CHAPTER, "A chapter")?;
        }
    }
    let roles = ["men", "women"].map(|role| &params["voices"][role]);
    for voice in roles.into_iter().filter(|voice| !voice.is_null()).chain([&params["voice_id"]]) {
        // The engine would look for any other among its files.
        if !part.recipe.voices.iter().any(|brought| *voice == brought.id) {
            return Err(Failure::new("bad_request", "The job names a voice that it does not bring."));
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn assert_decided(allowed: &[&str], refused: &[&str], fields: &Value) {
    let mut ours = [allowed, refused].concat();
    let mut theirs: Vec<_> = fields.as_object().unwrap().keys().map(String::as_str).collect();
    ours.sort_unstable();
    theirs.sort_unstable();
    assert_eq!(ours, theirs, "allow a new param only if the price and the customer's files bear it, else refuse it");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an engine's method has and a job in the cloud may not ask for.
    const SPEAK_REFUSED: [&str; 0] = [];
    const BOOK_REFUSED: [&str; 0] = [];
    const CHAPTER_REFUSED: [&str; 0] = [];

    #[test]
    fn every_param_of_the_engines_methods_is_allowed_or_refused() {
        let described: Value = serde_json::from_str(include_str!("../../../api/openapi/methods.json")).unwrap();
        let method = |name: &str| {
            let all = described["methods"].as_array().unwrap();
            all.iter().find(|m| m["name"] == name).unwrap()["params"]["properties"].clone()
        };
        let book = method("book.start");
        assert_decided(&SPEAK, &SPEAK_REFUSED, &method("tts.generate"));
        assert_decided(&BOOK, &BOOK_REFUSED, &book);
        assert_decided(&CHAPTER, &CHAPTER_REFUSED, &book["chapters"]["items"]["properties"]);
    }
}
