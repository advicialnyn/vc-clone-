//! The cloud's transport around the worker library: fetches one part of a job, makes it on this computer's engine,
//! uploads each result and reports.

mod delivery;
mod failure;
mod folders;
mod leftovers;
mod transport;
mod watchdog;

use std::fmt;
use std::io::ErrorKind;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_licence::cloud::{End, Link, Recipe, Report, Work};
use mimvox_worker::engine::{EndedEarly, Engine};
use mimvox_worker::recipe::{self, Failure, Limits, Part};
use reqwest::StatusCode;

use delivery::Delivery;
use failure::{SPLIT_CHARACTER_VOICES, failed, failure};
use transport::{LONG, SHORT, Server, TIMEOUT, Trouble, again};
use watchdog::Watchdog;

const READY_IN: Duration = Duration::from_secs(600);
const RECIPE: &str = "recipe.json";
const DOWNLOADS: usize = 4;
const CLEAR_IN: u64 = 10;
/// A busy disk needs this also where a test shortens the waits.
const CLEAR_IN_AT_LEAST: Duration = Duration::from_secs(2);

/// The server knows how the part ended, or does not want it any more.
const TOLD: u8 = 0;
/// The last report was not sent.
const UNTOLD: u8 = 1;
/// The command line is wrong.
const USAGE: u8 = 2;
/// The worker panicked, or something of the job may be left: the container must not take another one.
const UNCLEAN: u8 = 3;
/// The graphics card cannot be used: the next part would fail here too.
const NO_CARD: u8 = 4;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(|arg| arg.into_string().unwrap_or_default());
    match (args.next().as_deref(), args.next()) {
        (Some("--version"), None) => {
            println!("mimvox-worker {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        (Some(link), None) => {
            // SAFETY: the program has no other thread yet.
            unsafe {
                std::env::set_var("MIMVOX_NO_DOWNLOADS", "1");
                std::env::set_var("MIMVOX_GPU_ONLY", "1");
                for (name, dir) in
                    [("MIMVOX_INDEX_DIR", folders::index_dir()), ("MIMVOX_TRAIN_DIR", folders::train_dir())]
                {
                    if let Ok(dir) = dir {
                        std::env::set_var(name, dir.as_path());
                    }
                }
            }
            let adopts = leftovers::adopt()
                .inspect_err(|e| log(format_args!("the processes of an ended engine cannot be found: {e}")))
                .is_ok();
            let server = match Server::new(link) {
                Ok(server) => Arc::new(server),
                Err(trouble) => {
                    log(format_args!("{trouble}"));
                    return UNTOLD.into();
                }
            };
            let code = catch_unwind(AssertUnwindSafe(|| work(&server, adopts)));
            let clean = clean_up(seconds(CLEAR_IN).max(CLEAR_IN_AT_LEAST)) && adopts;
            code.ok().filter(|_| clean).unwrap_or(UNCLEAN).into()
        }
        _ => {
            eprintln!("usage: mimvox-worker WORK_LINK");
            USAGE.into()
        }
    }
}

/// A line may hold a stage, a size, a time or a failure's code: never a link, a job's text or a name from a recipe, and no
/// words of the engine.
fn log(line: fmt::Arguments) {
    eprintln!("mimvox-worker: {line}");
}

/// False when a process or a file of the job may be left.
fn clean_up(within: Duration) -> bool {
    let ended = leftovers::end_all(leftovers::END_IN);
    if !ended {
        log(format_args!("a process of the job could not be ended"));
    }
    folders::clear(within) && ended
}

/// The length of a wait; a debug build's tests shorten it.
fn seconds(count: u64) -> Duration {
    Duration::from_millis(count * set_by_a_test("MIMVOX_WORKER_SECOND_MS").unwrap_or(1000))
}

/// Only a debug build reads these.
fn set_by_a_test(name: &str) -> Option<u64> {
    std::env::var(name).ok().filter(|_| cfg!(debug_assertions))?.parse().ok()
}

fn limits() -> Limits {
    let limits = Limits::default();
    Limits { file: set_by_a_test("MIMVOX_WORKER_MAX_FILE").unwrap_or(limits.file), ..limits }
}

fn work(server: &Arc<Server>, adopts: bool) -> u8 {
    let work = match again(SHORT, || server.work()) {
        Ok(work) => work,
        Err(Trouble::Gone) => return TOLD,
        Err(trouble) => {
            log(format_args!("the work could not be fetched: {trouble}"));
            return finish(server, 0.0, failed(failure("internal")));
        }
    };
    let fetched = Instant::now();
    let deadline = fetched + Duration::from_secs(work.deadline_s.into());
    let watchdog = Watchdog::start(server.clone(), deadline, adopts);
    let (positions, inputs) = (work.indexes.len(), work.inputs.len());
    log(format_args!("fetched the work: {positions} positions, {inputs} inputs, {} s", work.deadline_s));

    let (mut engine, recipe, inputs) = match prepare(server, &work, &watchdog) {
        Ok(ready) => ready,
        Err(failure) => {
            watchdog.stand_down();
            return finish(server, 0.0, failed(failure));
        }
    };
    log(format_args!("the engine is ready after {:.1} s", fetched.elapsed().as_secs_f32()));
    engine.set_deadline(deadline);

    let mut delivery = Delivery::new(server, engine.killer(), &watchdog);
    let ran = recipe::run(&engine, &part(&work, &recipe, &inputs), &mut delivery, limits());
    watchdog.stand_down();
    let no_card = ran.as_ref().is_err_and(|failure| failure.reason.as_deref() == Some("gpu_unavailable"));
    let code = if delivery.gone {
        log(format_args!("the part is no longer wanted"));
        TOLD
    } else {
        let (pct, end) = match ran {
            Ok(ran) => {
                log(format_args!("the voices and models were loaded in {:.1} s", ran.load_s));
                (1.0, End::Done { work_s: ran.work_s, audio_s: ran.audio_s })
            }
            Err(_) if delivery.unreported => (delivery.pct, failed(failure("report"))),
            Err(_) if delivery.too_large => (delivery.pct, failed(failure("too_large"))),
            Err(failure) => (delivery.pct, failed(failure)),
        };
        finish(server, pct, end)
    };
    if engine.timed_out() {
        engine.killer().kill();
    }
    engine.stop();
    if no_card { NO_CARD } else { code }
}

/// Everything up to an engine that said hello; the folder holds the inputs.
fn prepare(server: &Server, work: &Work, watchdog: &Watchdog) -> Result<(Engine, Recipe, FullPath), Failure> {
    let (data, inputs) = folders::empty().map_err(|e| {
        log(format_args!("{e:#}"));
        failure("internal")
    })?;
    let (first, others): (Vec<_>, Vec<_>) = work.inputs.iter().partition(|link| link.name == RECIPE);
    download(server, &first, &inputs)?;
    let recipe = match inputs.join(RECIPE).read() {
        Ok(recipe) => recipe,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(failure("missing_input")),
        Err(_) => return Err(failure("internal")),
    };
    let recipe: Recipe = serde_json::from_slice(&recipe).map_err(|_| failure("bad_request"))?;
    recipe::check_paid(&recipe, work.kind, &work.model)?;
    if part(work, &recipe, &inputs).splits_character_voices() {
        return Err(Failure { message: SPLIT_CHARACTER_VOICES.into(), ..failure("bad_request") });
    }
    download(server, &others, &inputs)?;
    recipe::check(&part(work, &recipe, &inputs))?;
    let started = Instant::now();
    let engine = start(data, work.number, watchdog).map_err(|e| {
        let after = started.elapsed().as_secs_f32();
        match e.downcast_ref::<EndedEarly>() {
            Some(EndedEarly { code: Some(code), .. }) => {
                log(format_args!("the engine ended at its start with exit code {code} after {after:.1} s"));
            }
            Some(_) => log(format_args!("the engine was ended at its start after {after:.1} s")),
            None => log(format_args!("the engine did not start in {after:.1} s")),
        }
        failure("internal")
    })?;
    Ok((engine, recipe, inputs))
}

fn part<'a>(work: &'a Work, recipe: &'a Recipe, inputs: &'a FullPath) -> Part<'a> {
    Part { recipe, positions: &work.indexes, units: &work.units, language: &work.language, inputs: inputs.as_path() }
}

fn start(data: FullPath, number: u32, watchdog: &Watchdog) -> anyhow::Result<Engine> {
    mimvox_engine_client::check_env()?;
    Engine::start(&EngineConfig::discover_in(Some(data))?, number, READY_IN, |killer| watchdog.ends_with(killer))
}

fn download(server: &Server, links: &[&Link], to: &FullPath) -> Result<(), Failure> {
    let started = Instant::now();
    let left = Mutex::new(links.iter());
    let next = || left.lock().unwrap_or_else(|e| e.into_inner()).next();
    let fetch = || -> Result<u64, Failure> {
        let mut bytes = 0;
        while let Some(link) = next() {
            let file = to.child(&link.name).map_err(|_| failure("internal"))?;
            bytes += again(SHORT, || server.download(link, &file)).map_err(|trouble| match trouble {
                Trouble::Answered(StatusCode::NOT_FOUND) => failure("missing_input"),
                trouble => {
                    log(format_args!("an input could not be fetched: {trouble}"));
                    failure("internal")
                }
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
fn finish(server: &Server, pct: f32, end: End) -> u8 {
    match &end {
        End::Done { work_s, audio_s } => log(format_args!("done: {audio_s:.1} s of speech in {work_s:.1} s")),
        End::Failed { code, message } => log(format_args!("failed: {code}: {message}")),
    }
    let report = Report { pct, delivered: vec![], end: Some(end) };
    match again(LONG, || server.report(&report, TIMEOUT)) {
        Ok(()) | Err(Trouble::Gone) => TOLD,
        Err(trouble) => {
            log(format_args!("the last report was not sent: {trouble}"));
            UNTOLD
        }
    }
}
