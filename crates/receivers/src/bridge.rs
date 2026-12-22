//! The engine as a maker of blocks: `block.synth` and the state a host is shown.

use std::sync::Arc;

use mimvox_api::Hub;
use mimvox_engine_client::protocol::EngineError;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Mutex, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::wire::State;

#[derive(Clone)]
pub struct Bridge {
    hub: Hub,
    state: watch::Receiver<State>,
    commercial: watch::Receiver<bool>,
    /// One block at a time: a cancelled one keeps the engine's slot until the engine has answered.
    slot: Arc<Mutex<()>>,
}

impl Bridge {
    /// Inside a tokio runtime. Follows the engine through its restarts, until every copy of the bridge is dropped.
    pub fn start(hub: Hub) -> Self {
        let (states, state) = watch::channel(State::default());
        let (modes, commercial) = watch::channel(false);
        tokio::spawn(follow(hub.clone(), states, modes));
        Self { hub, state, commercial, slot: Arc::default() }
    }

    /// No models while the engine is away.
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.clone()
    }

    /// Whether the engine runs in Commercial mode, as it last said.
    pub fn commercial(&self) -> watch::Receiver<bool> {
        self.commercial.clone()
    }

    /// `block.synth` with paths of this computer. After `cancel` it still waits for the engine's answer, so that the
    /// next block does not find the engine at work.
    pub async fn synth(&self, params: Value, cancel: CancellationToken) -> Result<Value, EngineError> {
        let _slot = self.slot.lock().await;
        if cancel.is_cancelled() {
            return Err(EngineError::new("cancelled", "cancelled"));
        }
        let (tell, told) = oneshot::channel();
        let call = self.hub.call_with_id("block.synth", params, |id| {
            let _ = tell.send(id);
        });
        tokio::pin!(call);
        tokio::select! {
            // In this order, so that the request has gone out and its id is known.
            biased;
            answer = &mut call => return answer,
            () = cancel.cancelled() => {}
        }
        if let Ok(id) = told.await {
            let cancelling = self.hub.call("block.cancel", json!({ "id": id.to_string() }));
            tokio::pin!(cancelling);
            tokio::select! {
                answer = &mut call => return answer,
                _ = &mut cancelling => {}
            }
        }
        call.await
    }
}

async fn follow(hub: Hub, states: watch::Sender<State>, modes: watch::Sender<bool>) {
    let mut events = hub.subscribe();
    let show = |data: &Value| {
        let state = serde_json::from_value(data.clone()).unwrap_or_default();
        states.send_if_modified(|now| {
            let other = *now != state;
            *now = state;
            other
        });
    };
    let mut ask = true;
    loop {
        if std::mem::take(&mut ask) {
            if let Ok(hello) = hub.call("hello", json!({})).await {
                modes.send_replace(hello["commercial"] == true);
            }
            show(&hub.call("block.state", json!({})).await.unwrap_or_default());
        }
        let event = tokio::select! {
            event = events.recv() => event,
            () = states.closed() => return,
        };
        match event {
            Ok(event) if event.event == "ready" => ask = true,
            Ok(event) if event.event == "block.state" => show(&event.data),
            Ok(event) if event.event == "engine.exited" => show(&Value::Null),
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => ask = true,
            Err(RecvError::Closed) => return,
        }
    }
}
