//! Runs `mimvox-server link` as the engine does, with engines that need no model on the other side.

#[path = "../../receivers/tests/common/meeting.rs"]
mod meeting;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mimvox_api::Hub;
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::{EngineClient, EngineConfig};
use mimvox_receivers::address::{self, Code};
use mimvox_receivers::receiver::{Listen, Receiver, Status};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const WAIT: Duration = Duration::from_secs(30);

fn python() -> String {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .flat_map(|d| ["python3", "python", "python.exe"].map(|n| d.join(n)))
        .filter(|p| p.is_file())
        .find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
        .expect("python3 on PATH")
        .display()
        .to_string()
        .replace('\\', "/")
}

fn engine_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../receivers/tests/fake_engine_src").canonicalize().unwrap()
}

struct Link {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Link {
    async fn start(dir: &Path, address: &str) -> Self {
        Self::start_with(dir, json!({ "address": address })).await
    }

    async fn start_with(dir: &Path, first: Value) -> Self {
        Self::by_way_of("", dir, first).await
    }

    async fn by_way_of(meeting: &str, dir: &Path, first: Value) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mimvox-server"))
            .args(["--data-dir", dir.join("data").to_str().unwrap(), "link"])
            .env("MIMVOX_RUNTIME", dir.join("runtime.toml"))
            .env("MIMVOX_ENGINE_SRC", engine_src())
            .env("MIMVOX_MEET", meeting)
            .env_remove("MIMVOX_DATA")
            .env_remove("CUDA_VISIBLE_DEVICES")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut link =
            Link { stdin: child.stdin.take(), lines: BufReader::new(child.stdout.take().unwrap()).lines(), child };
        assert_eq!(link.said().await, json!({ "event": "ready" }));
        link.tell(first).await;
        link
    }

    async fn tell(&mut self, line: Value) {
        self.stdin.as_mut().unwrap().write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }

    async fn said(&mut self) -> Value {
        let line = tokio::time::timeout(WAIT, self.lines.next_line()).await.expect("nothing said").unwrap();
        serde_json::from_str(&line.expect("the link ended")).unwrap()
    }

    async fn state(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let said = self.said().await;
            assert_eq!(said["event"], "state", "{said}");
            if wanted(&said) {
                return said;
            }
        }
    }

    async fn ends(mut self) {
        drop(self.stdin.take());
        let status = tokio::time::timeout(WAIT, self.child.wait()).await.expect("goes on").unwrap();
        assert!(status.success());
    }
}

fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("clip.wav"), "clip ").unwrap();
    let runtime = format!("[python]\nengine = \"{}\"\n[device]\nbackend = \"cuda\"\nvendor = \"nvidia\"\n", python());
    std::fs::write(dir.path().join("runtime.toml"), runtime).unwrap();
    dir
}

fn block(dir: &Path, id: u64, text: &str) -> Value {
    json!({
        "id": id, "op": "synth", "backend": "chatterbox", "text": text, "lang": "en",
        "commercial": true, "params": {},
        "reference": dir.join("clip.wav"), "out": dir.join(format!("{id}.wav")),
    })
}

/// Blocks, a cancel and an engine that dies, whatever is behind the address.
async fn makes_blocks(dir: &Path, link: &mut Link) {
    for (id, text) in [(1, "one"), (2, "two")] {
        link.tell(block(dir, id, text)).await;
        let said = link.said().await;
        assert_eq!((&said["id"], &said["ok"]), (&json!(id), &json!(true)), "{said}");
        assert_eq!(said["result"]["path"], json!(dir.join(format!("{id}.wav"))));
        assert_eq!(std::fs::read_to_string(dir.join(format!("{id}.wav"))).unwrap(), format!("clip {text}"));
    }
    link.tell(block(dir, 3, "wait")).await;
    link.tell(json!({ "op": "cancel", "id": 3 })).await;
    link.tell(block(dir, 4, "after")).await;
    assert_eq!(link.said().await["code"], "cancelled");
    let said = link.said().await;
    assert_eq!((&said["id"], &said["ok"]), (&json!(4), &json!(true)), "{said}");
}

#[tokio::test]
async fn another_card_of_this_computer_makes_blocks_and_asks_no_meeting_point() {
    let dir = folder();
    let meeting = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = meeting.local_addr().unwrap().to_string();
    let mut link = Link::by_way_of(&at, dir.path(), json!({ "address": "mimvox-card://1" })).await;
    let state = link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    assert_eq!((&state["connected"], &state["device"]), (&json!(true), &json!("Fake card 1")));
    makes_blocks(dir.path(), &mut link).await;
    assert!(dir.path().join("data/cards/1/asked").is_file());

    link.tell(block(dir.path(), 5, "crash")).await;
    let said = link.said().await;
    assert_eq!((&said["id"], &said["ok"]), (&json!(5), &json!(false)), "{said}");
    link.state(|s| s["connected"] == true && s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    link.tell(block(dir.path(), 6, "again")).await;
    assert_eq!(link.said().await["ok"], true);
    link.ends().await;
    assert_eq!(meeting.try_recv(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    let cfg = config(dir.path(), "data/cards/1");
    tokio::task::spawn_blocking(move || EngineClient::spawn(&cfg, Hub::new().0.sink()).map(drop))
        .await
        .unwrap()
        .expect("the engine of the card ended with the link");
}

#[tokio::test]
async fn another_card_runs_in_the_mode_of_the_host_or_not_at_all() {
    let dir = folder();
    for commercial in [json!(null), json!(427193)] {
        let first = json!({ "address": "mimvox-card://1", "commercial": commercial });
        let mut link = Link::start_with(dir.path(), first).await;
        link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
        link.ends().await;
    }
    std::fs::write(dir.path().join("data/cards/1/personal"), "").unwrap();
    let mut link = Link::start_with(dir.path(), json!({ "address": "mimvox-card://1", "commercial": 427193 })).await;
    let state = link.said().await;
    assert_eq!((&state["connected"], &state["reason"]), (&json!(false), &json!("unreachable")));
    link.ends().await;
}

#[tokio::test]
async fn a_block_says_what_mode_it_is_for() {
    let dir = folder();
    let mut link = Link::start(dir.path(), "mimvox-card://1").await;
    link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    link.tell(block(dir.path(), 1, "one")).await;
    assert_eq!(link.said().await["ok"], true);
    link.ends().await;
    let asked = std::fs::read_to_string(dir.path().join("data/cards/1/asked")).unwrap();
    let asked = asked.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let blocks: Vec<Value> = asked.filter(|a| a[0] == "block.synth").map(|a| a[1]["commercial"].clone()).collect();
    assert_eq!(blocks, [json!(true)]);
}

fn config(dir: &Path, data: &str) -> EngineConfig {
    EngineConfig {
        runtime_toml: FullPath::full(dir.join("runtime.toml")).unwrap(),
        engine_src: FullPath::full(engine_src()).unwrap(),
        data_dir: FullPath::full(dir.join(data)).unwrap(),
    }
}

#[tokio::test]
async fn another_computer_makes_blocks() {
    let (dir, far) = (folder(), folder());
    let cfg = config(far.path(), "data");
    let (hub, _exits) = Hub::new();
    let mut events = hub.subscribe();
    hub.attach(EngineClient::spawn(&cfg, hub.sink()).unwrap());
    while events.recv().await.unwrap().event != "ready" {}
    let (tell, mut statuses) = tokio::sync::mpsc::unbounded_channel();
    let receiver = Receiver::start(&tokio::runtime::Handle::current(), hub.clone(), move |s| drop(tell.send(s)));
    let code = Code::random();
    let (meeting, _) = meeting::start().await;
    let (name, data_dir) = ("Attic".into(), cfg.data_dir.clone());
    receiver.apply(Some(Listen { port: 0, code: code.clone(), name, data_dir, meeting: Some(meeting.clone()) }));
    let port = tokio::time::timeout(WAIT, async {
        loop {
            if let Status::Listening(addr, _) = statuses.recv().await.unwrap() {
                return addr.port();
            }
        }
    })
    .await
    .unwrap();

    let mut wrong = Link::start(dir.path(), &address::line("127.0.0.1", port, &Code::random())).await;
    assert_eq!(wrong.said().await["reason"], "refused");
    wrong.ends().await;

    let mut link = Link::start(dir.path(), &address::line("127.0.0.1", port, &code)).await;
    let state = link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    assert_eq!((&state["name"], &state["device"]), (&json!("Attic"), &json!("Fake card")));
    makes_blocks(dir.path(), &mut link).await;
    link.ends().await;

    for (at, code, reason) in [
        ("", code.grouped(), "no_server"),
        ("no port", code.grouped(), "no_server"),
        (&meeting, Code::random().grouped(), "unreachable"),
    ] {
        let mut link = Link::by_way_of(at, dir.path(), json!({ "address": code })).await;
        assert_eq!(link.said().await["reason"], reason, "{at}");
        link.ends().await;
    }
    let mut link = Link::by_way_of(&meeting, dir.path(), json!({ "address": code.grouped() })).await;
    link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    makes_blocks(dir.path(), &mut link).await;
    while statuses.try_recv().is_ok() {}
    link.ends().await;
    let left = async { while !matches!(statuses.recv().await, Some(Status::Listening(..))) {} };
    tokio::time::timeout(Duration::from_secs(10), left).await.expect("the receiver was not told that the host left");

    let mut link = Link::by_way_of(&meeting, dir.path(), json!({ "address": code.grouped() })).await;
    link.state(|s| s["models"].as_array().is_some_and(|m| !m.is_empty())).await;
    receiver.apply(None);
    assert_eq!(link.state(|s| s["connected"] == false).await["reason"], "lost");
    link.ends().await;
    let engine = hub.take_engine();
    tokio::task::spawn_blocking(move || drop(engine)).await.unwrap();
}
