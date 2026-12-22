use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use mimvox_engine_client::Killer;
use mimvox_licence::cloud::Report;

use crate::failure::{failed, failure};
use crate::transport::{Server, Trouble};
use crate::{TOLD, UNCLEAN, UNTOLD, clean_up, log, seconds, set_by_a_test};

const LAST_TRY: Duration = Duration::from_secs(10);
const CLEAR_IN: Duration = Duration::from_millis(900);
/// Seconds the main thread has to notice the deadline by itself.
const NOTICE: u64 = 60;
/// Seconds without a byte or an answer: a stalled upload and a server that is silent for all its tries take 526.
const STILL: u64 = 600;
/// Seconds after the deadline for all that is handed over: two files of 2 GiB at 1 MiB a second take 4,096.
const HAND_OVER: u64 = 4500;

struct Bounds {
    deadline: Instant,
    /// Nothing is handed over any more.
    last: Instant,
    /// When the file that is being handed over moved last.
    moved: Option<Instant>,
}

impl Bounds {
    /// When the main thread is stuck, and the code of the part's failure then.
    fn stuck(&self) -> (Instant, &'static str) {
        match self.moved {
            Some(moved) => ((moved + seconds(STILL)).min(self.last + seconds(NOTICE)), "upload"),
            None => (self.deadline + seconds(NOTICE), "timeout"),
        }
    }
}

#[derive(Clone)]
struct Shared(Arc<(Mutex<Bounds>, Condvar)>);

impl Shared {
    fn bounds(&self) -> MutexGuard<'_, Bounds> {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut Bounds)) {
        change(&mut self.bounds());
        self.0.1.notify_one();
    }

    /// Returns once the main thread is stuck.
    fn wait(&self) -> &'static str {
        let mut bounds = self.bounds();
        loop {
            let (at, code) = bounds.stuck();
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return code;
            }
            bounds = self.0.1.wait_timeout(bounds, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

/// Ends the program when the main thread is stuck, as in a request the engine does not read.
pub struct Watchdog {
    /// Set by the one thread that sends the last report.
    ending: Arc<AtomicBool>,
    engine: Arc<OnceLock<Killer>>,
    shared: Shared,
}

/// While it lives, the bound is on what moves and not on the deadline.
pub struct HandOver<'a>(&'a Shared);

impl HandOver<'_> {
    pub fn moved(&self) {
        self.0.bounds().moved = Some(Instant::now());
    }

    pub fn left(&self) -> Duration {
        self.0.bounds().last.saturating_duration_since(Instant::now())
    }
}

impl Drop for HandOver<'_> {
    fn drop(&mut self) {
        self.0.change(|bounds| {
            bounds.moved = None;
            bounds.deadline = bounds.deadline.max(Instant::now());
        });
    }
}

impl Watchdog {
    pub fn start(server: Arc<Server>, deadline: Instant, adopts: bool) -> Self {
        let last = deadline + seconds(set_by_a_test("MIMVOX_WORKER_HAND_OVER").unwrap_or(HAND_OVER));
        let shared = Shared(Arc::new((Mutex::new(Bounds { deadline, last, moved: None }), Condvar::new())));
        let watchdog = Self { ending: Arc::default(), engine: Arc::default(), shared };
        let (ending, engine, shared) = (watchdog.ending.clone(), watchdog.engine.clone(), watchdog.shared.clone());
        std::thread::spawn(move || {
            let code = shared.wait();
            if ending.swap(true, Ordering::SeqCst) {
                return;
            }
            log(format_args!("failed: {code}, and the worker is stuck"));
            let end = Some(failed(failure(code)));
            let told = server.report(&Report { pct: server.reported(), delivered: vec![], end }, LAST_TRY);
            if let Some(engine) = engine.get() {
                engine.kill();
            }
            let code = match told {
                _ if !(clean_up(CLEAR_IN) && adopts) => UNCLEAN,
                Ok(()) | Err(Trouble::Gone) => TOLD,
                Err(_) => UNTOLD,
            };
            std::process::exit(code.into());
        });
        watchdog
    }

    pub fn ends_with(&self, engine: Killer) {
        let _ = self.engine.set(engine);
    }

    pub fn hand_over(&self) -> HandOver<'_> {
        self.shared.change(|bounds| bounds.moved = Some(Instant::now()));
        HandOver(&self.shared)
    }

    /// Returns only to a thread that may send the last report.
    pub fn stand_down(&self) {
        while self.ending.swap(true, Ordering::SeqCst) {
            std::thread::park();
        }
    }
}
