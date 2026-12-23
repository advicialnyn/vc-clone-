use std::sync::Arc;

use anyhow::bail;
use mimvox_api::Hub;
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::{EngineClient, EngineConfig, SpawnOptions};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{Why, why};
use crate::address::Code;
use crate::bridge::Bridge;
use crate::channel::{self, Folder, Receiver, Sender};
use crate::receiver::{computer_name, serve_one};

const PIPE: usize = 1 << 18;

/// Another card of this computer: an engine that sees only that card, behind the same connection as another computer.
pub struct Card {
    cfg: EngineConfig,
    /// The licence that the engine of this link runs under.
    commercial: Option<u32>,
    engine: Option<(DropGuard, JoinHandle<()>)>,
}

/// How the runtime's PyTorch is told which cards there are.
fn visible(runtime: &toml::Table) -> anyhow::Result<&'static str> {
    let said = |key: &str| runtime.get("device")?.get(key)?.as_str().map(str::to_lowercase);
    Ok(match (said("backend").as_deref().unwrap_or("cuda"), said("vendor").as_deref()) {
        ("rocm", _) | ("cuda", Some("amd")) => "HIP_VISIBLE_DEVICES",
        ("cuda", _) => "CUDA_VISIBLE_DEVICES",
        ("xpu", _) => "ZE_AFFINITY_MASK",
        (other, _) => bail!("a runtime for {other} has no cards to choose from"),
    })
}

impl Card {
    /// Changes the environment of this process, so it must be its only thread.
    pub fn new(data_dir: &FullPath, n: u32, commercial: Option<u32>) -> anyhow::Result<Self> {
        let mut cfg = EngineConfig::discover_in(Some(data_dir.clone()))?;
        cfg.data_dir = data_dir.join("cards").child(n.to_string())?;
        let variable = visible(&cfg.runtime_toml.read_to_string()?.parse()?)?;
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var(variable, n.to_string()) };
        Ok(Self { cfg, commercial, engine: None })
    }

    pub async fn connect(&mut self, folder: Folder) -> Result<(Sender, Receiver), Why> {
        self.stop().await;
        let (hub, mut exits) = Hub::new();
        let mut events = hub.subscribe();
        let options = SpawnOptions { own_process_group: true, commercial: self.commercial };
        match EngineClient::spawn_with(&self.cfg, hub.sink(), options) {
            Ok(engine) => hub.attach(engine),
            Err(e) => {
                eprintln!("mimvox-server link: {e:#}");
                return Err(why("unreachable"));
            }
        }
        let end = CancellationToken::new();
        let code = Code::random();
        let (near, far) = tokio::io::duplex(PIPE);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn({
            let (end, code, data_dir) = (end.clone(), code.clone(), self.cfg.data_dir.clone());
            let commercial = self.commercial.is_some();
            async move {
                let serve = async {
                    let runs = loop {
                        match events.recv().await {
                            Ok(event) if event.event == "ready" => break event.data["commercial"] == true,
                            Ok(_) => {}
                            Err(_) => return,
                        }
                    };
                    if runs != commercial {
                        eprintln!("mimvox-server link: the engine of the card runs in the wrong mode");
                        return;
                    }
                    let _ = started.send(());
                    serve_one(far, &code, computer_name(), &data_dir, Bridge::start(hub.clone())).await;
                };
                tokio::select! {
                    () = serve => {}
                    _ = exits.recv() => {}
                    () = end.cancelled() => {}
                }
                if let Some(engine) = hub.take_engine().and_then(Arc::into_inner) {
                    let _ = tokio::task::spawn_blocking(move || drop(engine)).await;
                }
            }
        });
        self.engine = Some((end.drop_guard(), task));
        ready.await.map_err(|_| why("unreachable"))?;
        Ok(channel::connect(near, &code, folder).await?)
    }

    async fn stop(&mut self) {
        if let Some((end, task)) = self.engine.take() {
            drop(end);
            let _ = task.await;
        }
    }

    pub async fn close(mut self) {
        self.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::visible;

    #[test]
    fn a_card_is_chosen_the_way_of_the_runtime() {
        for (device, want) in [
            ("backend = \"cuda\"\nvendor = \"nvidia\"", Some("CUDA_VISIBLE_DEVICES")),
            ("vendor = \"nvidia\"", Some("CUDA_VISIBLE_DEVICES")),
            ("backend = \"cuda\"\nvendor = \"amd\"", Some("HIP_VISIBLE_DEVICES")),
            ("backend = \"rocm\"", Some("HIP_VISIBLE_DEVICES")),
            ("backend = \"xpu\"", Some("ZE_AFFINITY_MASK")),
            ("backend = \"mps\"", None),
            ("backend = \"cpu\"", None),
        ] {
            assert_eq!(visible(&format!("[device]\n{device}").parse().unwrap()).ok(), want, "{device}");
        }
    }
}
