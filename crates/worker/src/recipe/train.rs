use std::time::Instant;

use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::protocol::TrainProgress;
use mimvox_licence::cloud::{train_units, wav_ms};
use serde_json::{Value, json};

use super::{
    Failure, Limits, MadeFile, Part, Ran, Sink, hand_over, import_voice, input, job_event, origin, read, start_job,
};
use crate::engine::Engine;

const EPOCHS: std::ops::RangeInclusive<u32> = 1..=2000;
/// The engine rounds each recording's length to 10 ms.
const LONGER_S: f64 = 2.0;

struct Paid {
    epochs: u32,
    files: Vec<FullPath>,
    seconds: f64,
}

pub(super) fn check(part: &Part) -> Result<(), Failure> {
    paid(part).map(|_| ())
}

/// The training the recipe asks for, which is the one that was paid for.
fn paid(part: &Part) -> Result<Paid, Failure> {
    let (&[0], &[units]) = (part.positions, part.units) else { return Err(Failure::not_paid()) };
    let epochs = epochs(&part.recipe.params)?;
    if part.recipe.voices.len() != 1 {
        return Err(Failure::new("bad_request", "A training is of one voice."));
    }
    let names = &part.recipe.dataset;
    if names.iter().enumerate().any(|(i, name)| !is_plain(name) || names[..i].contains(name)) {
        return Err(Failure::new("bad_request", "The names of the recordings cannot be used."));
    }
    let files = names.iter().map(|name| input(part, name)).collect::<Result<Vec<_>, _>>()?;
    let lengths: Option<Vec<u64>> = files.iter().map(|file| wav_ms(file.as_path()).ok()).collect();
    let ms = lengths.ok_or_else(another_dataset)?.into_iter().fold(0, u64::saturating_add);
    if files.is_empty() || train_units(ms, epochs) != units {
        return Err(another_dataset());
    }
    if let Some(reason) = files.iter().find_map(|file| origin::refusal(file.as_path())) {
        return Err(not_for_sale(reason));
    }
    Ok(Paid { epochs, files, seconds: ms as f64 / 1000.0 })
}

/// `epochs` is all a customer may set: the price knows no other param of `train.start`.
fn epochs(params: &Value) -> Result<u32, Failure> {
    let params = params.as_object().ok_or_else(Failure::unreadable_params)?;
    let unknown: Vec<_> = params.keys().map(String::as_str).filter(|name| *name != "epochs").collect();
    if !unknown.is_empty() {
        let message = format!("A training in the cloud cannot be made with: {}.", unknown.join(", "));
        return Err(Failure::new("bad_request", message));
    }
    let epochs = params.get("epochs").and_then(Value::as_u64).and_then(|epochs| u32::try_from(epochs).ok());
    epochs.filter(|epochs| EPOCHS.contains(epochs)).ok_or_else(|| {
        let message = format!("A training has {} to {} epochs.", EPOCHS.start(), EPOCHS.end());
        Failure::new("bad_request", message)
    })
}

fn is_plain(name: &str) -> bool {
    name.ends_with(".wav") && !name.starts_with('.') && !name.contains(['/', '\\'])
}

fn another_dataset() -> Failure {
    Failure::new("mismatch", "The recordings are not the ones that were paid for.")
}

pub(super) fn train(
    engine: &Engine,
    part: &Part,
    sink: &mut dyn Sink,
    limits: Limits,
    started: Instant,
) -> Result<Ran, Failure> {
    if !engine.has("training") {
        return Err(Failure::missing_part("training"));
    }
    let paid = paid(part)?;
    let bundle = part.recipe.voices.first().ok_or_else(Failure::missing_input)?;
    let (voice, about) = import_voice(engine, part, &bundle.file)?;
    // Asked now: `dataset.summary` cuts the voice a new sample, and the engine then forgets where the old one came from.
    may_be_sold(&about)?;
    copy_dataset(engine, &voice, &paid.files)?;
    check_recordings(&engine.call("dataset.summary", json!({ "voice_id": voice }))?, &paid)?;

    let params = json!({ "voice_id": voice, "epochs": paid.epochs });
    let (job, _, accepted) = start_job(engine, "train.start", &params, limits)?;
    let mut reached = 0.0_f32;
    loop {
        let (event, data) = job_event(engine, &job)?;
        match event.as_str() {
            "train.progress" => {
                // A training that ran out of memory learns again from the start.
                reached = reached.max((read::<TrainProgress>(data)?.pct / 100.0).clamp(0.0, 1.0));
                sink.progress(reached);
            }
            "train.done" => {
                let ran = Ran {
                    load_s: (accepted - started).as_secs_f32(),
                    work_s: accepted.elapsed().as_secs_f32(),
                    audio_s: paid.seconds as f32,
                };
                for file in files(engine, &voice, &data)? {
                    hand_over(sink, file)?;
                }
                return Ok(ran);
            }
            "train.paused" => return Err(Failure::new("internal", "The voice engine paused the training.")),
            _ => {}
        }
    }
}

/// The engine's own refusals of a voice in Commercial mode.
fn may_be_sold(voice: &Value) -> Result<(), Failure> {
    for (name, reason) in [("not_commercial", "personal_voice"), ("origin_unknown", "voice_origin_unknown")] {
        if voice[name] != false {
            return Err(not_for_sale(reason));
        }
    }
    Ok(())
}

fn not_for_sale(reason: &str) -> Failure {
    let failure = Failure::new("bad_request", "The voice cannot be used in Commercial mode.");
    Failure { reason: Some(reason.into()), ..failure }
}

/// The engine reads only recordings named `part<N>.wav`.
fn copy_dataset(engine: &Engine, voice: &str, files: &[FullPath]) -> Result<(), Failure> {
    let failed = || Failure::new("internal", "The recordings could not be copied.");
    let folder = engine.data().join("voices").child(voice).map_err(|_| failed())?.join("dataset");
    folder.create_dir_all().map_err(|_| failed())?;
    for (at, file) in files.iter().enumerate() {
        let part = folder.child(format!("part{}.wav", at + 1)).map_err(|_| failed())?;
        file.copy(&part).map_err(|_| failed())?;
    }
    Ok(())
}

/// The engine measures what each file plays, and a header can say less.
fn check_recordings(summary: &Value, paid: &Paid) -> Result<(), Failure> {
    let parts = summary["parts"].as_array().ok_or_else(Failure::unreadable)?;
    let plays: Option<f64> = parts.iter().map(|part| part["duration_s"].as_f64()).sum();
    if parts.len() != paid.files.len() || plays.ok_or_else(Failure::unreadable)? > paid.seconds + LONGER_S {
        return Err(another_dataset());
    }
    if summary["usable_minutes"].as_f64().ok_or_else(Failure::unreadable)? < 1.0 {
        let message = summary["message"].as_str().ok_or_else(Failure::unreadable)?;
        return Err(Failure::new("bad_request", message));
    }
    Ok(())
}

/// The trained voice, then what the engine says about its training: the voice's id is made from its name and stays out.
fn files(engine: &Engine, voice: &str, done: &Value) -> Result<[MadeFile; 2], Failure> {
    let (bundle, told) = (engine.data().join("voice.mimvoice"), engine.data().join("voice.done.json"));
    engine.call("voices.export", json!({ "id": voice, "dest": bundle }))?;
    told.write(json!({ "epochs": done["epochs"], "elapsed_s": done["elapsed_s"] }).to_string())
        .map_err(|_| Failure::new("internal", "The result's details could not be saved."))?;
    let made = |name: &str, index, file: FullPath| MadeFile { name: name.into(), index, path: file.as_path().into() };
    Ok([made("out-0000.mimvoice", None, bundle), made("out-0000.done.json", Some(0), told)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engines_method_has_no_param_the_recipe_does_not_know() {
        let described: Value = serde_json::from_str(include_str!("../../../api/openapi/methods.json")).unwrap();
        let method = described["methods"].as_array().unwrap().iter().find(|m| m["name"] == "train.start").unwrap();
        let mut params: Vec<_> = method["params"]["properties"].as_object().unwrap().keys().collect();
        params.sort();
        assert_eq!(params, ["epochs", "restart", "voice_id"]);
        let epochs = &method["params"]["properties"]["epochs"];
        assert_eq!((&epochs["minimum"], &epochs["maximum"]), (&json!(EPOCHS.start()), &json!(EPOCHS.end())));
    }
}
