//! The link against a receiver that does what a test tells it.

use super::*;
use crate::wire::{FileRef, Model};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(20);
const BIG: usize = 30 << 20;

async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
    timeout(WAIT, future).await.unwrap_or_else(|_| panic!("no {what}"))
}

struct Test {
    dir: tempfile::TempDir,
    far: TcpListener,
    code: Code,
    engine: UnboundedSender<Value>,
    answers: mpsc::Receiver<Value>,
    link: JoinHandle<()>,
}

impl Test {
    async fn new() -> Self {
        let far = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (engine, orders) = mpsc::unbounded_channel();
        let (out, answers) = mpsc::channel(MAX_ANSWERS);
        let code = Code::random();
        let port = far.local_addr().unwrap().port();
        let way = Way::Computer { place: Some(("127.0.0.1".into(), port)), code: code.clone(), meeting: None };
        let dir = tempfile::tempdir().unwrap();
        let link = tokio::spawn(serve(way, FullPath::full(dir.path()).unwrap(), orders, out));
        std::fs::create_dir(dir.path().join("far")).unwrap();
        std::fs::write(dir.path().join("clip.wav"), "clip").unwrap();
        Self { dir, far, code, engine, answers, link }
    }

    async fn connected() -> (Self, Far) {
        let mut test = Self::new().await;
        let far = test.accept().await;
        assert_eq!(test.said().await["connected"], true);
        (test, far)
    }

    fn path(&self, name: &str) -> FullPath {
        FullPath::full(self.dir.path().join(name)).unwrap()
    }

    async fn greeted(&self) -> Far {
        let (stream, _) = soon("connection", self.far.accept()).await.unwrap();
        let folder = Folder { path: self.path("far"), private: true, max_file: 1 << 30 };
        let (tx, mut rx) = channel::accept(stream, &self.code, folder).await.unwrap();
        let Incoming::Message(Message::Hello(hello)) = rx.recv().await.unwrap() else { panic!() };
        assert_eq!((hello.protocol, hello.app.as_str()), (crate::PROTOCOL, APP));
        Far { tx, rx }
    }

    async fn accept(&mut self) -> Far {
        let far = self.greeted().await;
        far.tx.send(&Message::Hello(hello(crate::PROTOCOL))).await.unwrap();
        far
    }

    async fn said(&mut self) -> Value {
        soon("answer", self.answers.recv()).await.expect("the link ended")
    }

    fn ask(&self, id: u64) {
        self.ask_with(id, json!({}));
    }

    fn ask_with(&self, id: u64, more: Value) {
        let mut order = json!({
            "id": id, "op": "synth", "backend": "chatterbox", "text": "Hi", "lang": "en", "commercial": true,
            "params": {"first": true}, "reference": self.path("clip.wav"), "out": self.path(&format!("{id}.wav")),
        });
        order.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        self.engine.send(order).unwrap();
    }

    fn cancel(&self, id: u64) {
        self.engine.send(json!({ "op": "cancel", "id": id })).unwrap();
    }

    async fn failed(&mut self, id: u64, code: &str) {
        let said = self.said().await;
        assert_eq!((&said["id"], &said["ok"], &said["code"]), (&json!(id), &json!(false), &json!(code)), "{said}");
        assert!(!self.path(&format!("{id}.wav")).exists());
    }

    fn leftovers(&self) -> usize {
        std::fs::read_dir(self.dir.path()).unwrap().filter(|e| part(&e.as_ref().unwrap().file_name())).count()
    }
}

fn part(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().ends_with(".part")
}

fn hello(protocol: u32) -> Hello {
    let models = vec![Model { id: "chatterbox".into(), status: "ready".into() }];
    let state = State { device: "RX 9070".into(), models, busy: false, converts: None };
    Hello {
        protocol,
        app: "9.9.9".into(),
        name: "Attic".into(),
        system: "linux".into(),
        state: Some(state),
        ..Hello::default()
    }
}

fn planner() -> Hello {
    Hello { ahead: 2, ..hello(crate::PROTOCOL) }
}

struct Far {
    tx: Sender,
    rx: Receiver,
}

impl Far {
    async fn next(&mut self) -> Incoming {
        soon("message", self.rx.recv()).await.unwrap()
    }

    async fn run(&mut self) -> (u64, Value, Vec<FileRef>) {
        match self.next().await {
            Incoming::Message(Message::Run { id, op, params, files }) if op == "synth" => (id, params, files),
            other => panic!("{other:?}"),
        }
    }

    async fn voice(&mut self) -> (Value, Vec<FileRef>) {
        match self.next().await {
            Incoming::Message(Message::Run { id: 1, op, params, files }) if op == "voice" => (params, files),
            other => panic!("{other:?}"),
        }
    }

    async fn need(&mut self, id: u64, files: &[&FileRef]) -> Vec<Vec<u8>> {
        let sha256 = files.iter().map(|f| f.sha256.clone()).collect();
        self.tx.send(&Message::Need { id, sha256 }).await.unwrap();
        let mut got = Vec::new();
        for want in files {
            let Incoming::File(file) = self.next().await else { panic!() };
            assert_eq!((&file.sha256, file.size), (&want.sha256, want.size));
            got.push(std::fs::read(file.file.path()).unwrap());
        }
        got
    }

    async fn give(&self, test: &Test, id: u64, wav: &[u8]) {
        let path = test.path("far/made.wav");
        path.write(wav).unwrap();
        let file = channel::hashed(&path).await.unwrap();
        let (sha256, size) = (file.sha256.clone(), file.size);
        self.tx.send_file(file).await.unwrap();
        let files = vec![FileRef { role: "out".into(), name: "out.wav".into(), sha256, size }];
        let result = json!({ "duration_s": 1.5, "elapsed_s": 0.5, "device": "RX 9070" });
        self.tx.send(&Message::Done { id, result, files }).await.unwrap();
    }

    async fn error(&self, id: Option<u64>, code: &str, message: &str) {
        let error = Message::Error { id, code: code.into(), message: message.into(), reason: None };
        self.tx.send(&error).await.unwrap();
    }
}

fn roles(files: &[FileRef]) -> Vec<(&str, &str)> {
    files.iter().map(|f| (f.role.as_str(), f.name.as_str())).collect()
}

#[tokio::test]
async fn a_block_is_made_and_a_voice_goes_over_once() {
    let mut test = Test::new().await;
    let mut far = test.accept().await;
    let state = json!({
        "event": "state", "connected": true, "name": "Attic", "app": "9.9.9", "system": "linux", "device": "RX 9070",
        "models": [{"id": "chatterbox", "status": "ready"}], "busy": false,
    });
    assert_eq!(test.said().await, state);

    test.path("timbre of Zoë.wav").write("timbre").unwrap();
    let timbre = json!({ "timbre": test.path("timbre of Zoë.wav") });
    test.ask_with(1, timbre.clone());
    let (id, params, files) = far.run().await;
    let sent = json!({
        "backend": "chatterbox", "text": "Hi", "lang": "en", "commercial": true, "params": {"first": true},
    });
    assert_eq!((id, params), (1, sent));
    assert_eq!(roles(&files), [("reference", "reference.wav"), ("timbre", "timbre.wav")]);
    assert_eq!(far.need(1, &[&files[0], &files[1]]).await, [b"clip".to_vec(), b"timbre".to_vec()]);
    far.give(&test, 1, b"first").await;
    let result = json!({ "path": test.path("1.wav"), "duration_s": 1.5, "elapsed_s": 0.5, "device": "RX 9070" });
    assert_eq!(test.said().await, json!({ "id": 1, "ok": true, "result": result }));
    assert_eq!(test.path("1.wav").read().unwrap(), b"first");

    test.ask_with(2, timbre);
    assert_eq!(far.run().await.2, files);
    far.give(&test, 2, b"second").await;
    assert_eq!(test.said().await["ok"], true);
    assert_eq!(test.path("2.wav").read().unwrap(), b"second");
    assert_eq!(test.leftovers(), 0);
}

#[tokio::test]
async fn a_voice_that_changed_on_disk_is_hashed_again() {
    let (mut test, mut far) = Test::connected().await;
    let mut hashes = std::collections::HashSet::new();
    for (id, clip) in [(1, "clip"), (2, "a new clip"), (3, "one more")] {
        test.path("clip.wav").write(clip).unwrap();
        test.ask(id);
        let files = far.run().await.2;
        assert_eq!(far.need(id, &[&files[0]]).await, [clip.as_bytes()]);
        assert!(hashes.insert(files[0].sha256.clone()));
        far.give(&test, id, b"wav").await;
        assert_eq!(test.said().await["ok"], true);
    }
}

#[tokio::test]
async fn a_transcript_goes_along_only_when_it_is_of_this_clip() {
    let (mut test, mut far) = Test::connected().await;
    let about = test.path("clip.wav").metadata().unwrap();
    let ns = about.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
    let good = json!({ "sig": [ns, 4], "text": "clip" }).to_string();
    let cases = [(good.as_str(), 2), (r#"{"sig":[1,4]}"#, 1), ("no json", 1), ("{}", 1)];
    for (id, (side, count)) in (1..).zip(cases) {
        test.path("clip.omnivoice.json").write(side).unwrap();
        test.ask(id);
        let files = far.run().await.2;
        assert_eq!(files.len(), count, "{side}");
        if count == 2 {
            assert_eq!(roles(&files)[1], ("prompt", "reference.omnivoice.json"));
            assert_eq!(far.need(id, &[&files[1]]).await, [side.as_bytes()]);
        }
        far.give(&test, id, b"wav").await;
        assert_eq!(test.said().await["ok"], true);
    }
}

#[tokio::test]
async fn a_state_that_changes_is_told() {
    let (mut test, far) = Test::connected().await;
    let state = State { device: "CPU".into(), models: vec![], busy: true, converts: None };
    far.tx.send(&Message::State(state)).await.unwrap();
    let said = test.said().await;
    assert_eq!((&said["name"], &said["device"], &said["busy"]), (&json!("Attic"), &json!("CPU"), &json!(true)));
}

#[tokio::test]
async fn a_state_is_told_only_when_it_differs() {
    let (mut test, far) = Test::connected().await;
    let same = hello(crate::PROTOCOL).state.unwrap();
    for state in [same.clone(), same.clone(), State { busy: true, ..same.clone() }, same] {
        far.tx.send(&Message::State(state)).await.unwrap();
    }
    assert_eq!(test.said().await["busy"], true);
    assert_eq!(test.said().await["busy"], false);
}

#[tokio::test]
async fn states_wait_while_the_engine_does_not_read() {
    let (mut test, far) = Test::connected().await;
    for n in 0..500 {
        let state = State { device: n.to_string(), models: vec![], busy: false, converts: None };
        far.tx.send(&Message::State(state)).await.unwrap();
    }
    soon("states", async {
        while test.answers.len() < 64 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(test.answers.len(), 64);
    for n in 0..500 {
        assert_eq!(test.said().await["device"], n.to_string());
    }
}

#[tokio::test]
async fn the_words_of_a_receiver_are_cleaned_and_cut() {
    let long = format!("\n\u{1b}[2J{}", "a".repeat(500));
    let cut = format!("[2J{}", "a".repeat(61));
    let mut test = Test::new().await;
    let mut far = test.greeted().await;
    let models = vec![Model { id: long.clone(), status: long.clone() }; 500];
    let state = State { device: long.clone(), models, busy: false, converts: None };
    let hello = Hello {
        protocol: crate::PROTOCOL,
        app: long.clone(),
        name: long.clone(),
        system: long.clone(),
        state: Some(state),
        ..Hello::default()
    };
    far.tx.send(&Message::Hello(hello)).await.unwrap();
    let said = test.said().await;
    for key in ["name", "app", "system", "device"] {
        assert_eq!(said[key], cut, "{key}");
    }
    assert_eq!(said["models"].as_array().unwrap().len(), 32);
    assert_eq!(said["models"][31], json!({ "id": cut, "status": cut }));

    test.ask(1);
    far.run().await;
    let error = Message::Error { id: Some(1), code: long.clone(), message: long.clone(), reason: Some(long.clone()) };
    far.tx.send(&error).await.unwrap();
    let said = test.said().await;
    assert_eq!((&said["code"], &said["reason"]), (&json!(cut), &json!(cut)));
    assert_eq!(said["error"].as_str().unwrap().len(), 300);

    drop(far);
    assert_eq!(test.said().await["reason"], "lost");
    test.greeted().await.error(None, "busy", &long).await;
    assert_eq!(test.said().await["by"], cut);
}

#[tokio::test]
async fn only_the_link_says_that_a_receiver_is_gone() {
    let (mut test, mut far) = Test::connected().await;
    test.ask(1);
    far.run().await;
    far.error(Some(1), "lost", "lost").await;
    test.failed(1, "internal").await;
}

#[tokio::test]
async fn why_it_is_not_connected_is_told_once_and_it_comes_back_by_itself() {
    let mut test = Test::new().await;
    let right = std::mem::replace(&mut test.code, Code::random());
    for _ in 0..2 {
        let (stream, _) = soon("connection", test.far.accept()).await.unwrap();
        let folder = Folder { path: test.path("far"), private: true, max_file: 0 };
        assert!(matches!(channel::accept(stream, &test.code, folder).await, Err(Fault::Refused)));
    }
    assert_eq!(test.said().await, json!({ "event": "state", "connected": false, "reason": "refused" }));
    test.ask(1);
    test.failed(1, "lost").await;

    test.code = right;
    test.greeted().await.error(None, "busy", "Anna").await;
    assert_eq!(test.said().await, json!({ "event": "state", "connected": false, "reason": "busy", "by": "Anna" }));
    drop(test.accept().await);
    assert_eq!(test.said().await["connected"], true);
    assert_eq!(test.said().await, json!({ "event": "state", "connected": false, "reason": "lost" }));
    test.greeted().await.error(None, "protocol", "9.9.9").await;
    let old = json!({ "event": "state", "connected": false, "reason": "protocol", "app": "9.9.9" });
    assert_eq!(test.said().await, old);
    test.greeted().await.tx.send(&Message::Hello(hello(crate::PROTOCOL + 1))).await.unwrap();
    let _far = test.accept().await;
    assert_eq!(test.said().await["connected"], true);
}

#[tokio::test]
async fn a_computer_where_no_mimvox_listens_is_told_from_one_that_is_off() {
    let mut test = Test::new().await;
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (_engine, orders) = mpsc::unbounded_channel();
    let (out, answers) = mpsc::channel(MAX_ANSWERS);
    let way = Way::Computer { place: Some(("127.0.0.1".into(), port)), code: Code::random(), meeting: None };
    let link = tokio::spawn(serve(way, test.path("far"), orders, out));
    test.answers = answers;
    assert_eq!(test.said().await, json!({ "event": "state", "connected": false, "reason": "closed" }));
    link.abort();
    assert_eq!(reach::dial("nobody.invalid", port, false).await.err(), Some("unreachable"));
}

#[tokio::test]
async fn a_connection_cut_while_a_voice_goes_over_loses_the_block_once() {
    let (mut test, mut far) = Test::connected().await;
    test.path("clip.wav").write(vec![1; BIG]).unwrap();
    test.ask(1);
    test.ask(2);
    let files = far.run().await.2;
    far.tx.send(&Message::Need { id: 1, sha256: vec![files[0].sha256.clone()] }).await.unwrap();
    let _ = timeout(Duration::from_millis(5), far.rx.recv()).await;
    drop(far);
    test.failed(1, "lost").await;
    test.failed(2, "lost").await;
    assert_eq!(test.said().await["reason"], "lost");

    let mut far = test.accept().await;
    assert_eq!(test.said().await["connected"], true);
    test.ask(3);
    assert_eq!(far.run().await.0, 3, "a lost block is not sent again");
}

#[tokio::test]
async fn a_connection_cut_in_a_result_leaves_no_file() {
    let (mut test, mut far) = Test::connected().await;
    test.ask(1);
    far.run().await;
    let made = test.path("far/made.wav");
    made.write(vec![7; BIG]).unwrap();
    let file = channel::hashed(&made).await.unwrap();
    let tx = far.tx.clone();
    let sending = tokio::spawn(async move { tx.send_file(file).await });
    soon("part of the file", async {
        while test.leftovers() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    drop(far);
    assert!(sending.await.unwrap().is_err());
    test.failed(1, "lost").await;
    assert_eq!(test.said().await["reason"], "lost");
    assert_eq!(test.leftovers(), 0);
}

#[tokio::test]
async fn a_cancel_is_answered_at_once_and_the_next_block_waits_for_the_slot() {
    let (mut test, mut far) = Test::connected().await;
    test.ask(1);
    let files = far.run().await.2;
    test.cancel(1);
    test.failed(1, "cancelled").await;
    test.ask(2);
    test.ask(3);
    test.cancel(3);
    test.failed(3, "cancelled").await;
    assert!(matches!(far.next().await, Incoming::Message(Message::Cancel { id: 1 })));
    far.tx.send(&Message::Need { id: 1, sha256: vec![files[0].sha256.clone()] }).await.unwrap();
    far.give(&test, 1, b"too late").await;
    let (id, _, files) = far.run().await;
    assert_eq!(id, 2);
    far.need(2, &[&files[0]]).await;
    test.cancel(2);
    test.failed(2, "cancelled").await;
    test.cancel(2);
    test.ask(4);
    assert!(matches!(far.next().await, Incoming::Message(Message::Cancel { id: 2 })));
    far.error(Some(2), "cancelled", "").await;
    assert_eq!(far.run().await.0, 4);
    far.give(&test, 4, b"wav").await;
    let said = test.said().await;
    assert_eq!((&said["id"], &said["ok"]), (&json!(4), &json!(true)));
    assert!(!test.path("1.wav").exists());
    assert_eq!(test.leftovers(), 0);
}

#[tokio::test]
async fn a_receiver_that_takes_blocks_ahead_gets_them_at_once() {
    let mut test = Test::new().await;
    let mut far = test.greeted().await;
    far.tx.send(&Message::Hello(planner())).await.unwrap();
    assert_eq!(test.said().await["ahead"], 2);
    for id in 1..=4 {
        test.ask(id);
    }
    for id in 1..=3 {
        assert_eq!(far.run().await.0, id);
    }
    test.cancel(2);
    test.failed(2, "cancelled").await;
    assert!(matches!(far.next().await, Incoming::Message(Message::Cancel { id: 2 })));
    assert_eq!(far.run().await.0, 4);
    far.error(Some(2), "cancelled", "").await;
    for id in [3, 1, 4] {
        far.give(&test, id, format!("wav {id}").as_bytes()).await;
        let said = test.said().await;
        assert_eq!((&said["id"], &said["ok"]), (&json!(id), &json!(true)));
        assert_eq!(test.path(&format!("{id}.wav")).read().unwrap(), format!("wav {id}").as_bytes());
    }
    assert_eq!(test.leftovers(), 0);
}

#[tokio::test]
async fn blocks_handed_over_outlast_a_break() {
    let mut test = Test::new().await;
    let mut far = test.greeted().await;
    far.tx.send(&Message::Hello(planner())).await.unwrap();
    assert_eq!(test.said().await["connected"], true);
    for id in 1..=3 {
        test.ask(id);
        far.run().await;
    }
    drop(far);
    assert_eq!(test.said().await["reason"], "lost");
    test.cancel(2);
    test.failed(2, "cancelled").await;

    let mut far = test.greeted().await;
    far.tx.send(&Message::Hello(planner())).await.unwrap();
    assert_eq!(test.said().await["connected"], true);
    assert!(matches!(far.next().await, Incoming::Message(Message::Cancel { id: 2 })));
    for id in [1, 3] {
        assert_eq!(far.run().await.0, id);
        far.give(&test, id, b"wav").await;
        let said = test.said().await;
        assert_eq!((&said["id"], &said["ok"]), (&json!(id), &json!(true)));
    }
}

#[tokio::test]
async fn a_trained_voice_goes_over_in_parts_and_only_what_is_missing_after_a_break() {
    let mut test = Test::new().await;
    let mut far = test.greeted().await;
    far.tx.send(&Message::Hello(planner())).await.unwrap();
    assert_eq!(test.said().await["connected"], true);
    let bytes: Vec<u8> = (0..9 << 20).map(|n| (n >> 20) as u8).collect();
    test.path("anna.voice").write(&bytes).unwrap();
    test.engine.send(json!({ "op": "voice", "id": 1, "path": test.path("anna.voice") })).unwrap();
    let (params, parts) = far.voice().await;
    assert_eq!(params["size"], 9 << 20);
    assert_eq!(
        parts.iter().map(|p| (p.name.as_str(), p.size >> 20)).collect::<Vec<_>>(),
        [("0", 4), ("1", 4), ("2", 1)]
    );
    assert!(far.need(1, &[&parts[1]]).await == [&bytes[4 << 20..8 << 20]]);
    drop(far);
    assert_eq!(test.said().await["reason"], "lost");

    let mut far = test.greeted().await;
    far.tx.send(&Message::Hello(planner())).await.unwrap();
    assert_eq!(test.said().await["connected"], true);
    assert_eq!(far.voice().await, (params.clone(), parts.clone()));
    test.ask_with(2, json!({ "convert": { "voice": params["sha256"], "index_rate": 0.3, "pitch": 0 } }));
    assert_eq!(far.run().await.1["convert"]["voice"], params["sha256"]);
    assert!(far.need(1, &[&parts[2], &parts[0]]).await == [&bytes[8 << 20..], &bytes[..4 << 20]]);
    far.tx.send(&Message::Done { id: 1, result: Value::Null, files: vec![] }).await.unwrap();
    assert_eq!(test.said().await, json!({ "id": 1, "ok": true, "result": { "sha256": params["sha256"] } }));

    test.engine.send(json!({ "op": "forget", "id": 3 })).unwrap();
    let Incoming::Message(Message::Run { id: 3, op, .. }) = far.next().await else { panic!() };
    assert_eq!(op, "forget");
    far.tx.send(&Message::Done { id: 3, result: Value::Null, files: vec![] }).await.unwrap();
    assert_eq!(test.said().await["ok"], true);
}

#[tokio::test]
async fn a_trained_voice_that_is_cancelled_is_not_sent_on() {
    let (mut test, mut far) = Test::connected().await;
    test.path("anna.voice").write(vec![5; 9 << 20]).unwrap();
    test.engine.send(json!({ "op": "voice", "id": 1, "path": test.path("anna.voice") })).unwrap();
    let parts = far.voice().await.1;
    test.cancel(1);
    test.failed(1, "cancelled").await;
    assert!(matches!(far.next().await, Incoming::Message(Message::Cancel { id: 1 })));
    far.tx.send(&Message::Need { id: 1, sha256: vec![parts[2].sha256.clone()] }).await.unwrap();
    test.ask(2);
    assert_eq!(far.run().await.0, 2);
    far.give(&test, 2, b"wav").await;
    assert_eq!(test.said().await["ok"], true);
    test.engine.send(json!({ "op": "voice", "id": 3, "path": test.path("gone.voice") })).unwrap();
    test.failed(3, "not_found").await;
}

#[tokio::test]
async fn what_fails_on_one_side_fails_only_the_block() {
    let (mut test, mut far) = Test::connected().await;
    test.ask(1);
    far.run().await;
    far.error(Some(1), "no_memory", "Not enough memory").await;
    let said = test.said().await;
    assert_eq!((&said["code"], &said["error"]), (&json!("no_memory"), &json!("Not enough memory")));

    test.ask_with(2, json!({ "reference": test.path("gone.wav") }));
    test.failed(2, "not_found").await;

    test.ask_with(3, json!({ "out": test.path("gone/3.wav") }));
    far.run().await;
    far.give(&test, 3, b"wav").await;
    test.failed(3, "internal").await;

    test.ask(4);
    far.run().await;
    far.give(&test, 4, b"wav").await;
    assert_eq!(test.said().await["ok"], true);
}

#[tokio::test]
async fn a_result_that_is_not_the_one_announced_is_not_used() {
    let (mut test, mut far) = Test::connected().await;
    test.ask(1);
    far.run().await;
    far.tx.send(&Message::Done { id: 1, result: json!({}), files: vec![] }).await.unwrap();
    test.failed(1, "lost").await;
    assert_eq!(test.said().await["reason"], "lost");
}

#[test]
fn of_two_ways_that_failed_the_one_that_helps_is_said() {
    for (port, around, said) in [
        (reach::SILENT, NO_WAY, NO_WAY),
        ("closed", NO_WAY, NO_WAY),
        (reach::SILENT, NO_SERVER, NO_SERVER),
        (reach::UNREACHABLE, NO_SERVER, reach::UNREACHABLE),
        ("firewall", reach::UNREACHABLE, "firewall"),
        ("refused", "lost", "refused"),
    ] {
        assert_eq!(worst(why(port), why(around)).reason, said, "{port}, {around}");
    }
}

#[tokio::test]
async fn it_ends_with_the_engine() {
    let (test, mut far) = Test::connected().await;
    test.engine.send(json!({ "op": "quit" })).unwrap();
    soon("end", test.link).await.unwrap();
    assert!(matches!(far.next().await, Incoming::Message(Message::Bye)));
    assert!(soon("end", far.rx.recv()).await.is_err());

    let test = Test::new().await;
    drop(test.engine);
    soon("end", test.link).await.unwrap();
}
