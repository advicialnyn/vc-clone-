mod book;
mod dub;
mod origin;
mod params;
mod train;

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::protocol::{EngineError, TtsChunk, TtsDone};
use mimvox_licence::cloud::{Kind, MAX_FILE, Recipe, text_units};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::engine::Engine;

pub struct Part<'a> {
    pub recipe: &'a Recipe,
    pub positions: &'a [u32],
    pub units: &'a [u64],
    pub language: &'a str,
    /// The folder that holds the recipe's files under their names.
    pub inputs: &'a Path,
}

impl Part<'_> {
    /// Some chapters of a book with character voices. The engine finds the speakers from the chapters it is given, so
    /// two parts could give one character different voices.
    pub fn splits_character_voices(&self) -> bool {
        let set = |role: &str| self.recipe.params["voices"][role].as_str().is_some_and(|voice| !voice.is_empty());
        self.recipe.kind == Kind::Book && !self.is_whole_book() && (set("men") || set("women"))
    }

    fn is_whole_book(&self) -> bool {
        self.positions.len() == self.recipe.chapters.len()
    }
}

pub struct MadeFile {
    pub path: PathBuf,
    pub name: String,
    pub index: Option<u32>,
}

pub trait Sink {
    /// A finished file. An error stops the run.
    fn made(&mut self, file: MadeFile) -> anyhow::Result<()>;
    /// 0 to 1 of this part.
    fn progress(&mut self, pct: f32);
    /// The engine has this long to give out what it made, also after the deadline.
    fn collects(&mut self, _within: Duration) {}
}

#[derive(Debug, PartialEq)]
pub struct Failure {
    pub code: String,
    pub message: String,
    /// The engine's stable word for the cause.
    pub reason: Option<String>,
}

impl Failure {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), reason: None }
    }

    fn mismatch() -> Self {
        Self::new("mismatch", "The job's text is not the text that was paid for.")
    }

    fn not_paid() -> Self {
        Self::new("mismatch", "The job is not the one that was paid for.")
    }

    fn missing_input() -> Self {
        Self::new("missing_input", "A file of the job is missing.")
    }

    fn unreadable_params() -> Self {
        Self::new("bad_request", "The job's settings cannot be read.")
    }

    fn missing_part(part: &str) -> Self {
        let failure = Self::new("not_ready", format!("The voice engine does not have the part {part}."));
        Self { reason: Some(format!("{part}_missing")), ..failure }
    }

    fn unreadable() -> Self {
        Self::new("internal", "The voice engine gave an answer that cannot be read.")
    }
}

impl From<EngineError> for Failure {
    fn from(error: EngineError) -> Self {
        Self { code: error.code, message: error.message, reason: error.reason }
    }
}

pub struct Ran {
    /// From the start to the moment the engine took the first job: the voices, and the wait for its models.
    pub load_s: f32,
    pub work_s: f32,
    pub audio_s: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// How long a job may be refused because its model is still loading.
    pub loading: Duration,
    /// Bytes of the largest file that can be handed over.
    pub file: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { loading: Duration::from_secs(600), file: MAX_FILE }
    }
}

/// Checks that the recipe is of this kind and that the engine would speak with this model and no other. The prices of a
/// dub and a training name no model.
pub fn check_paid(recipe: &Recipe, kind: Kind, model: &str) -> Result<(), Failure> {
    if recipe.kind == kind && matches!(kind, Kind::Dub | Kind::Train) {
        return Ok(());
    }
    let params = &recipe.params;
    let mut chapters = params["chapters"].as_array().into_iter().flatten().filter_map(|chapter| chapter.get("model"));
    let named = !matches!(model, "" | "auto") && params["model"] == model && chapters.all(|m| m == model);
    // The engine's `speech_language` reads Ukrainian with HolosTTS when it is asked for OmniVoice with exact stress.
    let ukrainian = params["language"].as_str().is_some_and(|language| language.to_lowercase() == "uk");
    let holos = model == "omnivoice" && ukrainian && params["exact_stress"] != false;
    if recipe.kind != kind || !named || holos {
        return Err(Failure::not_paid());
    }
    Ok(())
}

/// Checks the part against the recipe. Call it before the engine is started.
pub fn check(part: &Part) -> Result<(), Failure> {
    match part.recipe.kind {
        Kind::Dub => dub::check(part)?,
        Kind::Train => train::check(part)?,
        Kind::Speak | Kind::Book => {
            params::check_spoken(part)?;
            check_texts(part)?;
        }
    }
    let recipe = part.recipe;
    let files = recipe.voices.iter().map(|voice| &voice.file).chain(&recipe.media).chain(&recipe.dataset);
    for file in files {
        input(part, file)?;
    }
    Ok(())
}

fn check_texts(part: &Part) -> Result<(), Failure> {
    let sizes = text_units(part.recipe).ok_or_else(Failure::mismatch)?;
    let measured: Option<Vec<u64>> = part.positions.iter().map(|&at| sizes.get(at as usize).copied()).collect();
    if part.positions.is_empty() || measured.as_deref() != Some(part.units) {
        return Err(Failure::mismatch());
    }
    Ok(())
}

pub fn run(engine: &Engine, part: &Part, sink: &mut dyn Sink, limits: Limits) -> Result<Ran, Failure> {
    let started = Instant::now();
    engine.call("engine.language", json!({ "language": part.language }))?;
    let mut params = part.recipe.params.clone();
    if !params.is_object() {
        return Err(Failure::unreadable_params());
    }
    if part.recipe.kind != Kind::Train {
        name_voices(&mut params, &import_voices(engine, part)?);
    }
    match part.recipe.kind {
        Kind::Speak => speak(engine, part, &params, sink, limits, started),
        Kind::Book => book::book(engine, part, params, sink, limits, started),
        Kind::Dub => dub::dub(engine, part, params, sink, limits, started),
        Kind::Train => train::train(engine, part, sink, limits, started),
    }
}

fn input(part: &Part, name: &str) -> Result<FullPath, Failure> {
    FullPath::given(part.inputs)
        .and_then(|inputs| inputs.child(name))
        .and_then(|file| FullPath::input_file(file.as_path()))
        .map_err(|_| Failure::missing_input())
}

/// The recipe's voice ids and the ids the engine gave them.
fn import_voices(engine: &Engine, part: &Part) -> Result<HashMap<String, Value>, Failure> {
    let mut ids = HashMap::new();
    for voice in &part.recipe.voices {
        ids.insert(voice.id.clone(), import_voice(engine, part, &voice.file)?.0.into());
    }
    Ok(ids)
}

/// The id the engine gave the voice, and all it says about it.
fn import_voice(engine: &Engine, part: &Part, file: &str) -> Result<(String, Value), Failure> {
    let mut answer = engine.call("voices.import", json!({ "bundle": input(part, file)? }))?;
    let voice = answer["voice"].take();
    let id = voice["id"].as_str().ok_or_else(Failure::unreadable)?.to_owned();
    Ok((id, voice))
}

fn name_voices(params: &mut Value, ids: &HashMap<String, Value>) {
    for at in ["/voice_id", "/voices/men", "/voices/women"] {
        if let Some(named) = params.pointer_mut(at)
            && let Some(id) = named.as_str().and_then(|old| ids.get(old))
        {
            *named = id.clone();
        }
    }
}

fn speak(
    engine: &Engine,
    part: &Part,
    params: &Value,
    sink: &mut dyn Sink,
    limits: Limits,
    started: Instant,
) -> Result<Ran, Failure> {
    let texts = &part.recipe.texts;
    let all = part.units.iter().sum::<u64>() as f32;
    let mut before = 0;
    let mut accepted = None;
    let mut audio_s = 0.0;
    let mut last = started;
    for (&at, &units) in part.positions.iter().zip(part.units) {
        let mut params = params.clone();
        params["text"] = texts.get(at as usize).ok_or_else(Failure::mismatch)?.as_str().into();
        if texts.len() > 1 {
            params["output_format"] = "wav".into();
        }
        let (done, at_job) =
            generate(engine, params, limits, &mut |pct| sink.progress((before as f32 + units as f32 * pct) / all))?;
        accepted.get_or_insert(at_job);
        last = Instant::now();
        audio_s += done.duration_s;
        before += units;

        let ext = extension(&done.path)?;
        let name = format!("out-{at:04}");
        let sidecar = done.path.with_extension("result.json");
        let result = MadeFile { name: format!("{name}.{ext}"), index: None, path: done.path.clone() };
        // Last: the position counts as delivered with it.
        let sidecar = MadeFile { name: format!("{name}.result.json"), index: Some(at), path: sidecar };
        hand_over(sink, limits, vec![result, sidecar])?;
    }
    let accepted = accepted.unwrap_or(started);
    Ok(Ran { load_s: (accepted - started).as_secs_f32(), work_s: (last - accepted).as_secs_f32(), audio_s })
}

/// The result, and when the engine took the job.
fn generate(
    engine: &Engine,
    params: Value,
    limits: Limits,
    progress: &mut dyn FnMut(f32),
) -> Result<(TtsDone, Instant), Failure> {
    let (job, _, accepted) = start_job(engine, "tts.generate", &params, limits)?;
    loop {
        let (event, data) = job_event(engine, &job)?;
        match event.as_str() {
            "tts.chunk" => {
                let chunk: TtsChunk = read(data)?;
                progress((chunk.index + 1) as f32 / chunk.segments.max(1) as f32);
            }
            "tts.done" => return Ok((read(data)?, accepted)),
            _ => {}
        }
    }
}

/// All of the files or, when one is too large, none.
fn hand_over(sink: &mut dyn Sink, limits: Limits, files: Vec<MadeFile>) -> Result<(), Failure> {
    if files.iter().any(|file| file.path.metadata().is_ok_and(|about| about.len() > limits.file)) {
        return Err(Failure::new("too_large", "A finished file is too large to be sent."));
    }
    files.into_iter().try_for_each(|file| sink.made(file)).map_err(|e| Failure::new("upload", e.to_string()))
}

fn extension(path: &Path) -> Result<Cow<'_, str>, Failure> {
    path.extension().map(OsStr::to_string_lossy).ok_or_else(Failure::unreadable)
}

/// The name and the data of the job's next event; the event that ends it with an error is the failure.
fn job_event(engine: &Engine, job: &str) -> Result<(String, Value), Failure> {
    loop {
        let Some(event) = engine.next_event(None)? else { continue };
        if event.job.as_deref() != Some(job) {
            continue;
        }
        return match event.event.as_str() {
            "tts.error" | "book.error" | "redub.error" | "train.error" | "job.error" => {
                Err(read::<EngineError>(event.data)?.into())
            }
            _ => Ok((event.event, event.data)),
        };
    }
}

/// The id of the job this request starts, the whole answer and when it came. The engine says `ready` before its models
/// have loaded, so a refusal for that is asked again after each `models` event, until one shows that nothing is loading
/// any more.
fn start_job(
    engine: &Engine,
    method: &str,
    params: &Value,
    limits: Limits,
) -> Result<(String, Value, Instant), Failure> {
    let mut give_up = None;
    let mut settled = false;
    loop {
        let refused = match engine.call(method, params.clone()) {
            Ok(answer) => {
                let job = answer["job"].as_str().ok_or_else(Failure::unreadable)?.to_owned();
                return Ok((job, answer, Instant::now()));
            }
            Err(refused) => refused,
        };
        if settled || refused.code != "not_ready" || !refused.reason_is("loading") {
            return Err(refused.into());
        }
        let until = *give_up.get_or_insert_with(|| Instant::now() + limits.loading);
        loop {
            match engine.next_event(Some(until))? {
                Some(event) if event.event == "models" => {
                    settled = read::<HashMap<String, Value>>(event.data)?.values().all(|state| state != "loading");
                    break;
                }
                Some(_) => {}
                None => return Err(refused.into()),
            }
        }
    }
}

fn read<T: DeserializeOwned>(data: Value) -> Result<T, Failure> {
    serde_json::from_value(data).map_err(|_| Failure::unreadable())
}
