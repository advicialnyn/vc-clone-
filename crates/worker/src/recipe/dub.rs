use std::path::Path;
use std::time::Instant;

use mimvox_engine_client::protocol::{RedubDone, RedubProgress};
use mimvox_licence::cloud::{media_units, wav_ms};
use serde_json::{Value, json};

use super::{Failure, Limits, MadeFile, Part, Ran, Sink, extension, hand_over, input, job_event, read, start_job};
use crate::engine::Engine;

/// Another ffmpeg than the user's reads a file's length a little differently.
const LONGER_S: u64 = 2;
/// Every param of `redub.dub`. The engine ignores any other, and the customer would pay for a dub without it.
const PARAMS: [&str; 19] = [
    "path",
    "voice_id",
    "source_language",
    "target_language",
    "translator",
    "review",
    "expressiveness",
    "voice_match",
    "quality",
    "speed",
    "accent",
    "native_voice",
    "output_format",
    "output",
    "keep_background",
    "subtitles",
    "subtitle_position",
    "timing",
    "model",
];

pub(super) fn check(part: &Part) -> Result<(), Failure> {
    if part.positions != [0] || part.units.len() != 1 {
        return Err(Failure::not_paid());
    }
    let params = part.recipe.params.as_object().ok_or_else(Failure::unreadable_params)?;
    let unknown: Vec<_> = params.keys().map(String::as_str).filter(|name| !PARAMS.contains(name)).collect();
    if !unknown.is_empty() {
        let message = format!("A dub in the cloud cannot be made with: {}.", unknown.join(", "));
        return Err(Failure::new("bad_request", message));
    }
    media(part).map(|_| ())
}

fn media(part: &Part) -> Result<Value, Failure> {
    let name = part.recipe.media.as_deref().ok_or_else(Failure::missing_input)?;
    Ok(json!(input(part, name)?))
}

pub(super) fn dub(
    engine: &Engine,
    part: &Part,
    mut params: Value,
    sink: &mut dyn Sink,
    limits: Limits,
    started: Instant,
) -> Result<Ran, Failure> {
    check_parts(engine, &params)?;
    let media = media(part)?;
    let probed = engine.call("redub.probe", json!({ "path": media }))?;
    let paid = part.units.first().ok_or_else(Failure::not_paid)?;
    if media_units(seconds(&probed)?) > paid.saturating_add(LONGER_S) {
        return Err(Failure::new("mismatch", "The media file is longer than what was paid for."));
    }
    params["path"] = media;
    params["review"] = false.into();

    let (job, _, accepted) = start_job(engine, "redub.dub", &params, limits)?;
    loop {
        let (event, data) = job_event(engine, &job)?;
        match event.as_str() {
            "redub.progress" => sink.progress(read::<RedubProgress>(data)?.pct / 100.0),
            "redub.done" => {
                // The engine finishes with the voice alone when the separation fails.
                if keeps_music(&params) && data["keep_background"] != true {
                    let failure = Failure::new("internal", "The music of the file could not be kept.");
                    return Err(Failure { reason: Some("music_removal".into()), ..failure });
                }
                let done: RedubDone = read(data.clone())?;
                let ran = Ran {
                    load_s: (accepted - started).as_secs_f32(),
                    work_s: accepted.elapsed().as_secs_f32(),
                    audio_s: done.duration_s,
                };
                for file in files(done, data)? {
                    hand_over(sink, file)?;
                }
                return Ok(ran);
            }
            _ => {}
        }
    }
}

/// The longer of what the file's header says and what the engine decoded: a header can be wrong, and the engine dubs
/// all there is.
fn seconds(probed: &Value) -> Result<f64, Failure> {
    let says = probed["duration_s"].as_f64().filter(|says| *says > 0.0 && probed["has_audio"] == true);
    let says = says.ok_or_else(|| Failure::new("bad_request", "The media file has no sound to dub."))?;
    let plays = probed["preview_path"].as_str().and_then(|preview| wav_ms(Path::new(preview)).ok());
    let plays = plays.ok_or_else(|| Failure::new("mismatch", "The media file's length could not be measured."))?;
    Ok(says.max(plays as f64 / 1000.0))
}

fn keeps_music(params: &Value) -> bool {
    params["keep_background"].as_bool().unwrap_or(params["output"] == "video")
}

fn translates(params: &Value) -> bool {
    let code = |name: &str| {
        let named = params[name].as_str().unwrap_or_default().trim().to_lowercase();
        named.split(['-', '_']).next().unwrap_or_default().to_owned()
    };
    let target = Some(code("target_language")).filter(|code| !code.is_empty()).unwrap_or("en".into());
    code("source_language") != target
}

fn check_parts(engine: &Engine, params: &Value) -> Result<(), Failure> {
    let missing = if translates(params) && !engine.has("translation") && !engine.has("better_translation") {
        "translation"
    } else if keeps_music(params) && !engine.has("music_removal") {
        "music_removal"
    } else {
        return Ok(());
    };
    let failure = Failure::new("not_ready", format!("The voice engine does not have the part {missing}."));
    Err(Failure { reason: Some(missing.into()), ..failure })
}

/// The sound, the video when there is one, the sidecar when there is one and the event's fields without its paths.
fn files(done: RedubDone, mut fields: Value) -> Result<Vec<MadeFile>, Failure> {
    let sidecar = done.path.with_extension("result.json");
    let told = done.path.with_extension("done.json");
    if let Some(fields) = fields.as_object_mut() {
        fields.retain(|name, _| !matches!(name.as_str(), "path" | "path_play" | "video_path"));
    }
    std::fs::write(&told, fields.to_string())
        .map_err(|_| Failure::new("internal", "The result's details could not be saved."))?;

    let mut files = Vec::new();
    for path in [Some(done.path), done.video_path].into_iter().flatten() {
        files.push(MadeFile { name: format!("out-0000.{}", extension(&path)?), index: None, path });
    }
    if sidecar.is_file() {
        files.push(MadeFile { name: "out-0000.result.json".into(), index: None, path: sidecar });
    }
    files.push(MadeFile { name: "out-0000.done.json".into(), index: Some(0), path: told });
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn the_params_are_those_of_the_engines_method() {
        let described: Value = serde_json::from_str(include_str!("../../../api/openapi/methods.json")).unwrap();
        let method = described["methods"].as_array().unwrap().iter().find(|m| m["name"] == "redub.dub").unwrap();
        let theirs = method["params"]["properties"].as_object().unwrap().keys().map(String::as_str);
        assert_eq!(BTreeSet::from(PARAMS), theirs.collect());
    }
}
