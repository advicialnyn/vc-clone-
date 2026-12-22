//! Runs recipes on the engine in tests/fake_engine_src.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_licence::cloud::{Kind, Recipe, VoiceIn, text_units};
use mimvox_worker::engine::Engine;
use mimvox_worker::recipe::{Failure, MadeFile, Part, Ran, Sink, check, run};
use serde_json::{Value, json};

const READY_IN: Duration = Duration::from_secs(30);
const RUN_IN: Duration = Duration::from_secs(10);

fn python() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .flat_map(|d| ["python3", "python", "python.exe"].map(|n| d.join(n)))
        // The first one that starts: on Windows PATH can list a Store alias that does not.
        .filter(|p| p.is_file())
        .find(|p| std::process::Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()))
        .expect("python3 on PATH")
}

fn speak(texts: &[&str]) -> Recipe {
    Recipe {
        kind: Kind::Speak,
        params: json!({ "voice_id": "mine", "model": "zonos", "output_format": "mp3" }),
        voices: vec![VoiceIn { id: "mine".into(), file: "voice.mimvoice".into() }],
        texts: texts.iter().map(|t| (*t).to_owned()).collect(),
        chapters: vec![],
        media: None,
        dataset: vec![],
    }
}

#[derive(Default)]
struct Recorder {
    fails: bool,
    made: Vec<(String, Option<u32>)>,
    progress: Vec<f32>,
}

impl Sink for Recorder {
    fn made(&mut self, file: MadeFile) -> anyhow::Result<()> {
        assert!(file.path.is_file(), "{} is not there", file.path.display());
        self.made.push((file.name, file.index));
        if self.fails { Err(anyhow::anyhow!("no room")) } else { Ok(()) }
    }

    fn progress(&mut self, pct: f32) {
        self.progress.push(pct);
    }
}

struct Setup {
    dir: tempfile::TempDir,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("inputs")).unwrap();
        std::fs::write(dir.path().join("inputs/voice.mimvoice"), b"voice").unwrap();
        let python = python().display().to_string().replace('\\', "/");
        std::fs::write(dir.path().join("runtime.toml"), format!("[python]\nengine = \"{python}\"\n")).unwrap();
        Self { dir }
    }

    fn inputs(&self) -> PathBuf {
        self.dir.path().join("inputs")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn engine(&self) -> Engine {
        let full = |p: PathBuf| FullPath::full(p).unwrap();
        let cfg = EngineConfig {
            runtime_toml: full(self.dir.path().join("runtime.toml")),
            engine_src: full(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fake_engine_src")),
            data_dir: full(self.data()),
        };
        Engine::start(&cfg, 427_193, READY_IN).unwrap()
    }

    fn check(&self, recipe: &Recipe, positions: &[u32], units: &[u64]) -> Result<(), Failure> {
        check(&Part { recipe, positions, units, language: "uk", inputs: &self.inputs() })
    }

    fn run(&self, recipe: Recipe, positions: &[u32], mut sink: Recorder) -> (Result<Ran, Failure>, Recorder) {
        let engine = self.engine();
        let (inputs, positions) = (self.inputs(), positions.to_vec());
        let (tell, ran) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let sizes = text_units(&recipe).unwrap();
            let units: Vec<u64> = positions.iter().map(|&i| sizes[i as usize]).collect();
            let part = Part { recipe: &recipe, positions: &positions, units: &units, language: "uk", inputs: &inputs };
            let result = check(&part).and_then(|()| run(&engine, &part, &mut sink));
            let _ = tell.send((result, sink));
            engine.stop();
        });
        let ran = ran.recv_timeout(RUN_IN).expect("the run did not end");
        worker.join().unwrap();
        ran
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        self.all_requests().into_iter().filter(|r| r["method"] == method).map(|r| r["params"].clone()).collect()
    }

    fn all_requests(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.data().join("requests.jsonl")).unwrap();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }
}

fn names(made: &[(String, Option<u32>)]) -> Vec<(&str, Option<u32>)> {
    made.iter().map(|(name, index)| (name.as_str(), *index)).collect()
}

#[test]
fn the_engine_is_started_in_commercial_mode_with_the_buyers_number() {
    let setup = Setup::new();
    setup.engine().stop();
    let argv = std::fs::read_to_string(setup.data().join("argv.txt")).unwrap();
    assert!(argv.contains("--commercial 427193"), "{argv}");
}

#[test]
fn a_voice_is_imported_and_its_new_id_is_used() {
    let setup = Setup::new();
    setup.run(speak(&["Hello."]), &[0], Recorder::default()).0.unwrap();
    assert_eq!(setup.requests("voices.import"), [json!({ "bundle": setup.inputs().join("voice.mimvoice") })]);
    assert_eq!(setup.requests("tts.generate")[0]["voice_id"], "imported-1");
}

#[test]
fn the_engine_is_told_the_users_language_first() {
    let setup = Setup::new();
    setup.run(speak(&["Hello."]), &[0], Recorder::default()).0.unwrap();
    let first = &setup.all_requests()[0];
    assert_eq!((&first["method"], &first["params"]), (&json!("engine.language"), &json!({ "language": "uk" })));
}

#[test]
fn a_text_in_one_piece_keeps_its_format() {
    let setup = Setup::new();
    let (ran, sink) = setup.run(speak(&["Hello."]), &[0], Recorder::default());
    let ran = ran.unwrap();
    assert_eq!(ran.audio_s, 0.5);
    assert!(ran.work_s > 0.0);
    let asked = &setup.requests("tts.generate")[0];
    assert_eq!((&asked["output_format"], &asked["model"]), (&json!("mp3"), &json!("zonos")));
    assert_eq!(names(&sink.made), [("out-0000.mp3", None), ("out-0000.result.json", Some(0))]);
}

#[test]
fn a_split_text_makes_one_wav_for_each_of_its_positions() {
    let setup = Setup::new();
    let (ran, sink) = setup.run(speak(&["One.", "Two.", "Three, longer."]), &[0, 2], Recorder::default());
    assert_eq!(ran.unwrap().audio_s, 1.0);
    let asked = setup.requests("tts.generate");
    let asked: Vec<_> = asked.iter().map(|p| (p["text"].as_str(), p["output_format"].as_str())).collect();
    assert_eq!(asked, [(Some("One."), Some("wav")), (Some("Three, longer."), Some("wav"))]);
    let made = [
        ("out-0000.wav", None),
        ("out-0000.result.json", Some(0)),
        ("out-0002.wav", None),
        ("out-0002.result.json", Some(2)),
    ];
    assert_eq!(names(&sink.made), made);
    assert_eq!(sink.progress, [4.0 / 18.0, 1.0]);
}

#[test]
fn sizes_that_were_not_paid_for_fail_before_the_engine_starts() {
    let setup = Setup::new();
    let recipe = speak(&["Hello.", "Bye."]);
    assert_eq!(setup.check(&recipe, &[0, 1], &[6, 4]), Ok(()));
    let refused: [(&[u32], &[u64]); 5] = [(&[0], &[7]), (&[], &[]), (&[2], &[6]), (&[0, 1], &[6]), (&[0], &[6, 4])];
    for (positions, units) in refused {
        assert_eq!(setup.check(&recipe, positions, units).unwrap_err().code, "mismatch", "{positions:?} {units:?}");
    }
    assert_eq!(setup.check(&speak(&[]), &[], &[]).unwrap_err().code, "mismatch");
}

#[test]
fn a_missing_voice_file_fails_before_the_engine_starts() {
    let setup = Setup::new();
    let outside = setup.dir.path().join("runtime.toml").display().to_string();
    for file in ["gone.mimvoice", "../runtime.toml", &outside] {
        let mut recipe = speak(&["Hello."]);
        recipe.voices[0].file = file.into();
        assert_eq!(setup.check(&recipe, &[0], &[6]).unwrap_err().code, "missing_input", "{file}");
    }
    let media = Recipe { media: Some("gone.mp4".into()), ..speak(&["Hello."]) };
    let dataset = Recipe { dataset: vec!["gone.wav".into()], ..speak(&["Hello."]) };
    for recipe in [media, dataset] {
        assert_eq!(setup.check(&recipe, &[0], &[6]).unwrap_err().code, "missing_input");
    }
}

#[test]
fn the_engines_refusal_is_passed_on_with_its_code() {
    let (ran, sink) = Setup::new().run(speak(&["FAIL bad_request x"]), &[0], Recorder::default());
    let refusal = Failure { code: "bad_request".into(), message: "The engine refuses this text.".into() };
    assert_eq!(ran.err(), Some(refusal));
    assert!(sink.made.is_empty());
}

#[test]
fn an_engine_that_dies_fails_the_part_and_does_not_hang() {
    for text in ["DIE", "DIE NOW"] {
        let (ran, _) = Setup::new().run(speak(&[text]), &[0], Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"), "{text}");
    }
}

#[test]
fn a_sink_that_fails_stops_the_run() {
    let setup = Setup::new();
    let sink = Recorder { fails: true, ..Recorder::default() };
    let (ran, sink) = setup.run(speak(&["One.", "Two."]), &[0, 1], sink);
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("upload"));
    assert_eq!(sink.made.len(), 1);
    assert_eq!(setup.requests("tts.generate").len(), 1);
}
