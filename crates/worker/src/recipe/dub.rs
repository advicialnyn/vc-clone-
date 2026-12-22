use std::time::Instant;

use mimvox_engine_client::protocol::{RedubDone, RedubProgress};
use mimvox_licence::cloud::media_units;
use serde_json::{Value, json};

use super::{Failure, Limits, MadeFile, Part, Ran, Sink, extension, hand_over, input, job_event, read, start_job};
use crate::engine::Engine;

/// Another ffmpeg than the user's reads a file's length a little differently.
const LONGER_S: u64 = 2;
/// What `redub.render` takes and `redub.dub` ignores: an edited transcript, another kind of job, chosen pictures.
const NOT_IN_A_DUB: [&str; 7] = ["segments", "translated", "mode", "result_mode", "images", "picture", "transitions"];

pub(super) fn check(part: &Part) -> Result<(), Failure> {
    if part.positions != [0] || part.units.len() != 1 {
        return Err(Failure::not_paid());
    }
    let params = &part.recipe.params;
    let asked: Vec<_> = NOT_IN_A_DUB.into_iter().filter(|name| asks(&params[*name])).collect();
    if !asked.is_empty() {
        let message = format!("A dub in the cloud cannot be made with: {}.", asked.join(", "));
        return Err(Failure::new("bad_request", message));
    }
    media(part).map(|_| ())
}

fn asks(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Array(items) => !items.is_empty(),
        Value::String(text) => !matches!(text.as_str(), "" | "own"),
        _ => true,
    }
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
    let seconds = probed["duration_s"].as_f64().ok_or_else(Failure::unreadable)?;
    let paid = part.units.first().ok_or_else(Failure::not_paid)?;
    if media_units(seconds) > paid.saturating_add(LONGER_S) {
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

/// The engine itself goes on without the music when it cannot separate it.
fn check_parts(engine: &Engine, params: &Value) -> Result<(), Failure> {
    let keeps_music = params["keep_background"].as_bool().unwrap_or(params["output"] == "video");
    let missing = [("translation", true), ("music_removal", keeps_music)]
        .into_iter()
        .find(|(part, needed)| *needed && !engine.has(part));
    match missing {
        Some((part, _)) => Err(Failure {
            reason: Some(part.into()),
            ..Failure::new("not_ready", format!("The voice engine does not have the part {part}."))
        }),
        None => Ok(()),
    }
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
