//! Runs the program against a server and an object store in this process, on the engine in tests/fake_engine_src.

mod common;

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::body::{Body, HttpBody};
use axum::extract::{Path as Named, State as Shared};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::python;
use mimvox_licence::cloud::{Delivered, End, FileIn, Kind, Link, Recipe, Report, VoiceIn, Work, text_units};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpSocket;
use tokio::runtime::Runtime;

const RUN_IN: Duration = Duration::from_secs(60);
const TOKEN: &str = "0123456789abcdef";
const SIGNATURE: &str = "X-Amz-Signature=5ec5e7";
const TEXT: &str = "A secret sentence.";

#[derive(Default)]
struct Cloud {
    work: Option<Work>,
    /// What the object store holds, by `in/<name>` and `out/<name>`.
    objects: HashMap<String, Vec<u8>>,
    gets: Vec<String>,
    puts: Vec<String>,
    reports: Vec<Report>,
    store: String,
    /// The statuses of the next uploads; then 200.
    put_answers: VecDeque<u16>,
    /// The request that is answered 410: `link`, `report` (any), `delivered` or `last`.
    gone: Option<&'static str>,
    refuse_reports: bool,
    /// How many reports of a delivered file are answered 500 first.
    refuse_delivered: usize,
    /// Every request to the server is answered with this.
    refusal: Option<u16>,
    /// Every request for an upload link is answered with this.
    link_refusal: Option<u16>,
    links: usize,
    asked: usize,
    /// How long a voice takes to arrive.
    slow_voice: Duration,
    /// The input that is not given, and the answer instead.
    get_refusal: Option<(String, u16)>,
    /// The server is stopped when this file is uploaded.
    stop_server_at: Option<&'static str>,
    /// The server ends at the next request for a link and refuses connections for this long.
    restart_at_link: Option<Duration>,
    /// A request for a link is not answered.
    silent_at_link: bool,
    /// The bytes the store takes in a second, when it is slow.
    slow_store: Option<u32>,
    /// How many of the next uploads the store takes and never answers.
    stalls: usize,
    server: Option<Runtime>,
    port: u16,
}

impl Cloud {
    fn link(&self, folder: &str, name: &str) -> Link {
        Link { name: name.into(), url: format!("{}/{folder}/{name}?{SIGNATURE}", self.store) }
    }

    fn answer(&mut self, request: &str) -> StatusCode {
        self.asked += 1;
        if let Some(status) = self.refusal {
            return StatusCode::from_u16(status).unwrap();
        }
        if self.gone == Some(request) { StatusCode::GONE } else { StatusCode::OK }
    }
}

type Held = Arc<Mutex<Cloud>>;

async fn work(Shared(cloud): Shared<Held>, Named(token): Named<String>) -> (StatusCode, Json<Work>) {
    assert_eq!(token, TOKEN);
    let mut cloud = cloud.lock().unwrap();
    (cloud.answer("work"), Json(cloud.work.clone().unwrap()))
}

async fn link(Shared(held): Shared<Held>, Json(file): Json<FileIn>) -> (StatusCode, Json<Link>) {
    let restarts = held.lock().unwrap().restart_at_link.take();
    if let Some(away) = restarts {
        let cloud = held.clone();
        std::thread::spawn(move || restart(&cloud, away));
        std::future::pending::<()>().await;
    }
    if held.lock().unwrap().silent_at_link {
        std::future::pending::<()>().await;
    }
    let mut cloud = held.lock().unwrap();
    cloud.links += 1;
    if let Some(status) = cloud.link_refusal {
        return (StatusCode::from_u16(status).unwrap(), Json(cloud.link("out", &file.name)));
    }
    (cloud.answer("link"), Json(cloud.link("out", &file.name)))
}

async fn report(Shared(cloud): Shared<Held>, Json(report): Json<Report>) -> (StatusCode, Json<Value>) {
    let mut cloud = cloud.lock().unwrap();
    let refused = !report.delivered.is_empty() && cloud.refuse_delivered > 0;
    let kind = match &report {
        Report { end: Some(_), .. } if cloud.gone == Some("last") => "last",
        Report { delivered, .. } if !delivered.is_empty() && cloud.gone == Some("delivered") => "delivered",
        _ => "report",
    };
    cloud.refuse_delivered -= usize::from(refused);
    cloud.reports.push(report);
    let status = if cloud.refuse_reports || refused { StatusCode::INTERNAL_SERVER_ERROR } else { cloud.answer(kind) };
    (status, Json(json!({})))
}

async fn object(Shared(cloud): Shared<Held>, Named(key): Named<String>) -> Result<Vec<u8>, StatusCode> {
    let (object, wait) = {
        let mut cloud = cloud.lock().unwrap();
        cloud.gets.push(key.clone());
        if let Some((_, status)) = cloud.get_refusal.as_ref().filter(|(refused, _)| *refused == key) {
            return Err(StatusCode::from_u16(*status).unwrap());
        }
        let wait = if key.ends_with(".mimvoice") { cloud.slow_voice } else { Duration::ZERO };
        (cloud.objects.get(&key).cloned(), wait)
    };
    tokio::time::sleep(wait).await;
    object.ok_or(StatusCode::NOT_FOUND)
}

async fn put(
    Shared(cloud): Shared<Held>,
    Named(key): Named<String>,
    headers: HeaderMap,
    mut body: Body,
) -> Result<(), StatusCode> {
    let (rate, stalls) = {
        let mut cloud = cloud.lock().unwrap();
        cloud.puts.push(key.clone());
        let stalls = cloud.stalls > 0;
        cloud.stalls -= usize::from(stalls);
        (cloud.slow_store, stalls)
    };
    if stalls {
        std::future::pending::<()>().await;
    }
    let mut taken = Vec::new();
    while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let data = frame.map_err(|_| StatusCode::BAD_REQUEST)?.into_data().unwrap();
        taken.extend_from_slice(&data);
        if let Some(rate) = rate {
            tokio::time::sleep(Duration::from_secs(1) * data.len() as u32 / rate).await;
        }
    }
    assert_eq!(headers["content-length"], taken.len().to_string());
    let stopped = {
        let mut cloud = cloud.lock().unwrap();
        if let Some(status) = cloud.put_answers.pop_front() {
            return Err(StatusCode::from_u16(status).unwrap());
        }
        let stopped = cloud.stop_server_at.filter(|name| key.ends_with(name)).and_then(|_| cloud.server.take());
        cloud.objects.insert(key, taken);
        stopped
    };
    if let Some(server) = stopped {
        tokio::task::spawn_blocking(|| server.shutdown_timeout(Duration::from_secs(10))).await.unwrap();
    }
    Ok(())
}

/// Serves the routes until the runtime is dropped.
fn serve(routes: Router, port: u16) -> (Runtime, SocketAddr) {
    let runtime = Runtime::new().unwrap();
    let listener = runtime.block_on(async {
        let socket = TcpSocket::new_v4().unwrap();
        // Restarts at once on the same port, which only Unix must be told.
        socket.set_reuseaddr(cfg!(unix)).unwrap();
        // A larger one would take a test's whole file at once.
        socket.set_recv_buffer_size(64 << 10).unwrap();
        socket.bind(([127, 0, 0, 1], port).into()).unwrap();
        socket.listen(64).unwrap()
    });
    let address = listener.local_addr().unwrap();
    runtime.spawn(async move { axum::serve(listener, routes).await });
    (runtime, address)
}

fn server(cloud: &Held) -> Router {
    Router::new()
        .route("/v1/work/{token}", get(work))
        .route("/v1/work/{token}/link", post(link))
        .route("/v1/work/{token}/report", post(report))
        .with_state(cloud.clone())
}

fn restart(cloud: &Held, away: Duration) {
    let (old, port) = {
        let mut cloud = cloud.lock().unwrap();
        (cloud.server.take().unwrap(), cloud.port)
    };
    old.shutdown_timeout(Duration::from_secs(10));
    std::thread::sleep(away);
    let (new, _) = serve(server(cloud), port);
    cloud.lock().unwrap().server = Some(new);
}

struct Setup {
    dir: tempfile::TempDir,
    cloud: Held,
    address: String,
    /// What the program counts as one second of a wait.
    second_ms: Option<u32>,
    panics: bool,
    /// Bytes of the largest file the program hands over.
    max_file: Option<u64>,
    /// The longest hand-over after the deadline, in seconds as the program counts them.
    hand_over: Option<u32>,
    _store: Runtime,
}

struct Ended {
    code: Option<i32>,
    printed: String,
}

impl Setup {
    fn new(texts: &[&str]) -> Self {
        let recipe = Recipe {
            kind: Kind::Speak,
            params: json!({ "voice_id": "mine", "model": "zonos", "output_format": "wav" }),
            voices: vec![VoiceIn { id: "mine".into(), file: "voice-0.mimvoice".into() }],
            texts: texts.iter().map(|text| (*text).to_owned()).collect(),
            chapters: vec![],
            media: None,
            dataset: vec![],
        };
        let cloud = Held::default();
        let (server, address) = serve(server(&cloud), 0);
        let (runtime, store) = serve(Router::new().route("/{*key}", get(object).put(put)).with_state(cloud.clone()), 0);
        {
            let mut cloud = cloud.lock().unwrap();
            cloud.store = format!("http://{store}");
            cloud.port = address.port();
            cloud.server = Some(server);
            cloud.objects.insert("in/voice-0.mimvoice".into(), b"voice".to_vec());
            let units = text_units(&recipe).unwrap();
            cloud.work = Some(Work {
                job: "job".into(),
                part: 0,
                kind: Kind::Speak,
                model: "zonos".into(),
                number: 427_193,
                language: "uk".into(),
                indexes: (0..texts.len() as u32).collect(),
                units,
                inputs: ["recipe.json", "voice-0.mimvoice"].iter().map(|name| cloud.link("in", name)).collect(),
                deadline_s: 600,
            });
        }
        let setup = Self {
            dir: tempfile::tempdir().unwrap(),
            cloud,
            address: format!("http://{address}"),
            second_ms: Some(10),
            panics: false,
            max_file: None,
            hand_over: None,
            _store: runtime,
        };
        setup.send(&recipe);
        fs::create_dir(setup.dir.path().join("notes")).unwrap();
        let python = python().display().to_string().replace('\\', "/");
        fs::write(setup.dir.path().join("runtime.toml"), format!("[python]\nengine = \"{python}\"\n")).unwrap();
        setup
    }

    fn send(&self, recipe: &Recipe) {
        self.cloud().objects.insert("in/recipe.json".into(), serde_json::to_vec(recipe).unwrap());
    }

    fn cloud(&self) -> MutexGuard<'_, Cloud> {
        self.cloud.lock().unwrap()
    }

    fn work(&self, change: impl FnOnce(&mut Work)) {
        change(self.cloud().work.as_mut().unwrap());
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("work").join("data")
    }

    fn note(&self, name: &str) -> PathBuf {
        self.dir.path().join("notes").join(name)
    }

    fn assert_left_nothing(&self) {
        for folder in ["data", "in"] {
            let left: Vec<_> = fs::read_dir(self.dir.path().join("work").join(folder)).unwrap().collect();
            assert!(left.is_empty(), "{left:?}");
        }
    }

    fn assert_engine_ended(&self) {
        let beat = || fs::read_to_string(self.note("alive")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let last = beat();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(beat(), last, "the engine still runs");
    }

    fn run(&self) -> Ended {
        let printed = self.dir.path().join("printed.txt");
        let out = File::create(&printed).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mimvox-worker"));
        command
            .arg(format!("{}/v1/work/{TOKEN}", self.address))
            .env("MIMVOX_RUNTIME", self.dir.path().join("runtime.toml"))
            .env("MIMVOX_ENGINE_SRC", Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fake_engine_src"))
            .env("MIMVOX_WORK_DIR", self.dir.path().join("work"))
            .env("FAKE_ENGINE_NOTES", self.dir.path().join("notes"))
            .env_remove("MIMVOX_WORKER_SECOND_MS")
            .env_remove("MIMVOX_WORKER_PANIC")
            .env_remove("MIMVOX_WORKER_MAX_FILE")
            .env_remove("MIMVOX_WORKER_HAND_OVER")
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out);
        if let Some(ms) = self.second_ms {
            command.env("MIMVOX_WORKER_SECOND_MS", ms.to_string());
        }
        if let Some(bytes) = self.max_file {
            command.env("MIMVOX_WORKER_MAX_FILE", bytes.to_string());
        }
        if let Some(seconds) = self.hand_over {
            command.env("MIMVOX_WORKER_HAND_OVER", seconds.to_string());
        }
        if self.panics {
            command.env("MIMVOX_WORKER_PANIC", "1");
        }
        let mut worker = command.spawn().unwrap();
        let started = Instant::now();
        let status = loop {
            if let Some(status) = worker.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > RUN_IN {
                worker.kill().unwrap();
                worker.wait().unwrap();
                panic!("the worker did not end: {}", fs::read_to_string(&printed).unwrap());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        Ended { code: status.code(), printed: fs::read_to_string(&printed).unwrap() }
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        let text = fs::read_to_string(self.note("requests.jsonl")).unwrap();
        let requests = text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
        requests.filter(|r| r["method"] == method).map(|r| r["params"].clone()).collect()
    }

    fn end(&self) -> End {
        self.cloud().reports.last().unwrap().end.clone().expect("a last report")
    }

    /// The code and the message of the last report.
    fn failure(&self) -> (String, String) {
        match self.end() {
            End::Failed { code, message } => (code, message),
            done => panic!("{done:?}"),
        }
    }

    fn assert_keeps_secrets(&self, text: &str) {
        let store = self.cloud().store.clone();
        for secret in ["X-Amz-", "5ec5e7", TOKEN, TEXT, "voice-0", &store, "127.0.0.1", "Secret", "secret", "MVX-"] {
            assert!(!text.contains(secret), "{secret} is in {text}");
        }
    }
}

#[test]
fn a_part_is_fetched_made_uploaded_and_reported_done() {
    let setup = Setup::new(&[TEXT]);
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    let cloud = setup.cloud();
    let delivered: Vec<Delivered> = cloud.reports.iter().flat_map(|r| r.delivered.clone()).collect();
    let expected = [("out-0000.wav", None), ("out-0000.result.json", Some(0))].map(|(name, index)| {
        let object = &cloud.objects[&format!("out/{name}")];
        let sha256 = Sha256::digest(object).iter().map(|b| format!("{b:02x}")).collect();
        Delivered { name: name.into(), bytes: object.len() as u64, sha256, index }
    });
    assert_eq!(delivered, expected);
    let last = cloud.reports.last().unwrap();
    assert_eq!(last.pct, 1.0);
    assert!(matches!(last.end, Some(End::Done { work_s, audio_s: 0.5 }) if work_s > 0.0), "{last:?}");
    assert_eq!(cloud.reports.iter().filter(|r| r.end.is_some()).count(), 1);
}

#[test]
fn inputs_land_under_their_names() {
    let setup = Setup::new(&[TEXT]);
    setup.run();
    let bundle = setup.requests("voices.import")[0]["bundle"].as_str().unwrap().to_owned();
    assert!(Path::new(&bundle).ends_with("in/voice-0.mimvoice"), "{bundle}");
    let argv = fs::read_to_string(setup.note("argv.txt")).unwrap();
    assert!(argv.contains("--commercial 427193"), "{argv}");
}

#[test]
fn progress_is_reported_at_most_every_fifteen_seconds() {
    let mut setup = Setup::new(&["One.", "Two.", "Three."]);
    setup.second_ms = None;
    assert_eq!(setup.run().code, Some(0));
    let cloud = setup.cloud();
    assert_eq!(cloud.reports.iter().filter(|r| r.delivered.is_empty() && r.end.is_none()).count(), 1);
}

#[test]
fn a_recipe_of_another_size_is_reported_before_any_engine_runs() {
    let setup = Setup::new(&[TEXT]);
    setup.work(|work| work.units = vec![1]);
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(setup.failure().0, "mismatch");
    assert_eq!(setup.cloud().reports.last().unwrap().pct, 0.0);
    assert!(!setup.note("argv.txt").exists());
}

#[test]
fn a_recipe_that_was_not_paid_for_is_refused_before_anything_else_is_fetched() {
    let changes: [fn(&mut Work); 2] = [|work| work.model = "voxcpm".into(), |work| work.kind = Kind::Book];
    for change in changes {
        let setup = Setup::new(&[TEXT]);
        setup.work(change);
        assert_eq!(setup.run().code, Some(0));
        assert_eq!(setup.failure().0, "mismatch");
        assert_eq!(setup.cloud().gets, ["in/recipe.json"]);
        assert!(!setup.note("argv.txt").exists());
    }
}

#[test]
fn the_downloads_count_against_the_engines_deadline() {
    let mut setup = Setup::new(&["SILENT"]);
    // The watchdog comes 3 s after the deadline; the voice alone takes longer than that.
    setup.second_ms = Some(50);
    setup.cloud().slow_voice = Duration::from_secs(4);
    setup.work(|work| work.deadline_s = 5);
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(0), "timeout"));
    assert!(!ended.printed.contains("the worker is stuck"), "{}", ended.printed);
}

#[test]
fn an_input_that_was_never_sent_is_reported_before_any_engine_runs() {
    for name in ["voice-0.mimvoice", "recipe.json"] {
        for (status, sent) in [(404, "missing_input"), (403, "internal")] {
            let setup = Setup::new(&[TEXT]);
            let key = format!("in/{name}");
            setup.cloud().get_refusal = Some((key.clone(), status));
            let ended = setup.run();
            assert_eq!(ended.code, Some(0));
            let (code, message) = setup.failure();
            assert_eq!(code, sent, "{name} {status}");
            assert_eq!(setup.cloud().gets.iter().filter(|got| **got == key).count(), 1, "{name} {status}");
            assert!(!setup.note("argv.txt").exists());
            setup.assert_keeps_secrets(&message);
            setup.assert_keeps_secrets(&ended.printed);
        }
    }
}

#[test]
fn a_folder_that_cannot_be_emptied_does_not_keep_the_other_ones_files() {
    let setup = Setup::new(&[TEXT]);
    let work = setup.dir.path().join("work");
    fs::create_dir_all(work.join("in")).unwrap();
    fs::write(work.join("in").join("voice-0.mimvoice"), b"voice").unwrap();
    // A file where the folder has to be.
    fs::write(work.join("data"), b"").unwrap();
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(3), "internal"));
    // The program may end between the removal of the folder and its return.
    assert_eq!(fs::read_dir(work.join("in")).map_or(0, Iterator::count), 0);
}

#[test]
fn a_recipe_that_cannot_be_read_is_reported() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().objects.insert("in/recipe.json".into(), format!("{{\"kind\": \"{TEXT}\"}}").into_bytes());
    let ended = setup.run();
    let (code, message) = setup.failure();
    assert_eq!((ended.code, code.as_str()), (Some(0), "bad_request"));
    setup.assert_keeps_secrets(&message);
    setup.assert_keeps_secrets(&ended.printed);
}

#[test]
fn an_engine_that_dies_is_reported() {
    let setup = Setup::new(&["DIE"]);
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(setup.failure().0, "internal");
}

#[test]
fn gone_stops_the_worker_quietly() {
    for request in ["report", "link"] {
        let setup = Setup::new(&["One.", "Two."]);
        setup.cloud().gone = Some(request);
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{request}: {}", ended.printed);
        let cloud = setup.cloud();
        assert!(cloud.puts.is_empty(), "{request}: {:?}", cloud.puts);
        assert_eq!(cloud.reports.len(), 1, "{request}: {:?}", cloud.reports);
        assert_eq!(cloud.reports[0].end, None);
    }
}

#[test]
fn a_report_of_a_file_that_is_answered_gone_stops_the_worker_quietly() {
    let setup = Setup::new(&["One.", "Two."]);
    setup.cloud().gone = Some("delivered");
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    let cloud = setup.cloud();
    assert_eq!(cloud.puts, ["out/out-0000.wav"]);
    assert_eq!(cloud.reports.iter().filter(|r| !r.delivered.is_empty()).count(), 1);
    assert!(cloud.reports.iter().all(|r| r.end.is_none()));
}

#[test]
fn a_last_report_that_is_answered_gone_is_not_sent_again() {
    for text in [TEXT, "FAIL no_memory"] {
        let setup = Setup::new(&[text]);
        setup.cloud().gone = Some("last");
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{}", ended.printed);
        assert_eq!(setup.cloud().reports.iter().filter(|r| r.end.is_some()).count(), 1);
    }
}

#[test]
fn a_voices_index_is_copied_only_into_the_data_folder() {
    let setup = Setup::new(&[TEXT]);
    assert_eq!(setup.run().code, Some(0));
    let folder = PathBuf::from(fs::read_to_string(setup.note("index_dir.txt")).unwrap());
    assert!(folder.starts_with(setup.data()) && folder != setup.data(), "{}", folder.display());
}

#[test]
fn the_engine_is_told_to_download_nothing() {
    let setup = Setup::new(&[TEXT]);
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(fs::read_to_string(setup.note("no_downloads.txt")).unwrap(), "1");
}

#[test]
fn the_engine_is_told_to_use_nothing_but_the_card() {
    let setup = Setup::new(&[TEXT]);
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(fs::read_to_string(setup.note("gpu_only.txt")).unwrap(), "1");
}

#[test]
fn a_card_that_cannot_be_used_is_reported_as_what_another_worker_may_do() {
    let setup = Setup::new(&["FAIL not_ready gpu_unavailable"]);
    assert_eq!(setup.run().code, Some(4));
    match setup.end() {
        End::Failed { code, message } => {
            assert_eq!(code, "not_ready");
            assert!(message.contains("(gpu_unavailable)"), "{message}");
        }
        End::Done { .. } => panic!("the part was made"),
    }
    setup.assert_left_nothing();
}

#[test]
fn a_card_that_cannot_be_used_is_told_to_the_container_also_without_the_server() {
    let setup = Setup::new(&["FAIL not_ready gpu_unavailable"]);
    setup.cloud().refuse_reports = true;
    assert_eq!(setup.run().code, Some(4));
    let other = Setup::new(&["FAIL not_ready whisper_missing"]);
    assert_eq!(other.run().code, Some(0));
}

#[test]
fn a_result_too_large_for_a_link_is_reported_without_asking_for_one() {
    let mut setup = Setup::new(&[TEXT]);
    setup.max_file = Some(1000);
    setup.send(&Recipe {
        kind: Kind::Dub,
        params: json!({ "source_language": "uk", "target_language": "en" }),
        voices: vec![],
        texts: vec![],
        chapters: vec![],
        media: Some("media.wav".into()),
        dataset: vec![],
    });
    {
        let mut cloud = setup.cloud();
        cloud.objects.insert("in/media.wav".into(), b"duration 60\nSIZE 1001".to_vec());
        let inputs = ["recipe.json", "media.wav"].map(|name| cloud.link("in", name)).to_vec();
        let work = cloud.work.as_mut().unwrap();
        (work.kind, work.model, work.units, work.inputs) = (Kind::Dub, String::new(), vec![60], inputs);
    }
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert_eq!(setup.failure(), ("too_large".into(), "A finished file is too large to be sent.".into()));
    let cloud = setup.cloud();
    assert_eq!((cloud.links, cloud.puts.len()), (0, 0));
    assert!(cloud.reports.iter().all(|report| report.delivered.is_empty()));
    drop(cloud);
    setup.assert_left_nothing();
}

/// Sends the training of a voice whose bundle has this text.
fn send_training(setup: &Setup, voice: &str) {
    // 90 s of silence at 1,000 samples a second.
    let mut data = b"RIFF\x44\xbf\x02\0WAVEfmt \x10\0\0\0\x01\0\x01\0\xe8\x03\0\0\xd0\x07\0\0\x02\0\x10\0data".to_vec();
    data.extend(180_000_u32.to_le_bytes());
    data.resize(data.len() + 180_000, 0);
    setup.send(&Recipe {
        kind: Kind::Train,
        params: json!({ "epochs": 10 }),
        voices: vec![VoiceIn { id: "mine".into(), file: "voice-0.mimvoice".into() }],
        texts: vec![],
        chapters: vec![],
        media: None,
        dataset: vec!["data-00.wav".into()],
    });
    let mut cloud = setup.cloud();
    cloud.objects.insert("in/voice-0.mimvoice".into(), voice.as_bytes().to_vec());
    cloud.objects.insert("in/data-00.wav".into(), data);
    let dataset = cloud.link("in", "data-00.wav");
    let work = cloud.work.as_mut().unwrap();
    (work.kind, work.model, work.units) = (Kind::Train, String::new(), vec![15]);
    work.inputs.push(dataset);
}

#[test]
fn a_dataset_and_its_voice_are_gone_from_the_worker_when_the_training_ends() {
    // The last three leave a checkpoint; the worker ends the engine of SILENT.
    for (voice, code) in [
        ("Anna", None),
        ("NOISY", Some("bad_request")),
        ("SILENT", Some("timeout")),
        ("FAIL no_memory", Some("no_memory")),
        ("DIE", Some("internal")),
    ] {
        let setup = Setup::new(&[TEXT]);
        send_training(&setup, voice);
        if voice == "SILENT" {
            setup.work(|work| work.deadline_s = 3);
        }
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{voice}: {}", ended.printed);
        let failed = match setup.end() {
            End::Failed { code, message } => {
                setup.assert_keeps_secrets(&message);
                Some(code)
            }
            End::Done { .. } => None,
        };
        assert_eq!(failed.as_deref(), code, "{voice}: {}", ended.printed);
        let folder = PathBuf::from(fs::read_to_string(setup.note("train_dir.txt")).unwrap());
        assert!(folder.starts_with(setup.data()) && folder != setup.data(), "{}", folder.display());
        assert!(!setup.note("applio").exists(), "{voice}");
        setup.assert_left_nothing();
        let sent = if code.is_none() { vec!["out/out-0000.mimvoice", "out/out-0000.done.json"] } else { vec![] };
        assert_eq!(setup.cloud().puts, sent, "{voice}");
    }
}

#[test]
fn a_training_that_ended_in_time_is_handed_over_after_the_deadline() {
    let setup = Setup::new(&[TEXT]);
    // The watchdog comes 0.6 s after the deadline.
    send_training(&setup, "EXPORT 10");
    setup.work(|work| work.deadline_s = 8);
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert!(matches!(setup.end(), End::Done { .. }), "{}", ended.printed);
    assert_eq!(setup.cloud().puts, ["out/out-0000.mimvoice", "out/out-0000.done.json"]);
    setup.assert_left_nothing();
}

#[test]
fn a_training_that_is_no_longer_wanted_ends_and_leaves_nothing() {
    let setup = Setup::new(&[TEXT]);
    send_training(&setup, "SILENT");
    setup.cloud().gone = Some("report");
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert_eq!(setup.requests("train.start").len(), 1);
    assert!(setup.cloud().puts.is_empty());
    assert!(setup.cloud().reports.iter().all(|report| report.end.is_none()));
    setup.assert_left_nothing();
}

/// Sends the first `positions` of a book, each made of these chapters.
fn send_book(setup: &Setup, voices: &Value, texts: &[&str], split: &[&[u32]], positions: usize) {
    let named = ["own", "m", "w"].map(|id| VoiceIn { id: id.into(), file: format!("voice-{id}.mimvoice") });
    let chapters: Vec<Value> = texts.iter().map(|text| json!({ "title": "A chapter", "text": text })).collect();
    let book = Recipe {
        kind: Kind::Book,
        params: json!({ "voice_id": "own", "model": "zonos", "voices": voices, "chapters": chapters }),
        voices: named.to_vec(),
        texts: vec![],
        chapters: split.iter().map(|part| part.to_vec()).collect(),
        media: None,
        dataset: vec![],
    };
    setup.send(&book);
    let mut cloud = setup.cloud();
    let mut inputs = vec![cloud.link("in", "recipe.json")];
    for voice in &named {
        cloud.objects.insert(format!("in/{}", voice.file), b"voice".to_vec());
        inputs.push(cloud.link("in", &voice.file));
    }
    let work = cloud.work.as_mut().unwrap();
    (work.kind, work.inputs) = (Kind::Book, inputs);
    work.indexes = (0..positions as u32).collect();
    work.units = text_units(&book).unwrap()[..positions].to_vec();
}

#[test]
fn a_whole_book_with_character_voices_is_run() {
    for (voices, imported) in [
        (json!({ "men": "m", "women": "w" }), json!({ "men": "imported-2", "women": "imported-3" })),
        (json!({ "men": "m" }), json!({ "men": "imported-2" })),
        (json!({ "men": null, "women": "w" }), json!({ "men": null, "women": "imported-3" })),
    ] {
        let setup = Setup::new(&[TEXT]);
        send_book(&setup, &voices, &["One.", "Two."], &[&[0], &[1]], 2);
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{}", ended.printed);
        assert!(matches!(setup.end(), End::Done { .. }), "{voices}: {}", ended.printed);
        let asked = &setup.requests("book.start")[0];
        assert_eq!((&asked["voice_id"], &asked["voices"]), (&json!("imported-1"), &imported));
    }
}

#[test]
fn a_book_with_character_voices_in_one_part_of_several_chapters_is_run() {
    let setup = Setup::new(&[TEXT]);
    send_book(&setup, &json!({ "men": "m", "women": "w" }), &["One.", "Two."], &[&[0, 1]], 1);
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert!(matches!(setup.end(), End::Done { .. }), "{}", ended.printed);
    let asked = &setup.requests("book.start")[0];
    assert_eq!(asked["voices"], json!({ "men": "imported-2", "women": "imported-3" }));
    assert_eq!(asked["chapters"].as_array().unwrap().len(), 2);
}

#[test]
fn a_part_of_a_book_with_character_voices_is_refused_before_anything_else_is_fetched() {
    for voices in [json!({ "men": "m" }), json!({ "men": null, "women": "w" })] {
        let setup = Setup::new(&[TEXT]);
        send_book(&setup, &voices, &["One.", "Two."], &[&[0], &[1]], 1);
        assert_eq!(setup.run().code, Some(0));
        let sentence = "Character voices are made by one worker only.";
        assert_eq!(setup.failure(), ("bad_request".into(), sentence.into()), "{voices}");
        assert_eq!(setup.cloud().gets, ["in/recipe.json"]);
        assert!(!setup.note("argv.txt").exists());
    }
}

#[test]
fn a_part_of_a_book_without_character_voices_is_run() {
    for voices in [json!({ "men": null, "women": null }), json!({}), json!(null)] {
        let setup = Setup::new(&[TEXT]);
        send_book(&setup, &voices, &["One.", "Two."], &[&[0], &[1]], 1);
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{}", ended.printed);
        assert!(matches!(setup.end(), End::Done { .. }), "{voices}: {}", ended.printed);
        assert_eq!(setup.requests("book.start")[0]["chapters"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn a_folder_that_is_busy_at_the_end_is_emptied_a_little_later() {
    let setup = Setup::new(&[TEXT]);
    let data = setup.data();
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    // A file where the folder has to be.
    fs::write(&data, b"").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let started = Instant::now();
            while !setup.cloud().reports.iter().any(|r| r.end.is_some()) && started.elapsed() < RUN_IN {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(500));
            fs::remove_file(&data).unwrap();
        });
        assert_eq!(setup.run().code, Some(0));
    });
    assert!(data.is_dir());
    setup.assert_left_nothing();
}

#[test]
fn a_failed_upload_is_tried_again() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().put_answers = [500, 500].into();
    assert_eq!(setup.run().code, Some(0));
    assert!(matches!(setup.end(), End::Done { .. }));
    let sent = ["out/out-0000.wav", "out/out-0000.wav", "out/out-0000.wav", "out/out-0000.result.json"];
    assert_eq!(setup.cloud().puts, sent);
}

#[test]
fn an_upload_that_keeps_failing_is_reported() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().put_answers = [500; 4].into();
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    let (code, message) = setup.failure();
    assert_eq!(code, "upload");
    assert_eq!(setup.cloud().puts.len(), 4);
    setup.assert_keeps_secrets(&message);
    setup.assert_keeps_secrets(&ended.printed);
}

#[test]
fn a_file_too_large_for_the_store_is_sent_once() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().put_answers = [413].into();
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(setup.failure().0, "too_large");
    assert_eq!(setup.cloud().puts, ["out/out-0000.wav"]);
}

#[test]
fn an_upload_that_is_forbidden_is_tried_again_once() {
    for (answers, sent) in [([403; 4], 2), ([403, 500, 403, 500], 3)] {
        let setup = Setup::new(&[TEXT]);
        setup.cloud().put_answers = answers.into();
        assert_eq!(setup.run().code, Some(0));
        assert_eq!(setup.failure().0, "upload");
        let cloud = setup.cloud();
        assert_eq!((cloud.puts.len(), cloud.links), (sent, sent));
    }
}

#[test]
fn a_store_that_cannot_be_reached_is_not_named() {
    let setup = Setup::new(&[TEXT]);
    let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap();
    setup.work(|work| work.inputs[0].url = format!("http://{nobody}/in/recipe.json?{SIGNATURE}"));
    let ended = setup.run();
    let (code, message) = setup.failure();
    assert_eq!((ended.code, code.as_str()), (Some(0), "internal"));
    setup.assert_keeps_secrets(&message);
    setup.assert_keeps_secrets(&ended.printed);
}

#[test]
fn nothing_printed_holds_a_link_or_a_text() {
    let setup = Setup::new(&[TEXT]);
    let ended = setup.run();
    assert!(!ended.printed.is_empty());
    setup.assert_keeps_secrets(&ended.printed);
}

#[test]
fn a_last_report_that_cannot_be_sent_ends_with_code_one() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().stop_server_at = Some("out-0000.result.json");
    let ended = setup.run();
    assert_eq!(ended.code, Some(1), "{}", ended.printed);
    assert!(setup.cloud().reports.iter().all(|r| r.end.is_none()));
    setup.assert_keeps_secrets(&ended.printed);
}

#[test]
fn a_last_report_is_tried_five_times() {
    let setup = Setup::new(&[TEXT]);
    setup.work(|work| work.units = vec![1]);
    setup.cloud().refuse_reports = true;
    assert_eq!(setup.run().code, Some(1));
    assert_eq!(setup.cloud().reports.len(), 5);
}

#[test]
fn the_same_work_started_twice_begins_from_nothing() {
    let setup = Setup::new(&[TEXT]);
    assert_eq!(setup.run().code, Some(0));
    let first = setup.cloud().objects.clone();
    fs::write(setup.data().join("left.txt"), b"left").unwrap();
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(setup.requests("tts.generate").len(), 1);
    let found: Vec<String> = serde_json::from_slice(&fs::read(setup.note("found.json")).unwrap()).unwrap();
    assert!(!found.contains(&"left.txt".to_owned()), "{found:?}");
    let names = |objects: &HashMap<String, Vec<u8>>| {
        let mut names: Vec<_> = objects.keys().cloned().collect();
        names.sort();
        names
    };
    assert_eq!(names(&setup.cloud().objects), names(&first));
}

#[test]
fn an_engine_that_takes_no_request_does_not_keep_the_worker() {
    for (refuse_reports, code) in [(false, 0), (true, 1)] {
        // Longer than a pipe holds, so the request cannot be written.
        let text = "a".repeat(1 << 20);
        let setup = Setup::new(&[&text]);
        let recipe = Recipe {
            kind: Kind::Speak,
            params: json!({ "voice_id": "mine", "model": "zonos" }),
            voices: vec![VoiceIn { id: "mine".into(), file: "voice-0.mimvoice".into() }],
            texts: vec![text],
            chapters: vec![],
            media: None,
            dataset: vec![],
        };
        setup.send(&recipe);
        setup.cloud().objects.insert("in/voice-0.mimvoice".into(), b"DEAF".to_vec());
        setup.work(|work| work.deadline_s = 2);
        setup.cloud().refuse_reports = refuse_reports;
        let ended = setup.run();
        assert_eq!(ended.code, Some(code), "{}", ended.printed);
        assert!(ended.printed.contains("the worker is stuck"), "{}", ended.printed);
        assert_eq!(setup.failure().0, "timeout");
        assert_eq!(setup.cloud().reports.len(), 1);
        setup.assert_engine_ended();
        setup.assert_left_nothing();
    }
}

#[test]
fn no_text_of_the_engine_leaves_the_worker() {
    let long = "a".repeat(41);
    let reasons = [("voice_origin_unknown", true), ("the taras voice", false), (&long, false), ("Taras", false)];
    for (reason, told) in reasons {
        for how in ["REFUSE", "BREAK"] {
            let setup = Setup::new(&[&format!("{how} {reason}")]);
            let ended = setup.run();
            let (code, message) = setup.failure();
            assert_eq!((ended.code, code.as_str()), (Some(0), "bad_request"));
            for text in [&message, &ended.printed] {
                setup.assert_keeps_secrets(text);
                assert!(!text.contains("origin of"), "{text}");
                assert_eq!(text.contains(reason), told, "{text}");
            }
        }
    }
}

#[test]
fn a_code_of_the_engine_that_is_unknown_gets_a_general_sentence() {
    for (given, sent) in [("odd_code", "odd_code"), ("Secret", "internal")] {
        let setup = Setup::new(&[&format!("FAIL {given}")]);
        let ended = setup.run();
        let (code, message) = setup.failure();
        assert_eq!((code.as_str(), message.as_str()), (sent, "The part could not be made."));
        setup.assert_keeps_secrets(&ended.printed);
    }
}

#[test]
fn the_customers_files_are_removed_at_the_end() {
    let done = Setup::new(&[TEXT]);
    let failed = Setup::new(&["FAIL no_memory"]);
    let refused = Setup::new(&[TEXT]);
    refused.work(|work| work.units = vec![1]);
    let gone = Setup::new(&[TEXT]);
    gone.cloud().gone = Some("link");
    for setup in [done, failed, refused, gone] {
        assert_eq!(setup.run().code, Some(0));
        setup.assert_left_nothing();
    }
}

#[test]
fn a_panic_leaves_nothing_and_asks_for_a_new_container() {
    let mut setup = Setup::new(&[TEXT]);
    setup.panics = true;
    let ended = setup.run();
    assert_eq!(ended.code, Some(3), "{}", ended.printed);
    assert_eq!(setup.requests("tts.generate").len(), 1);
    assert!(setup.cloud().puts.is_empty());
    setup.assert_left_nothing();
}

/// Elsewhere a process whose parent has ended cannot be found again.
#[cfg(target_os = "linux")]
#[test]
fn no_process_of_a_job_outlives_the_worker() {
    let big = "a".repeat(1 << 20);
    for (texts, gone, deadline_s, printed) in [
        (vec![TEXT], None, 600, "done: "),
        (vec!["FAIL no_memory"], None, 600, "failed: no_memory"),
        (vec!["DIE"], None, 600, "failed: internal"),
        (vec![TEXT], Some("link"), 600, "no longer wanted"),
        (vec!["SILENT"], None, 2, "failed: timeout"),
        (vec!["DEAF", &big], None, 4, "the worker is stuck"),
    ] {
        let setup = Setup::new(&texts);
        setup.work(|work| (work.number, work.deadline_s) = (104, deadline_s));
        setup.cloud().gone = gone;
        let ended = setup.run();
        assert_eq!(ended.code, Some(0), "{}", ended.printed);
        assert!(ended.printed.contains(printed), "{printed}: {}", ended.printed);
        let notes = fs::read_dir(setup.dir.path().join("notes")).unwrap();
        let left: Vec<i32> =
            notes.filter_map(|note| note.unwrap().file_name().to_str()?.strip_prefix("left-")?.parse().ok()).collect();
        assert_eq!(left.len(), 2, "{printed}");
        // SAFETY: signal 0 only asks whether the process is there.
        let alive: Vec<_> = left.iter().filter(|&&pid| unsafe { libc::kill(pid, 0) } == 0).collect();
        assert!(alive.is_empty(), "{printed}: {alive:?}");
        setup.assert_left_nothing();
    }
}

#[test]
fn an_engine_that_never_says_hello_is_ended_too() {
    let setup = Setup::new(&[TEXT]);
    setup.work(|work| (work.number, work.deadline_s) = (101, 2));
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(0), "timeout"));
    setup.assert_engine_ended();
    setup.assert_left_nothing();
}

#[test]
fn an_engine_that_does_not_start_is_reported_without_its_words() {
    for (number, printed) in [(102, "exit code 5"), (103, "did not start")] {
        let setup = Setup::new(&[TEXT]);
        setup.work(|work| work.number = number);
        let ended = setup.run();
        let (code, message) = setup.failure();
        assert_eq!((ended.code, code.as_str()), (Some(0), "internal"));
        assert!(ended.printed.contains(printed), "{}", ended.printed);
        setup.assert_keeps_secrets(&message);
        setup.assert_keeps_secrets(&ended.printed);
    }
}

#[test]
fn a_lasting_refusal_of_the_server_is_not_asked_again() {
    for status in [400, 401, 403, 404] {
        let setup = Setup::new(&[TEXT]);
        setup.cloud().refusal = Some(status);
        assert_eq!(setup.run().code, Some(1), "{status}");
        // The work and the last report, once each.
        assert_eq!(setup.cloud().asked, 2, "{status}");

        let setup = Setup::new(&[TEXT]);
        setup.cloud().link_refusal = Some(status);
        assert_eq!(setup.run().code, Some(0));
        assert_eq!((setup.failure().0.as_str(), setup.cloud().links), ("upload", 1), "{status}");
    }
    let setup = Setup::new(&[TEXT]);
    setup.cloud().link_refusal = Some(503);
    assert_eq!(setup.run().code, Some(0));
    assert_eq!((setup.failure().0.as_str(), setup.cloud().links), ("upload", 5));
}

#[test]
fn a_restart_of_the_server_does_not_lose_a_finished_file() {
    let setup = Setup::new(&[TEXT]);
    // 100 s of the program's time, on a clock of 10 ms: an upload is given up after 21.
    setup.cloud().restart_at_link = Some(Duration::from_secs(1));
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert!(matches!(setup.end(), End::Done { .. }), "{}", ended.printed);
    assert_eq!(setup.cloud().puts, ["out/out-0000.wav", "out/out-0000.result.json"]);
}

#[test]
fn an_upload_the_store_refuses_is_tried_again_with_a_new_link() {
    for status in [400, 401, 403, 404, 410, 429] {
        let setup = Setup::new(&[TEXT]);
        setup.cloud().put_answers = [status].into();
        assert_eq!(setup.run().code, Some(0));
        assert!(matches!(setup.end(), End::Done { .. }), "{status}");
        let cloud = setup.cloud();
        assert_eq!(cloud.puts, ["out/out-0000.wav", "out/out-0000.wav", "out/out-0000.result.json"], "{status}");
        assert_eq!(cloud.links, 3, "{status}");
    }
}

#[test]
fn a_delivered_file_is_reported_again_and_not_sent_again() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().refuse_delivered = 4;
    assert_eq!(setup.run().code, Some(0));
    assert!(matches!(setup.end(), End::Done { .. }));
    assert_eq!(setup.cloud().puts, ["out/out-0000.wav", "out/out-0000.result.json"]);
}

#[test]
fn a_delivered_file_that_cannot_be_reported_fails_as_report() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().refuse_delivered = 5;
    assert_eq!(setup.run().code, Some(0));
    assert_eq!(setup.failure().0, "report");
    assert_eq!(setup.cloud().puts.len(), 1);
}

#[test]
fn a_stuck_worker_reports_the_progress_it_reported_last() {
    let big = "a".repeat(1 << 20);
    let setup = Setup::new(&["DEAF", &big]);
    setup.work(|work| work.deadline_s = 2);
    let ended = setup.run();
    assert!(ended.printed.contains("the worker is stuck"), "{}", ended.printed);
    let cloud = setup.cloud();
    assert!(cloud.reports[0].pct > 0.0);
    assert_eq!(cloud.reports.last().unwrap().pct, cloud.reports[0].pct);
}

#[test]
fn a_slow_upload_that_moves_is_delivered_after_the_deadline() {
    let mut setup = Setup::new(&["SIZE 14000000"]);
    // The deadline's own minute is 2.4 s here, and an upload stalls after 4.8 s without a byte.
    setup.second_ms = Some(40);
    setup.work(|work| work.deadline_s = 8);
    setup.cloud().slow_store = Some(1_200_000);
    let started = Instant::now();
    let ended = setup.run();
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert!(matches!(setup.end(), End::Done { .. }), "{}", ended.printed);
    assert!(started.elapsed() > Duration::from_millis(10_500), "{}", ended.printed);
    assert_eq!(setup.cloud().puts, ["out/out-0000.wav", "out/out-0000.result.json"]);
    setup.assert_left_nothing();
}

#[test]
fn an_upload_that_stalls_is_tried_again() {
    let setup = Setup::new(&[TEXT]);
    setup.cloud().stalls = 1;
    let started = Instant::now();
    let ended = setup.run();
    // Less than a request's own time limit, which no test shortens.
    assert!(started.elapsed() < Duration::from_secs(25), "{}", ended.printed);
    assert_eq!(ended.code, Some(0), "{}", ended.printed);
    assert!(matches!(setup.end(), End::Done { .. }), "{}", ended.printed);
    assert_eq!(setup.cloud().puts, ["out/out-0000.wav", "out/out-0000.wav", "out/out-0000.result.json"]);
}

#[test]
fn a_store_that_takes_nothing_more_is_given_up_after_the_deadline() {
    let mut setup = Setup::new(&[TEXT]);
    // Four tries of 2.4 s, so they end after the deadline however soon the engine starts.
    setup.second_ms = Some(20);
    setup.work(|work| work.deadline_s = 8);
    setup.cloud().stalls = usize::MAX;
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(0), "upload"), "{}", ended.printed);
    assert_eq!(setup.cloud().puts.len(), 4);
    assert!(!ended.printed.contains("the worker is stuck"), "{}", ended.printed);
    setup.assert_left_nothing();
}

#[test]
fn an_upload_does_not_go_on_for_ever() {
    let mut setup = Setup::new(&["SIZE 16000000"]);
    // 1.5 s from its own start, long before the deadline; the store takes 8 s for the file.
    (setup.second_ms, setup.hand_over) = (Some(20), Some(75));
    setup.cloud().slow_store = Some(2_000_000);
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(0), "upload"), "{}", ended.printed);
    setup.assert_left_nothing();
}

#[test]
fn a_hand_over_that_is_stuck_is_ended() {
    let mut setup = Setup::new(&[TEXT]);
    // Nothing moves for 3 s here, and a request waits 30 real seconds for its answer.
    setup.second_ms = Some(5);
    setup.cloud().silent_at_link = true;
    let ended = setup.run();
    assert_eq!((ended.code, setup.failure().0.as_str()), (Some(0), "upload"), "{}", ended.printed);
    assert!(ended.printed.contains("the worker is stuck"), "{}", ended.printed);
    setup.assert_left_nothing();
}
