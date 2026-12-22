use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use mimvox_engine_client::Killer;
use mimvox_licence::cloud::Report;

use crate::failure::{failed, failure};
use crate::transport::{Server, Trouble};
use crate::{folders, log};

const LAST_TRY: Duration = Duration::from_secs(10);
const CLEAR_IN: Duration = Duration::from_millis(900);

/// Ends the program when the main thread is stuck, as in a request the engine does not read.
pub struct Watchdog {
    /// Set by the one thread that sends the last report.
    ending: Arc<AtomicBool>,
    engine: Arc<OnceLock<Killer>>,
}

impl Watchdog {
    pub fn start(server: Arc<Server>, at: Instant) -> Self {
        let watchdog = Self { ending: Arc::default(), engine: Arc::default() };
        let (ending, engine) = (watchdog.ending.clone(), watchdog.engine.clone());
        std::thread::spawn(move || {
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            if ending.swap(true, Ordering::SeqCst) {
                return;
            }
            log(format_args!("failed: timeout, and the worker is stuck"));
            let end = Some(failed(failure("timeout")));
            let told = server.report(&Report { pct: server.reported(), delivered: vec![], end }, LAST_TRY);
            if let Some(engine) = engine.get() {
                engine.kill();
            }
            clear();
            std::process::exit(if matches!(told, Ok(()) | Err(Trouble::Gone)) { 0 } else { 1 });
        });
        watchdog
    }

    pub fn ends_with(&self, engine: Killer) {
        let _ = self.engine.set(engine);
    }

    /// Returns only to a thread that may send the last report.
    pub fn stand_down(&self) {
        while self.ending.swap(true, Ordering::SeqCst) {
            std::thread::park();
        }
    }
}

/// Tries until the killed engine has let go of its files, for as long as the end may wait.
fn clear() {
    let (tell, cleared) = mpsc::channel();
    std::thread::spawn(move || {
        while folders().is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = tell.send(());
    });
    if cleared.recv_timeout(CLEAR_IN).is_err() {
        log(format_args!("the work folders were not emptied"));
    }
}
