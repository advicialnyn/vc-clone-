//! The cloud's transport around the worker library: fetches one part of a job, makes it on this computer's engine,
//! uploads each result and reports.

mod delivery;
mod transport;
mod watchdog;

use std::fmt;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_licence::cloud::{End, Link, Recipe, Report, Work};
use mimvox_worker::engine::Engine;
use mimvox_worker::recipe::{self, Failure, Part};
use reqwest::StatusCode;

use delivery::Delivery;
use transport::{Server, TIMEOUT, Trouble, again};
use watchdog::Watchdog;

const READY_IN: Duration = Duration::from_secs(600);
const RECIPE: &str = "recipe.json";
const DOWNLOADS: usize = 4;
const LAST_REPORTS: u32 = 5;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(|arg| arg.into_string().unwrap_or_default());
    match (args.next().as_deref(), args.next()) {
        (Some("--version"), None) => {
            println!("mimvox-worker {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        (Some(link), None) => match Server::new(link) {
            Ok(server) => work(&Arc::new(server)),
            Err(trouble) => {
                log(format_args!("{trouble}"));
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: mimvox-worker WORK_LINK");
            ExitCode::from(2)
        }
    }
}

/// A line may hold a stage, a size, a time or a failure's code: never a link, a job's text or a name from a recipe.
fn log(line: fmt::Arguments) {
    eprintln!("mimvox-worker: {line}");
}

/// The length of a wait; a debug build's tests shorten it.
fn seconds(count: u64) -> Duration {
    let second = std::env::var("MIMVOX_WORKER_SECOND_MS").ok().filter(|_| cfg!(debug_assertions));
    Duration::from_millis(count * second.and_then(|ms| ms.parse().ok()).unwrap_or(1000))
}

fn work(server: &Arc<Server>) -> ExitCode {
    let work = match again(|| server.work()) {
        Ok(work) => work,
        Err(Trouble::Gone) => return ExitCode::SUCCESS,
        Err(trouble) => {
            return finish(server, 0.0, failed(internal(format!("The work could not be fetched: {trouble}."))));
        }
    };
    let fetched = Instant::now();
    let deadline = fetched + Duration::from_secs(work.deadline_s.into());
    let watchdog = Watchdog::start(server.clone(), deadline + seconds(60));
    let (positions, inputs) = (work.indexes.len(), work.inputs.len());
    log(format_args!("fetched the work: {positions} positions, {inputs} inputs, {} s", work.deadline_s));

    let (mut engine, recipe, inputs) = match prepare(server, &work) {
        Ok(ready) => ready,
        Err(failure) => {
            watchdog.stand_down();
            return finish(server, 0.0, failed(failure));
        }
    };
    log(format_args!("the engine is ready after {:.1} s", fetched.elapsed().as_secs_f32()));
    watchdog.ends_with(engine.killer());
    engine.set_deadline(deadline);

    let mut delivery = Delivery::new(server, engine.killer());
    let ran = recipe::run(&engine, &part(&work, &recipe, &inputs), &mut delivery);
    watchdog.stand_down();
    let code = if delivery.gone {
        log(format_args!("the part is no longer wanted"));
        ExitCode::SUCCESS
    } else {
        let (pct, end) = match ran {
            Ok(ran) => (1.0, End::Done { work_s: ran.work_s, audio_s: ran.audio_s }),
            Err(failure) => (delivery.pct, failed(failure)),
        };
        finish(server, pct, end)
    };
    if engine.timed_out() {
        engine.killer().kill();
    }
    engine.stop();
    code
}

/// Everything up to an engine that said hello; the folder holds the inputs.
fn prepare(server: &Server, work: &Work) -> Result<(Engine, Recipe, FullPath), Failure> {
    let (data, inputs) = folders().map_err(|e| {
        log(format_args!("{e:#}"));
        internal("The worker's folder cannot be used.")
    })?;
    let (first, others): (Vec<_>, Vec<_>) = work.inputs.iter().partition(|link| link.name == RECIPE);
    download(server, &first, &inputs)?;
    let recipe = match inputs.join(RECIPE).read() {
        Ok(recipe) => recipe,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(missing_input()),
        Err(_) => return Err(internal("The job's recipe cannot be opened.")),
    };
    let recipe: Recipe = serde_json::from_slice(&recipe)
        .map_err(|_| Failure { code: "bad_request".into(), message: "The job's recipe cannot be read.".into() })?;
    recipe::check_paid(&recipe, work.kind, &work.model)?;
    download(server, &others, &inputs)?;
    recipe::check(&part(work, &recipe, &inputs))?;
    let engine = start(data, work.number).map_err(|e| {
        log(format_args!("{e:#}"));
        internal("The voice engine did not start.")
    })?;
    Ok((engine, recipe, inputs))
}

fn part<'a>(work: &'a Work, recipe: &'a Recipe, inputs: &'a FullPath) -> Part<'a> {
    Part { recipe, positions: &work.indexes, units: &work.units, language: &work.language, inputs: inputs.as_path() }
}

/// The engine's data folder and the inputs' folder, both empty.
fn folders() -> anyhow::Result<(FullPath, FullPath)> {
    let dir = std::env::var_os("MIMVOX_WORK_DIR").filter(|dir| !dir.is_empty()).unwrap_or("/work".into());
    let dir = FullPath::full(PathBuf::from(dir)).context("MIMVOX_WORK_DIR")?;
    let empty = |folder: FullPath| {
        match folder.remove_dir_all() {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => folder.create_dir_all(),
        }
        .context("cannot empty a work folder")?;
        anyhow::Ok(folder)
    };
    Ok((empty(dir.join("data"))?, empty(dir.join("in"))?))
}

fn start(data: FullPath, number: u32) -> anyhow::Result<Engine> {
    mimvox_engine_client::check_env()?;
    Engine::start(&EngineConfig::discover_in(Some(data))?, number, READY_IN)
}

fn download(server: &Server, links: &[&Link], to: &FullPath) -> Result<(), Failure> {
    let started = Instant::now();
    let left = Mutex::new(links.iter());
    let next = || left.lock().unwrap_or_else(|e| e.into_inner()).next();
    let fetch = || -> Result<u64, Failure> {
        let mut bytes = 0;
        while let Some(link) = next() {
            let file = to.child(&link.name).map_err(|_| internal("An input's name cannot be used."))?;
            bytes += again(|| server.download(link, &file)).map_err(|trouble| match trouble {
                Trouble::Answered(StatusCode::NOT_FOUND) => missing_input(),
                trouble => internal(format!("An input could not be fetched: {trouble}.")),
            })?;
        }
        Ok(bytes)
    };
    let bytes = std::thread::scope(|scope| {
        let fetchers: Vec<_> = (0..DOWNLOADS.min(links.len())).map(|_| scope.spawn(fetch)).collect();
        fetchers
            .into_iter()
            .map(|f| f.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .sum::<Result<u64, _>>()
    })?;
    log(format_args!("fetched {bytes} bytes in {:.1} s", started.elapsed().as_secs_f32()));
    Ok(())
}

/// Sends the last report; the program's exit code.
fn finish(server: &Server, pct: f32, end: End) -> ExitCode {
    match &end {
        End::Done { work_s, audio_s } => log(format_args!("done: {audio_s:.1} s of speech in {work_s:.1} s")),
        End::Failed { code, .. } => log(format_args!("failed: {code}")),
    }
    let report = Report { pct, delivered: vec![], end: Some(end) };
    for tried in 1..=LAST_REPORTS {
        match server.report(&report, TIMEOUT) {
            Ok(()) | Err(Trouble::Gone) => return ExitCode::SUCCESS,
            Err(trouble) => log(format_args!("the last report was not sent: {trouble}")),
        }
        if tried < LAST_REPORTS {
            std::thread::sleep(seconds(60));
        }
    }
    ExitCode::FAILURE
}

fn failed(failure: Failure) -> End {
    End::Failed { code: failure.code, message: failure.message }
}

fn internal(message: impl Into<String>) -> Failure {
    Failure { code: "internal".into(), message: message.into() }
}

fn missing_input() -> Failure {
    Failure { code: "missing_input".into(), message: "A file of the job is missing.".into() }
}
