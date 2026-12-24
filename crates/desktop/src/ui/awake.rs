//! Rune's keep_awake also keeps the display on. Only inhibit system sleep.
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::engine::EngineMsg;

// A draft can close while the engine is still finding speakers or starting a book.
#[derive(Default)]
pub(super) struct Work {
    pending: HashSet<u64>,
    jobs: HashSet<String>,
    // A job's final event can precede the answer naming it.
    ended: HashSet<String>,
    inhibitor: Option<Sender<()>>,
    /// Speech for another computer.
    pub lending: bool,
}

impl Work {
    pub fn requested(&mut self, method: &str, id: u64) {
        if matches!(
            method,
            "book.start"
                | "book.resume"
                | "book.cast"
                | "train.start"
                | "train.resume"
                | "tts.generate"
                | "voices.design"
                | "redub.dub"
                | "redub.render"
                | "redub.transcribe"
                | "redub.tracks"
                | "redub.tracks_export"
        ) {
            self.pending.insert(id);
        }
    }

    pub fn on_engine(&mut self, msg: &EngineMsg) {
        match msg {
            EngineMsg::Response { id, result } if self.pending.remove(id) => {
                if let Ok(value) = result
                    && let Some(job) = value["job"].as_str()
                    && !self.ended.remove(job)
                {
                    self.jobs.insert(job.to_owned());
                }
                if self.pending.is_empty() {
                    self.ended.clear();
                }
            }
            EngineMsg::Event(ev) => {
                if let Some(job) = &ev.job
                    && matches!(
                        ev.event.as_str(),
                        "book.done"
                            | "book.paused"
                            | "book.error"
                            | "book.cast_done"
                            | "book.cast_error"
                            | "train.done"
                            | "train.paused"
                            | "train.error"
                            | "tts.done"
                            | "tts.error"
                            | "redub.done"
                            | "redub.transcript"
                            | "redub.review"
                            | "redub.error"
                            | "job.error"
                    )
                    && !self.jobs.remove(job)
                    && !self.pending.is_empty()
                {
                    self.ended.insert(job.clone());
                }
            }
            EngineMsg::Exited { .. } => *self = Self::default(),
            _ => {}
        }
    }

    pub fn update(&mut self, enabled: bool, acquire: impl FnOnce() -> Sender<()>) {
        if enabled && (self.lending || !(self.pending.is_empty() && self.jobs.is_empty())) {
            self.inhibitor.get_or_insert_with(acquire);
        } else {
            self.inhibitor = None;
        }
    }
}

/// One sender for all concurrent work. Dropping it (including on app shutdown)
/// releases the worker even if the system was still processing the request.
pub(super) fn acquire() -> Sender<()> {
    // Keep blocking calls off the UI thread and Windows' request on one thread.
    let (release, done) = mpsc::channel();
    if let Err(e) = std::thread::Builder::new().name("keep-awake".into()).spawn(move || {
        if let Err(e) = inhibit(done) {
            eprintln!("Could not prevent sleep: {e}");
        }
    }) {
        eprintln!("Could not start sleep inhibitor: {e}");
    }
    release
}

#[cfg(target_os = "linux")]
fn inhibit(done: Receiver<()>) -> anyhow::Result<()> {
    use zbus::blocking::Connection;
    let bus = Connection::system()?;
    let reply = bus.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        Some("org.freedesktop.login1.Manager"),
        "Inhibit",
        &("sleep", "Mimvox", "Making speech, reading a book, editing or training a voice", "block"),
    )?;
    let _lock: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
    let _ = done.recv();
    Ok(())
}

#[cfg(windows)]
fn inhibit(done: Receiver<()>) -> anyhow::Result<()> {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    // SAFETY: valid flags, no pointers. The request ends when this dedicated thread exits.
    if unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } == 0 {
        anyhow::bail!("SetThreadExecutionState failed");
    }
    let _ = done.recv();
    Ok(())
}

#[cfg(target_os = "macos")]
fn inhibit(done: Receiver<()>) -> anyhow::Result<()> {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    let process = NSProcessInfo::processInfo();
    let activity = process.beginActivityWithOptions_reason(
        NSActivityOptions::IdleSystemSleepDisabled,
        &NSString::from_str("Making speech, reading a book, editing or training a voice"),
    );
    let _ = done.recv();
    // SAFETY: this is the token returned by the matching begin call above.
    unsafe { process.endActivity(&activity) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::protocol::Event;
    use serde_json::json;
    use std::sync::mpsc::TryRecvError::{Disconnected, Empty};

    fn event(name: &str, job: &str) -> EngineMsg {
        EngineMsg::Event(Event { event: name.into(), job: Some(job.into()), data: json!({}) })
    }

    fn answer(id: u64, job: &str) -> EngineMsg {
        EngineMsg::Response { id, result: Ok(json!({"job":job})) }
    }

    #[test]
    fn one_request_until_the_last_job_stops() {
        let mut work = Work::default();
        let (first, released) = mpsc::channel();
        work.requested("book.list", 1);
        work.update(true, || panic!("idle"));
        work.requested("train.start", 2);
        work.update(true, || first);
        work.on_engine(&answer(2, "training"));
        work.requested("book.resume", 3);
        work.on_engine(&answer(3, "book"));
        work.update(true, || panic!("already held"));
        work.on_engine(&event("book.error", "book"));
        work.update(true, || panic!("training continues"));
        assert_eq!(released.try_recv(), Err(Empty));
        work.on_engine(&event("train.done", "training"));
        work.update(true, || panic!("finished"));
        assert_eq!(released.try_recv(), Err(Disconnected));
    }

    #[test]
    fn change_preference_during_work_and_release_on_exit() {
        let mut work = Work::default();
        work.requested("train.resume", 1);
        let (first, released) = mpsc::channel();
        work.update(true, || first);
        work.update(false, || panic!("disabled"));
        assert_eq!(released.try_recv(), Err(Disconnected));
        work.on_engine(&answer(1, "training"));
        let (second, released) = mpsc::channel();
        work.update(true, || second);
        assert_eq!(released.try_recv(), Err(Empty));
        work.on_engine(&EngineMsg::Exited { code: Some(1), stderr_tail: String::new() });
        assert_eq!(released.try_recv(), Err(Disconnected));
    }

    #[test]
    fn a_failed_start_or_cached_result_needs_no_terminal_event() {
        let mut work = Work::default();
        work.requested("book.start", 1);
        work.on_engine(&EngineMsg::Response {
            id: 1,
            result: Err(crate::engine::protocol::EngineError::new("busy", "busy")),
        });
        work.requested("book.cast", 2);
        work.on_engine(&EngineMsg::Response { id: 2, result: Ok(json!({"job": null})) });
        work.update(true, || panic!("no job"));
    }

    #[test]
    fn speech_counts_until_it_is_done_or_stopped() {
        for end in ["tts.done", "tts.error", "job.error"] {
            let mut work = Work::default();
            work.requested("tts.generate", 1);
            let (held, released) = mpsc::channel();
            work.update(true, || held);
            work.on_engine(&answer(1, "speech"));
            work.on_engine(&event("tts.chunk", "speech"));
            work.update(true, || panic!("already held"));
            assert_eq!(released.try_recv(), Err(Empty));
            work.on_engine(&event(end, "speech"));
            work.update(true, || panic!("{end}"));
            assert_eq!(released.try_recv(), Err(Disconnected));
        }
    }

    #[test]
    fn a_take_counts_until_its_answer() {
        let mut work = Work::default();
        work.requested("voices.design", 1);
        let (held, released) = mpsc::channel();
        work.update(true, || held);
        assert_eq!(released.try_recv(), Err(Empty));
        work.on_engine(&EngineMsg::Response { id: 1, result: Ok(json!({ "id": "take" })) });
        work.update(true, || panic!("made"));
        assert_eq!(released.try_recv(), Err(Disconnected));
    }

    #[test]
    fn speech_for_another_computer_keeps_this_one_awake() {
        let mut work = Work { lending: true, ..Work::default() };
        let (first, released) = mpsc::channel();
        work.update(true, || first);
        assert_eq!(released.try_recv(), Err(Empty));
        work.lending = false;
        work.update(true, || panic!("nothing to do"));
        assert_eq!(released.try_recv(), Err(Disconnected));
    }

    #[test]
    fn a_late_answer_does_not_restart_a_finished_job() {
        let mut work = Work::default();
        work.requested("book.cast", 1);
        work.on_engine(&event("book.cast_done", "cast"));
        work.on_engine(&answer(1, "cast"));
        work.update(true, || panic!("already done"));
    }
}
