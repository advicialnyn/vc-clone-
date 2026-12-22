use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use mimvox_engine_client::protocol::{EngineError, Event};
use mimvox_engine_client::{EngineClient, EngineConfig, EngineMsg, SpawnOptions};
use serde_json::Value;

pub struct Engine {
    client: EngineClient,
    messages: Receiver<EngineMsg>,
    /// Events that came while [`Engine::call`] waited for its answer.
    passed: RefCell<VecDeque<Event>>,
    /// The client keeps a sender, so the channel does not close when the engine exits.
    exited: Cell<bool>,
}

impl Engine {
    /// Starts the engine in Commercial mode with this number and waits for its hello.
    pub fn start(cfg: &EngineConfig, number: u32, ready_in: Duration) -> anyhow::Result<Self> {
        let (tell, messages) = mpsc::channel();
        let sink = Arc::new(move |_, msg| {
            let _ = tell.send(msg);
        });
        let opts = SpawnOptions { own_process_group: true, commercial: Some(number) };
        let client = EngineClient::spawn_with(cfg, sink, opts)?;
        let engine = Self { client, messages, passed: RefCell::default(), exited: Cell::new(false) };
        let deadline = Instant::now() + ready_in;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match engine.messages.recv_timeout(left).context("the engine did not say hello in time")? {
                EngineMsg::Ready(_) => return Ok(engine),
                EngineMsg::Event(event) => engine.passed.borrow_mut().push_back(event),
                EngineMsg::Response { .. } => {}
                EngineMsg::Exited { code, stderr_tail } => {
                    bail!("the engine ended before its hello (exit code {code:?}): {stderr_tail}")
                }
            }
        }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let asked = self.client.request(method, params);
        while let Some(msg) = self.next() {
            match msg {
                EngineMsg::Response { id, result } if id == asked => return result,
                EngineMsg::Event(event) => self.passed.borrow_mut().push_back(event),
                _ => {}
            }
        }
        Err(EngineError::new("internal", "The voice engine stopped."))
    }

    /// The next event; `None` once the engine has exited.
    pub fn event(&self) -> Option<Event> {
        if let Some(event) = self.passed.borrow_mut().pop_front() {
            return Some(event);
        }
        while let Some(msg) = self.next() {
            if let EngineMsg::Event(event) = msg {
                return Some(event);
            }
        }
        None
    }

    pub fn stop(self) {
        self.client.shutdown();
    }

    fn next(&self) -> Option<EngineMsg> {
        if self.exited.get() {
            return None;
        }
        let msg = self.messages.recv().ok().filter(|msg| !matches!(msg, EngineMsg::Exited { .. }));
        self.exited.set(msg.is_none());
        msg
    }
}
