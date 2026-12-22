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
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn the_params_are_those_of_the_engines_methods() {
        let described: Value = serde_json::from_str(include_str!("../../../api/openapi/methods.json")).unwrap();
        let method = |name: &str| {
            let all = described["methods"].as_array().unwrap();
            all.iter().find(|m| m["name"] == name).unwrap()["params"]["properties"].clone()
        };
        let names = |fields: &Value| fields.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
        let ours = |known: &[&str]| known.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
        let book = method("book.start");
        assert_eq!(ours(&SPEAK), names(&method("tts.generate")));
        assert_eq!(ours(&BOOK), names(&book));
        assert_eq!(ours(&CHAPTER), names(&book["chapters"]["items"]["properties"]));
    }
}
