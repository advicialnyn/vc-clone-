//! A receiver with an engine that needs no model, and hosts that reach it.

#[path = "common/meeting.rs"]
mod meeting;

use std::path::{Path, PathBuf};
use std::time::Duration;

use mimvox_api::{EngineExit, Hub};
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::{EngineClient, EngineConfig, SpawnOptions};
use mimvox_receivers::address::Code;
use mimvox_receivers::channel::{self, Folder, Incoming, Received};
use mimvox_receivers::receiver::{Failure, Listen, Receiver, Status};
use mimvox_receivers::through::{self, Standing};
use mimvox_receivers::wire::{FileRef, Hello, Message, State};
use mimvox_receivers::{PROTOCOL, code};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(not(target_os = "macos"))]
use tokio::net::TcpSocket;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const WAIT: Duration = Duration::from_secs(20);

async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future).await.unwrap_or_else(|_| panic!("no {what}"))
}

fn python() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .flat_map(|d| ["python3", "python", "python.exe"].map(|n| d.join(n)))
        .filter(|p| p.is_file())
        .find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
        .expect("python3 on PATH")
}

struct Setup {
    receiver: Receiver,
    statuses: UnboundedReceiver<Status>,
    hub: Hub,
    exits: UnboundedReceiver<EngineExit>,
    cfg: EngineConfig,
    port: u16,
    code: Code,
    meeting: Option<String>,
    dir: tempfile::TempDir,
}

impl Setup {
    async fn new() -> Self {
        let mut setup = Self::idle(None).await;
        setup.listen(0);
        setup.port = setup.until_listening().await;
        setup
    }

    /// With an engine that runs, not listening yet.
    async fn idle(commercial: Option<u32>) -> Self {
        let mut setup = Self::without_engine();
        setup.start_engine_as(commercial).await;
        setup
    }

    fn without_engine() -> Self {
        Self::keeping(mimvox_receivers::KEEP)
    }

    fn keeping(keep: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let runtime = dir.path().join("runtime.toml");
        let python = python().display().to_string().replace('\\', "/");
        std::fs::write(&runtime, format!("[python]\nengine = \"{python}\"\n")).unwrap();
        let cfg = EngineConfig {
            runtime_toml: FullPath::full(runtime).unwrap(),
            engine_src: FullPath::full(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_engine_src")).unwrap(),
            data_dir: FullPath::full(data).unwrap(),
        };
        let (hub, exits) = Hub::new();
        let (tell, statuses) = unbounded_channel();
        let receiver = Receiver::start_keeping(&tokio::runtime::Handle::current(), hub.clone(), keep, move |s| {
            drop(tell.send(s));
        });
        let code = code::load_or_create(&cfg.data_dir).unwrap();
        Self { receiver, statuses, hub, exits, cfg, port: 0, code, meeting: None, dir }
    }

    async fn start_engine(&mut self) {
        self.start_engine_as(None).await;
    }

    async fn start_engine_as(&mut self, commercial: Option<u32>) {
        let mut events = self.hub.subscribe();
        // An engine that another test starts right now has a copy of the last engine's lock until its program runs.
        let engine = soon("engine", async {
            loop {
                match EngineClient::spawn_with(
                    &self.cfg,
                    self.hub.sink(),
                    SpawnOptions { commercial, ..Default::default() },
                ) {
                    Ok(engine) => break engine,
                    Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        });
        self.hub.attach(engine.await);
        soon("ready", async { while events.recv().await.unwrap().event != "ready" {} }).await;
    }

    /// A block that the engine works on until it is cancelled.
    async fn long_block(&self, host: &mut Host, id: u64) {
        let mut events = self.hub.subscribe();
        host.begin(id, "wait", b"clip ").await;
        soon("work", async { while events.recv().await.unwrap().event != "test.waiting" {} }).await;
    }

    fn listen(&self, port: u16) {
        let (data_dir, meeting) = (self.cfg.data_dir.clone(), self.meeting.clone());
        self.receiver.apply(Some(Listen { port, code: self.code.clone(), name: "attic".into(), data_dir, meeting }));
    }

    async fn status(&mut self) -> Status {
        soon("status", self.statuses.recv()).await.unwrap()
    }

    async fn until(&mut self, want: Status) {
        soon(&format!("{want:?}"), async { while self.statuses.recv().await.unwrap() != want {} }).await;
    }

    async fn until_listening(&mut self) -> u16 {
        loop {
            if let Status::Listening(addr, _) = self.status().await {
                return addr.port();
            }
        }
    }

    async fn connect(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).await.unwrap()
    }

    /// A host that knows what the engine can do: the hello has no models when the engine has not told them yet.
    async fn host(&self, name: &str) -> Host {
        Self::informed(self.early_host(name).await).await
    }

    async fn informed(mut host: Host) -> Host {
        if host.state.models.is_empty() {
            host.state = host.new_state().await;
        }
        host
    }

    async fn early_host(&self, name: &str) -> Host {
        self.greeted(self.stranger(&self.code).await.unwrap(), name).await
    }

    async fn greeted(&self, mut host: Host, name: &str) -> Host {
        host.say(&hello(name, PROTOCOL)).await;
        let Message::Hello(answer) = host.message().await else { panic!("no hello") };
        assert_eq!((answer.name.as_str(), answer.protocol), ("attic", PROTOCOL));
        host.state = answer.state.expect("the hello has no state");
        host
    }

    /// A host that hands blocks over ahead, and comes back to them under the same `session`.
    async fn planner(&self, name: &str, session: &str) -> Host {
        let mut host = self.stranger(&self.code).await.unwrap();
        let (app, name, system) = ("test".into(), name.into(), "linux".into());
        let session = Some(session.into());
        host.say(&Message::Hello(Hello { protocol: PROTOCOL, app, name, system, session, ..Hello::default() })).await;
        let Message::Hello(answer) = host.message().await else { panic!("no hello") };
        assert!(answer.ahead > 0);
        host.state = answer.state.expect("the hello has no state");
        if host.state.models.is_empty() {
            host.state = host.new_state().await;
        }
        host
    }

    async fn stranger(&self, code: &Code) -> Result<Host, channel::Fault> {
        self.over(self.connect().await, code).await
    }

    async fn over<S>(&self, stream: S, code: &Code) -> Result<Host, channel::Fault>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let path = FullPath::full(self.dir.path()).unwrap();
        let folder = Folder { path, private: true, max_file: 1 << 20 };
        let (tx, rx) = channel::connect(stream, code, folder).await?;
        Ok(Host { tx, rx, state: State::default(), dir: self.dir.path().to_path_buf() })
    }

    fn asked(&self, method: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(self.cfg.data_dir.join("asked").as_path()).unwrap_or_default();
        let all = text.lines().map(|l| serde_json::from_str::<(String, Value)>(l).unwrap());
        all.filter(|(m, _)| m == method).map(|(_, params)| params).collect()
    }

    /// The files of a host go once its last block has let go of them, which can be after the host has left.
    async fn until_no_files(&self) {
        let left = || std::fs::read_dir(self.cfg.data_dir.join("tmp/receiver").as_path()).map_or(0, Iterator::count);
        soon("end of the files", async {
            while left() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    async fn until_forgotten(&self, times: usize) {
        soon("block.forget", async {
            while self.asked("block.forget").len() < times {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    async fn end(self) {
        drop(self.receiver);
        let engine = self.hub.take_engine();
        tokio::task::spawn_blocking(move || drop(engine)).await.unwrap();
    }
}

fn hello(name: &str, protocol: u32) -> Message {
    let (app, name, system) = ("test".into(), name.into(), "linux".into());
    Message::Hello(Hello { protocol, app, name, system, ..Hello::default() })
}

struct Host {
    tx: channel::Sender,
    rx: channel::Receiver,
    state: State,
    dir: PathBuf,
}

const PART: usize = 4 << 20;

struct Voice {
    sha256: String,
    parts: Vec<Vec<u8>>,
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

type Failed = (Option<u64>, String, Option<String>);

impl Host {
    async fn say(&self, message: &Message) {
        soon("sending", self.tx.send(message)).await.unwrap();
    }

    async fn next(&mut self) -> Result<Incoming, channel::Fault> {
        soon("answer", self.rx.recv()).await
    }

    async fn message(&mut self) -> Message {
        match self.next().await.unwrap() {
            Incoming::Message(message) => message,
            other => panic!("{other:?}"),
        }
    }

    async fn new_state(&mut self) -> State {
        match self.message().await {
            Message::State(state) => state,
            other => panic!("{other:?}"),
        }
    }

    async fn clip(&self, bytes: &[u8]) -> (FileRef, channel::HashedFile) {
        let path = self.dir.join("clip.wav");
        std::fs::write(&path, bytes).unwrap();
        let file = channel::hashed(&FullPath::full(path).unwrap()).await.unwrap();
        let name = "reference.wav".into();
        (FileRef { role: "reference".into(), name, sha256: file.sha256.clone(), size: file.size }, file)
    }

    async fn run(&self, id: u64, text: &str, files: Vec<FileRef>) {
        let params = json!({ "backend": "chatterbox", "text": text, "lang": "en", "params": { "temperature": 0.7 } });
        self.say(&Message::Run { id, op: "synth".into(), params, files }).await;
    }

    /// Asks for a trained voice of these bytes to be kept, and tells which parts are asked for.
    async fn voice(&mut self, id: u64, bytes: &[u8]) -> (Voice, Vec<String>) {
        let parts: Vec<&[u8]> = bytes.chunks(PART).collect();
        let files = (0..).zip(&parts).map(|(n, part)| {
            let (role, name, sha256) = ("voice".into(), format!("{n}"), sha(part));
            FileRef { role, name, sha256, size: part.len() as u64 }
        });
        let voice = Voice { sha256: sha(bytes), parts: parts.iter().map(|p| p.to_vec()).collect() };
        let params = json!({ "sha256": voice.sha256, "size": bytes.len() });
        self.say(&Message::Run { id, op: "voice".into(), params, files: files.collect() }).await;
        match self.message().await {
            Message::Need { id: of, sha256 } if of == id => (voice, sha256),
            Message::Done { id: of, .. } if of == id => (voice, Vec::new()),
            other => panic!("{other:?}"),
        }
    }

    async fn part(&self, bytes: &[u8]) {
        let path = self.dir.join("part");
        std::fs::write(&path, bytes).unwrap();
        self.tx.send_file(channel::hashed(&FullPath::full(path).unwrap()).await.unwrap()).await.unwrap();
    }

    async fn whole_voice(&mut self, id: u64, bytes: &[u8]) -> String {
        let (voice, _) = self.voice(id, bytes).await;
        for part in &voice.parts {
            self.part(part).await;
        }
        assert!(matches!(self.message().await, Message::Done { id: of, .. } if of == id));
        voice.sha256
    }

    async fn converted(&mut self, id: u64, text: &str, clip: FileRef, voice: &str) {
        let convert = json!({ "voice": voice, "index_rate": 0.3, "pitch": -2, "path": "/etc/passwd" });
        let params = json!({ "backend": "chatterbox", "text": text, "lang": "en", "convert": convert });
        self.say(&Message::Run { id, op: "synth".into(), params, files: vec![clip] }).await;
    }

    /// A block whose clip the receiver does not have.
    async fn begin(&mut self, id: u64, text: &str, clip: &[u8]) {
        let (named, file) = self.clip(clip).await;
        self.run(id, text, vec![named.clone()]).await;
        assert_eq!(self.message().await, Message::Need { id, sha256: vec![named.sha256] });
        self.tx.send_file(file).await.unwrap();
    }

    async fn result(&mut self, id: u64) -> (Vec<u8>, Value) {
        let Incoming::File(Received { sha256, file, .. }) = self.next().await.unwrap() else { panic!("no file") };
        let Message::Done { id: of, result, files } = self.message().await else { panic!("not done") };
        assert_eq!((of, files.len(), &files[0].sha256), (id, 1, &sha256));
        (std::fs::read(file.path()).unwrap(), result)
    }

    /// Of several blocks: a file may overtake the `done` of the one before it.
    async fn results(&mut self, count: usize) -> Vec<(u64, Vec<u8>)> {
        let (mut files, mut made) = (std::collections::HashMap::new(), Vec::new());
        while made.len() < count {
            match self.next().await.unwrap() {
                Incoming::File(Received { sha256, file, .. }) => {
                    files.insert(sha256, std::fs::read(file.path()).unwrap());
                }
                Incoming::Message(Message::Done { id, files: named, .. }) => {
                    made.push((id, files[&named[0].sha256].clone()));
                }
                other => panic!("{other:?}"),
            }
        }
        made
    }

    async fn error(&mut self) -> Failed {
        match self.message().await {
            Message::Error { id, code, reason, .. } => (id, code, reason),
            other => panic!("{other:?}"),
        }
    }
}

fn error(id: u64, code: &str, reason: Option<&str>) -> Failed {
    (Some(id), code.into(), reason.map(str::to_owned))
}

fn connected(name: &str) -> Status {
    Status::Connected { name: name.into() }
}

fn working(name: &str) -> Status {
    Status::Working { name: name.into() }
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_are_made_and_nothing_is_left_behind() {
    let mut s = Setup::new().await;
    let mut host = s.host("desk").await;
    let state = &host.state;
    assert_eq!((state.device.as_str(), state.models[0].id.as_str(), state.busy), ("Fake card", "chatterbox", false));
    assert_eq!(s.status().await, connected("desk"));

    host.begin(1, "one", b"clip ").await;
    let (made, result) = host.result(1).await;
    assert_eq!(made, b"clip one");
    assert_eq!(result, json!({ "duration_s": 1.5, "elapsed_s": 0.5, "device": "Fake card" }));
    assert_eq!(s.status().await, working("desk"));
    assert_eq!(s.status().await, connected("desk"));

    let (named, _) = host.clip(b"clip ").await;
    host.run(2, "two", vec![named.clone()]).await;
    assert_eq!(host.result(2).await.0, b"clip two");
    host.run(3, "bad", vec![named]).await;
    assert_eq!(host.error().await, error(3, "bad_request", Some("language")));

    let asked = s.asked("block.synth");
    assert_eq!(asked[0]["reference"], asked[1]["reference"], "the model would read the voice again");
    assert_eq!(asked[0]["params"], json!({ "temperature": 0.7 }));
    drop(host);
    s.until_listening().await;
    s.until_no_files().await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_block_may_follow_an_answer_at_once() {
    let s = Setup::new().await;
    let mut host = s.host("desk").await;
    host.begin(0, "0", b"clip ").await;
    host.result(0).await;
    let (named, _) = host.clip(b"clip ").await;
    for id in 1..200 {
        host.run(id, if id % 2 == 0 { "bad" } else { "good" }, vec![named.clone()]).await;
        if id % 2 == 0 {
            assert_eq!(host.error().await, error(id, "bad_request", Some("language")));
        } else {
            assert_eq!(host.result(id).await.0, b"clip good");
        }
    }
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_hears_when_the_receiver_is_busy_itself() {
    let s = Setup::new().await;
    let mut host = s.host("desk").await;
    s.hub.call("test.busy", json!({})).await.unwrap();
    let state = host.new_state().await;
    assert!(state.busy && state.models.len() == 1);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_comes_before_the_engine_hears_of_its_models_later() {
    let mut s = Setup::without_engine();
    s.listen(0);
    s.port = s.until_listening().await;
    let mut host = s.early_host("desk").await;
    assert_eq!(host.state, State::default());
    let (named, _) = host.clip(b"clip ").await;
    host.run(7, "early", vec![named]).await;
    assert_eq!(host.error().await, error(7, "not_ready", None));
    s.start_engine().await;
    assert_eq!(host.new_state().await.models.len(), 1);
    host.begin(1, "one", b"clip ").await;
    assert_eq!(host.result(1).await.0, b"clip one");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_of_other_names_and_sizes_are_refused() {
    let s = Setup::new().await;
    let mut host = s.host("desk").await;
    let (good, file) = host.clip(b"clip ").await;
    let bad = [
        FileRef { name: "../../../voices/x/reference.wav".into(), ..good.clone() },
        FileRef { name: "/etc/passwd".into(), ..good.clone() },
        FileRef { role: "model".into(), ..good.clone() },
        FileRef { sha256: "../../voices".into(), ..good.clone() },
        FileRef { size: 1 << 40, ..good.clone() },
    ];
    for (id, file) in (1..).zip(bad) {
        host.run(id, "x", vec![file]).await;
        assert_eq!(host.error().await, error(id, "internal", Some("files")));
    }
    host.run(9, "x", vec![]).await;
    assert_eq!(host.error().await, error(9, "internal", Some("files")));
    host.say(&Message::Run { id: 10, op: "shell".into(), params: json!({}), files: vec![] }).await;
    assert_eq!(host.error().await, error(10, "not_found", None));

    host.tx.send_file(file).await.unwrap();
    // Asked for again: a file that no block named is not kept.
    host.begin(11, "one", b"clip ").await;
    assert_eq!(host.result(11).await.0, b"clip one");
    assert_eq!(s.asked("block.synth").len(), 1);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_host_is_told_who_is_there() {
    let mut s = Setup::new().await;
    let mut first = s.host("desk").await;
    let there = tokio::spawn(async move { while first.rx.recv().await.is_ok() {} });
    let mut second = s.stranger(&s.code).await.unwrap();
    second.say(&hello("laptop", PROTOCOL)).await;
    let Message::Error { id: None, code, message, .. } = second.message().await else { panic!("not refused") };
    assert_eq!((code.as_str(), message.as_str()), ("busy", "desk"));
    assert!(second.next().await.is_err(), "still open");
    assert_eq!(s.status().await, connected("desk"));

    there.abort();
    s.until_listening().await;
    let _next = s.host("laptop").await;
    s.until(connected("laptop")).await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_fell_silent_gives_its_place_up() {
    let mut s = Setup::new().await;
    let silent = s.host("desk").await;
    s.until(connected("desk")).await;
    let mut again = s.host("desk").await;
    again.begin(1, "one", b"clip ").await;
    assert_eq!(again.result(1).await.0, b"clip one");
    drop(silent);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_goes_in_the_middle_of_a_block_frees_the_engine() {
    let mut s = Setup::new().await;
    let mut host = s.host("desk").await;
    s.long_block(&mut host, 1).await;
    drop(host);
    s.until_listening().await;
    let mut next = s.host("laptop").await;
    next.begin(1, "one", b"clip ").await;
    assert_eq!(next.result(1).await.0, b"clip one");
    assert_eq!(s.asked("block.cancel").len(), 1);
    drop(next);
    s.until_listening().await;
    s.until_no_files().await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_block_at_a_time_and_a_cancelled_one_makes_room() {
    let s = Setup::new().await;
    let mut host = s.host("desk").await;
    s.long_block(&mut host, 1).await;
    let (named, _) = host.clip(b"clip ").await;
    host.run(2, "two", vec![named.clone()]).await;
    assert_eq!(host.error().await, error(2, "busy", None));
    host.say(&Message::Cancel { id: 1 }).await;
    host.run(3, "three", vec![named]).await;
    assert_eq!(host.error().await, error(1, "cancelled", None));
    assert_eq!(host.result(3).await.0, b"clip three");

    let (other, _) = host.clip(b"other").await;
    host.run(4, "four", vec![other]).await;
    assert!(matches!(host.message().await, Message::Need { id: 4, .. }));
    host.say(&Message::Cancel { id: 4 }).await;
    assert_eq!(host.error().await, error(4, "cancelled", None));
    assert_eq!(s.asked("block.synth").len(), 2);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_handed_over_ahead_are_made_one_after_another() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    s.long_block(&mut host, 1).await;
    let (named, _) = host.clip(b"clip ").await;
    for (id, text) in [(2, "two"), (3, "three"), (4, "four")] {
        host.run(id, text, vec![named.clone()]).await;
    }
    host.say(&Message::Cancel { id: 3 }).await;
    assert_eq!(host.error().await, error(3, "cancelled", None));
    assert_eq!(s.asked("block.synth").len(), 1, "one at a time");
    host.say(&Message::Cancel { id: 1 }).await;
    assert_eq!(host.error().await, error(1, "cancelled", None));
    let mut made = host.results(2).await;
    made.sort();
    assert_eq!(made, [(2, b"clip two".to_vec()), (4, b"clip four".to_vec())]);
    let texts: Vec<_> = s.asked("block.synth").iter().map(|p| p["text"].clone()).collect();
    assert_eq!(texts, ["wait", "two", "four"]);
    host.say(&Message::Bye).await;
    s.until_listening().await;
    s.until_no_files().await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clip_is_asked_for_again_when_the_block_it_was_asked_for_with_is_cancelled() {
    let s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    let (named, file) = host.clip(b"clip ").await;
    let need = |id| Message::Need { id, sha256: vec![named.sha256.clone()] };
    host.run(1, "one", vec![named.clone()]).await;
    assert_eq!(host.message().await, need(1));
    host.run(2, "two", vec![named.clone()]).await;
    host.say(&Message::Cancel { id: 1 }).await;
    assert_eq!(host.error().await, error(1, "cancelled", None));
    assert_eq!(host.message().await, need(2));
    host.tx.send_file(file).await.unwrap();
    assert_eq!(host.result(2).await.0, b"clip two");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_comes_back_gets_what_was_made_meanwhile() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    s.long_block(&mut host, 1).await;
    let (named, _) = host.clip(b"clip ").await;
    host.run(2, "two", vec![named.clone()]).await;
    host.run(3, "three", vec![named.clone()]).await;
    host.say(&Message::Cancel { id: 1 }).await;
    assert_eq!(host.error().await.0, Some(1));
    drop(host);

    let mut host = s.planner("desk", "one").await;
    for (id, text) in [(2, "two"), (3, "three")] {
        host.run(id, text, vec![named.clone()]).await;
    }
    let mut made = host.results(2).await;
    made.sort();
    assert_eq!(made, [(2, b"clip two".to_vec()), (3, b"clip three".to_vec())]);
    assert_eq!(s.asked("block.synth").len(), 3, "a block was made twice");
    host.say(&Message::Bye).await;
    s.until_listening().await;
    s.until_no_files().await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_is_kept_until_the_host_says_that_it_has_it() {
    let s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    host.begin(1, "one", b"clip ").await;
    host.result(1).await;
    drop(host);

    let mut host = s.planner("desk", "one").await;
    let (named, _) = host.clip(b"clip ").await;
    host.run(1, "one", vec![named.clone()]).await;
    assert_eq!(host.result(1).await.0, b"clip one");
    assert_eq!(s.asked("block.synth").len(), 1, "what was sent into a broken connection is made again");
    host.say(&Message::Got { id: 1 }).await;
    host.run(1, "one", vec![named]).await;
    host.result(1).await;
    assert_eq!(s.asked("block.synth").len(), 2);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_block_that_ends_the_engine_fails_once_whatever_breaks() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    let (named, _) = host.clip(b"clip ").await;
    host.begin(1, "one", b"clip ").await;
    host.result(1).await;
    host.run(2, "crash", vec![named.clone()]).await;
    drop(host);
    soon("exit", s.exits.recv()).await.unwrap();
    s.start_engine().await;

    let mut host = s.planner("desk", "one").await;
    host.run(2, "crash", vec![named]).await;
    loop {
        match host.message().await {
            Message::Error { id: Some(2), .. } => break,
            Message::State(_) => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(s.asked("block.synth").len(), 2, "it is made again");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocks_that_are_kept_do_not_keep_another_host_out() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    s.long_block(&mut host, 1).await;
    drop(host);
    let mut other = s.planner("laptop", "two").await;
    s.until(connected("laptop")).await;
    other.begin(1, "one", b"clip ").await;
    assert_eq!(other.result(1).await.0, b"clip one");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_stays_away_leaves_nothing_behind() {
    let mut s = Setup::keeping(Duration::from_millis(50));
    s.start_engine().await;
    s.listen(0);
    s.port = s.until_listening().await;
    let mut host = s.planner("desk", "one").await;
    host.whole_voice(1, b"timbre").await;
    drop(host);
    s.until_listening().await;
    s.until_no_files().await;
    s.until_forgotten(1).await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_block_gets_the_sound_of_a_trained_voice_of_the_host() {
    let s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    assert_eq!(host.state.converts.as_deref(), Some("ready"));
    let sent = host.whole_voice(1, b"timbre").await;
    host.begin(2, "one", b"clip ").await;
    assert_eq!(host.result(2).await.0, b"clip one");
    let (clip, _) = host.clip(b"clip ").await;
    host.converted(3, "two", clip.clone(), &sent).await;
    let (made, result) = host.result(3).await;
    assert_eq!((made.as_slice(), &result["converted"]), (&b"timbr two"[..], &json!(true)));
    let convert = &s.asked("block.synth")[1]["convert"];
    let voice = PathBuf::from(convert["voice"].as_str().unwrap());
    assert!(voice.starts_with(s.cfg.data_dir.join("tmp/receiver").as_path()), "{voice:?}");
    assert_eq!(voice.file_name().unwrap().to_str(), Some(format!("{sent}.voice").as_str()));
    assert_eq!(convert, &json!({ "voice": convert["voice"], "index_rate": 0.3, "pitch": -2 }));

    for (id, other) in [(4, sha(b"another")), (5, "../../voices/anna/model".into())] {
        host.converted(id, "three", clip.clone(), &other).await;
        let (made, result) = host.result(id).await;
        assert_eq!((made.as_slice(), &result["converted"]), (&b"clip three"[..], &Value::Null));
    }
    host.say(&Message::Run { id: 6, op: "forget".into(), params: json!({}), files: vec![] }).await;
    assert!(matches!(host.message().await, Message::Done { id: 6, .. }));
    assert!(!voice.exists());
    s.until_forgotten(1).await;
    host.converted(7, "four", clip, &sent).await;
    assert_eq!(host.result(7).await.0, b"clip four");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_break_in_a_trained_voice_costs_only_the_part_on_its_way() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    let bytes: Vec<u8> = (0..PART * 2 + 7).map(|n| (n / PART) as u8 + 1).collect();
    let (voice, lacking) = host.voice(1, &bytes).await;
    assert_eq!(lacking, [sha(&voice.parts[0]), sha(&voice.parts[1]), sha(&voice.parts[2])]);
    host.part(&voice.parts[1]).await;
    host.begin(2, "one", b"clip ").await;
    assert_eq!(host.result(2).await.0, b"clip one", "a block waits for the voice");
    drop(host);

    let mut host = s.planner("desk", "one").await;
    assert_eq!(host.voice(1, &bytes).await.1, [sha(&voice.parts[0]), sha(&voice.parts[2])]);
    host.part(&voice.parts[2]).await;
    host.part(&voice.parts[0]).await;
    assert!(matches!(host.message().await, Message::Done { id: 1, .. }));
    let root = std::fs::read_dir(s.cfg.data_dir.join("tmp/receiver").as_path()).unwrap().next().unwrap().unwrap();
    assert!(std::fs::read(root.path().join(format!("{}.voice", voice.sha256))).unwrap() == bytes);

    drop(host);
    let mut host = s.planner("desk", "one").await;
    assert!(host.voice(4, &bytes).await.1.is_empty(), "it is sent again after a break");
    host.say(&Message::Bye).await;
    s.until_listening().await;
    s.until_no_files().await;
    s.until_forgotten(1).await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trained_voice_goes_when_the_listening_ends_and_after_a_crash() {
    let mut s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    host.whole_voice(1, b"timbre").await;
    s.receiver.apply(None);
    s.until(Status::Off).await;
    s.until_no_files().await;
    s.until_forgotten(1).await;

    let left = s.cfg.data_dir.join("tmp/receiver").as_path().join("77");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join(format!("{}.voice", sha(b"timbre"))), "timbre").unwrap();
    s.listen(0);
    s.until_listening().await;
    s.until_no_files().await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_parts_of_a_trained_voice_are_taken() {
    let s = Setup::new().await;
    let mut host = s.planner("desk", "one").await;
    let good = FileRef { role: "voice".into(), name: "0".into(), sha256: sha(b"timbre"), size: 6 };
    let whole = |sha256: &str, size: u64| json!({ "sha256": sha256, "size": size });
    let right = whole(&good.sha256, 6);
    let bad = [
        (whole("../../voices", 6), vec![good.clone()]),
        (whole(&good.sha256, 7), vec![good.clone()]),
        (whole(&good.sha256, 2 << 30), vec![good.clone()]),
        (whole(&good.sha256, 0), vec![]),
        (json!({}), vec![good.clone()]),
        (right.clone(), vec![FileRef { name: "../0".into(), ..good.clone() }]),
        (right.clone(), vec![FileRef { role: "reference".into(), ..good.clone() }]),
        (right.clone(), vec![FileRef { sha256: "x".into(), ..good.clone() }]),
        (right, vec![good.clone(), FileRef { name: "1".into(), ..good }]),
    ];
    for (id, (params, files)) in (1..).zip(bad) {
        host.say(&Message::Run { id, op: "voice".into(), params, files }).await;
        assert_eq!(host.error().await, error(id, "internal", Some("files")));
    }
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_nothing_and_do_not_keep_a_host_out() {
    let mut s = Setup::new().await;
    let mut silent = Vec::new();
    for _ in 0..60 {
        silent.push(s.connect().await);
    }
    for _ in 0..30 {
        assert!(s.stranger(&Code::random()).await.is_err());
    }
    let mut raw = s.connect().await;
    raw.write_all(b"GET / HTTP/1.1\r\nHost: attic\r\n\r\n").await.unwrap();
    let mut answer = Vec::new();
    let _ = soon("end", raw.read_to_end(&mut answer)).await;
    assert!(answer.is_empty(), "{answer:?}");

    let mut host = s.host("desk").await;
    host.begin(1, "one", b"clip ").await;
    assert_eq!(host.result(1).await.0, b"clip one");
    assert_eq!(s.status().await, connected("desk"), "a stranger was reported");
    s.end().await;
}

/// Connections that come faster than a host far away can answer.
#[tokio::test(flavor = "multi_thread")]
async fn many_strangers_do_not_push_a_host_out_of_its_handshake() {
    let mut s = Setup::new().await;
    let slow = s.connect().await;
    let mut flood = Vec::new();
    #[cfg(not(target_os = "macos"))]
    for _ in 0..400 {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(([127, 0, 0, 2], 0).into()).unwrap();
        flood.push(socket.connect(([127, 0, 0, 1], s.port).into()).await.unwrap());
    }
    for _ in 0..60 {
        flood.push(s.connect().await);
    }
    // Connections are accepted in their order, so all of these have been.
    assert!(s.stranger(&Code::random()).await.is_err());

    let mut host = s.over(slow, &s.code).await.unwrap();
    host.say(&hello("desk", PROTOCOL)).await;
    assert!(matches!(host.message().await, Message::Hello(_)));
    s.until(connected("desk")).await;
    s.end().await;
}

/// The first message of a handshake can be recorded and sent again by one who does not have the code.
#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_beginning_does_not_disturb_the_host() {
    let mut s = Setup::new().await;
    let tap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let through = TcpStream::connect(tap.local_addr().unwrap()).await.unwrap();
    let (mut tapped, _) = tap.accept().await.unwrap();
    let path = FullPath::full(s.dir.path()).unwrap();
    let code = s.code.clone();
    let connecting = tokio::spawn(async move {
        let folder = Folder { path, private: true, max_file: 1 };
        drop(channel::connect(through, &code, folder).await);
    });
    let mut first = vec![0; 4096];
    let length = soon("beginning", tapped.read(&mut first)).await.unwrap();
    first.truncate(length);
    connecting.abort();

    let silent = s.host("desk").await;
    s.until(connected("desk")).await;
    let mut replayed = s.connect().await;
    replayed.write_all(&first).await.unwrap();
    let mut answer = [0; 4096];
    let answered = soon("handshake", replayed.read(&mut answer)).await.unwrap();
    assert!(answered > 0, "the recorded message is not a beginning");
    replayed.write_all(&[&[0, 32][..], &[7; 32]].concat()).await.unwrap();
    let mut more = Vec::new();
    let _ = soon("end", replayed.read_to_end(&mut more)).await;
    assert!(more.is_empty(), "it was told {} bytes", more.len());

    // A second host would have taken the place of the silent one after 7 s.
    let gone = tokio::time::timeout(Duration::from_secs(8), s.statuses.recv()).await;
    assert!(gone.is_err(), "{gone:?}");
    drop(silent);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_stays_while_the_engine_starts_again() {
    let mut s = Setup::new().await;
    let mut host = s.host("desk").await;
    host.begin(1, "one", b"clip ").await;
    host.result(1).await;
    let (named, _) = host.clip(b"clip ").await;
    host.run(2, "crash", vec![named]).await;
    let (mut failed, mut empty) = (false, false);
    while !(failed && empty) {
        match host.message().await {
            Message::Error { id: Some(2), code, .. } => failed = code == "internal",
            Message::State(state) => empty = state.models.is_empty(),
            other => panic!("{other:?}"),
        }
    }
    soon("exit", s.exits.recv()).await.unwrap();
    s.start_engine().await;
    let state = host.new_state().await;
    assert_eq!(state.models.len(), 1);
    // The engine deletes its temporary files when it starts, the clip with them.
    host.begin(3, "three", b"clip ").await;
    assert_eq!(host.result(3).await.0, b"clip three");
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_from_another_network_makes_a_block_and_turned_off_nothing_of_it_is_left() {
    let mut s = Setup::idle(None).await;
    let tasks = || tokio::runtime::Handle::current().metrics().num_alive_tasks();
    let (at, meeting) = meeting::start().await;
    let before = tasks();
    s.meeting = Some(at.clone());
    s.listen(0);
    let known = |status: &Status| matches!(status, Status::Listening(_, Some(Standing::Known)));
    while !known(&s.status().await) {}

    let stream = soon("way", through::dial(&at, &s.code)).await.unwrap();
    let host = s.greeted(s.over(stream, &s.code).await.unwrap(), "desk").await;
    let mut host = Setup::informed(host).await;
    s.until(connected("desk")).await;
    host.begin(1, "one", b"clip ").await;
    assert_eq!(host.result(1).await.0, b"clip one");
    assert!(through::dial(&at, &Code::random()).await.is_err());

    s.receiver.apply(None);
    s.until(Status::Off).await;
    drop(host);
    soon("end of the tasks", async {
        while tasks() > before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!meeting.is_finished());
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_code_cuts_the_host_off() {
    let mut s = Setup::new().await;
    let mut host = s.host("desk").await;
    s.listen(0);
    s.hub.call("test.busy", json!({})).await.unwrap();
    assert!(matches!(host.message().await, Message::State(_)), "the same settings cut the host off");

    let old = std::mem::replace(&mut s.code, code::rotate(&s.cfg.data_dir).unwrap());
    s.listen(0);
    assert!(host.next().await.is_err(), "the host is still there");
    s.port = s.until_listening().await;
    assert!(s.stranger(&old).await.is_err());
    let _host = s.host("desk").await;
    s.receiver.apply(None);
    s.until(Status::Off).await;
    // An engine that another test starts right now has a copy of the closed socket until its program runs.
    soon("closed port", async { while TcpStream::connect(("127.0.0.1", s.port)).await.is_ok() {} }).await;
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_does_not_read_can_be_cut_off() {
    let mut s = Setup::new().await;
    let mut host = s.host("desk").await;
    // More than the systems of both sides take in before the host reads.
    host.begin(1, "one", &vec![7; 24 << 20]).await;
    s.until(working("desk")).await;
    // The refusals wait behind the result, and with them the receiver.
    let text = "x".repeat(500_000);
    let mut ids = 2..;
    while let Some(id) = ids.next()
        && tokio::time::timeout(Duration::from_secs(1), host.run(id, &text, vec![])).await.is_ok()
    {}
    s.receiver.apply(None);
    let off = tokio::time::timeout(Duration::from_secs(5), s.until(Status::Off)).await;
    assert!(off.is_ok(), "it waits for the host to read");
    s.until_no_files().await;
    drop(host);
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_version_is_told_ours() {
    let s = Setup::new().await;
    let mut host = s.stranger(&s.code).await.unwrap();
    host.say(&hello("desk", PROTOCOL + 1)).await;
    let Message::Error { id: None, code, message, .. } = host.message().await else { panic!("not refused") };
    assert_eq!((code.as_str(), message.as_str()), ("protocol", env!("CARGO_PKG_VERSION")));
    assert!(host.next().await.is_err());
    s.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_listens_in_either_mode_but_not_on_a_taken_port() {
    let mut s = Setup::idle(Some(7)).await;
    s.listen(0);
    s.until_listening().await;

    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    s.listen(port);
    s.until(Status::Failed(Failure::PortInUse(port))).await;
    drop(taken);
    // An engine that another test starts right now has a copy of the closed socket until its program runs.
    let free = async {
        loop {
            s.listen(port);
            if s.status().await != Status::Failed(Failure::PortInUse(port)) {
                break;
            }
        }
    };
    soon("free port", free).await;
    TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.end().await;
}
