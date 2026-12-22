use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::protocol::{EngineError, Event};
use mimvox_engine_client::{EngineClient, EngineConfig, EngineMsg, Killer, SpawnOptions};
use serde_json::Value;

/// The engine ended before its hello.
#[derive(Debug)]
pub struct EndedEarly {
    pub code: Option<i32>,
    stderr_tail: String,
}

impl fmt::Display for EndedEarly {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the engine ended before its hello (exit code {:?}): {}", self.code, self.stderr_tail)
    }
}

impl std::error::Error for EndedEarly {}

pub struct Engine {
    client: EngineClient,
    /// Each with the moment it came.
    messages: Receiver<(Instant, EngineMsg)>,
    /// Events that came while [`Engine::call`] waited for its answer.
    passed: RefCell<VecDeque<Event>>,
    /// The client keeps a sender, so the channel does not close when the engine exits.
    exited: Cell<bool>,
    deadline: Cell<Option<Instant>>,
    parts: Vec<String>,
    data: FullPath,
}

impl Engine {
    /// Starts the engine in Commercial mode with this number and waits for its hello, which must name that licence.
    /// `spawned` is given the means to end the engine as soon as its process exists.
    pub fn start(
        cfg: &EngineConfig,
        number: u32,
        ready_in: Duration,
        spawned: impl FnOnce(Killer),
    ) -> anyhow::Result<Self> {
        let (tell, messages) = mpsc::channel();
        let sink = Arc::new(move |_, msg| {
            let _ = tell.send((Instant::now(), msg));
        });
        let opts = SpawnOptions { own_process_group: true, commercial: Some(number) };
        let client = EngineClient::spawn_with(cfg, sink, opts)?;
        spawned(client.killer());
        let mut engine = Self {
            client,
            messages,
            passed: RefCell::default(),
            exited: Cell::new(false),
            deadline: Cell::new(None),
            parts: Vec::new(),
            data: cfg.data_dir.clone(),
        };
        let deadline = Instant::now() + ready_in;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match engine.messages.recv_timeout(left).context("the engine did not say hello in time")?.1 {
                EngineMsg::Ready(hello) => {
                    let wanted = mimvox_licence::label(number);
                    let runs_as = hello.licence.filter(|_| hello.commercial);
                    if runs_as.as_ref() != Some(&wanted) {
                        bail!("the engine runs under {}, not {wanted}", runs_as.as_deref().unwrap_or("no licence"));
                    }
                    engine.parts = hello.components;
                    return Ok(engine);
                }
                EngineMsg::Event(event) => engine.passed.borrow_mut().push_back(event),
                EngineMsg::Response { .. } => {}
                EngineMsg::Exited { code, stderr_tail } => {
                    return Err(EndedEarly { code, stderr_tail }.into());
                }
            }
        }
    }

    /// The engine's hello lists this part: it is installed and may be used.
    pub(crate) fn has(&self, part: &str) -> bool {
        self.parts.iter().any(|p| p == part)
    }

    /// The engine's data folder.
    pub fn data(&self) -> &FullPath {
        &self.data
    }

    /// From this moment on nothing waits for the engine any more. What it said before is still given.
    pub fn set_deadline(&mut self, at: Instant) {
        self.deadline.set(Some(at));
    }

    /// The deadline passed while the engine still ran.
    pub fn timed_out(&self) -> bool {
        if !self.late() {
            return false;
        }
        if self.messages.try_iter().any(|(_, msg)| matches!(msg, EngineMsg::Exited { .. })) {
            self.exited.set(true);
        }
        !self.exited.get()
    }

    fn late(&self) -> bool {
        self.deadline.get().is_some_and(|at| at <= Instant::now())
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        self.check_running()?;
        let asked = self.client.request(method, params);
        loop {
            match self.next(None)? {
                Some(EngineMsg::Response { id, result }) if id == asked => return result,
                Some(EngineMsg::Event(event)) => self.passed.borrow_mut().push_back(event),
                _ => {}
            }
        }
    }

    /// As [`Engine::call`], but the engine has at least `within` for it, also after the deadline.
    pub fn call_within(&self, method: &str, params: Value, within: Duration) -> Result<Value, EngineError> {
        let deadline = self.deadline.get();
        self.deadline.set(deadline.map(|at| at.max(Instant::now() + within)));
        let answer = self.call(method, params);
        self.deadline.set(deadline);
        answer
    }

    /// The next event; `None` once the engine has exited or the deadline has passed.
    pub fn event(&self) -> Option<Event> {
        self.next_event(None).ok().flatten()
    }

    pub fn killer(&self) -> Killer {
        self.client.killer()
    }

    pub fn stop(self) {
        self.client.shutdown();
    }

    /// The next event, or `None` when there is none before `until`. An error once no event can come.
    pub(crate) fn next_event(&self, until: Option<Instant>) -> Result<Option<Event>, EngineError> {
        if !self.late()
            && let Some(event) = self.passed.borrow_mut().pop_front()
        {
            return Ok(Some(event));
        }
        loop {
            match self.next(until)? {
                Some(EngineMsg::Event(event)) => return Ok(Some(event)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    fn next(&self, until: Option<Instant>) -> Result<Option<EngineMsg>, EngineError> {
        if !self.exited.get() {
            let received = match self.deadline.get().into_iter().chain(until).min() {
                Some(at) => self.messages.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => self.messages.recv().map_err(RecvTimeoutError::from),
            };
            match received {
                Ok((_, EngineMsg::Exited { .. })) | Err(RecvTimeoutError::Disconnected) => self.exited.set(true),
                Ok((came, msg)) if self.deadline.get().is_none_or(|at| came <= at) => return Ok(Some(msg)),
                _ => {}
            }
        }
        self.check_running()?;
        Ok(None)
    }

    fn check_running(&self) -> Result<(), EngineError> {
        if self.timed_out() {
            return Err(EngineError::new("timeout", "The voice engine did not finish in time."));
        }
        if self.exited.get() {
            return Err(EngineError::new("internal", "The voice engine stopped."));
        }
        Ok(())
    }
}
