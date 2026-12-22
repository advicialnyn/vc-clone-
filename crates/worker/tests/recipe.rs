//! Runs recipes on the engine in tests/fake_engine_src.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::python;
use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::protocol::{
    BookChapterIn, BookParams, CastMode, NativeVoice, Quality, book_start, tts_generate,
};
use mimvox_licence::cloud::{Kind, MAX_FILE, Recipe, VoiceIn, text_units};
use mimvox_worker::engine::Engine;
use mimvox_worker::recipe::{Failure, Limits, MadeFile, Part, Ran, Sink, check, check_paid, run};
use serde_json::{Value, json};

const READY_IN: Duration = Duration::from_secs(30);
const RUN_IN: Duration = Duration::from_secs(10);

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

/// A book of these chapters, whose parts read the chapters at these positions.
fn book(texts: &[&str], parts: &[&[u32]]) -> Recipe {
    let chapters: Vec<_> = texts.iter().map(|text| json!({ "title": "A title", "text": text })).collect();
    Recipe {
        kind: Kind::Book,
        params: json!({ "voice_id": "mine", "output_format": "mp3", "m4b": true, "chapters": chapters }),
        texts: vec![],
        chapters: parts.iter().map(|part| part.to_vec()).collect(),
        ..speak(&[])
    }
}

fn dub(params: Value) -> Recipe {
    let mut recipe = Recipe { kind: Kind::Dub, texts: vec![], media: Some("media.mp4".into()), ..speak(&[]) };
    recipe.params = json!({ "voice_id": "mine", "target_language": "cs", "output_format": "mp3" });
    recipe.params.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
    recipe
}

const DATASET: [&str; 2] = ["data-00.wav", "data-01.wav"];
const EPOCHS: u32 = 300;
/// 48.5 s and 41.25 s for 300 epochs.
const STEPS: u64 = 449;

fn training() -> Recipe {
    Recipe {
        kind: Kind::Train,
        params: json!({ "epochs": EPOCHS }),
        texts: vec![],
        dataset: DATASET.map(String::from).to_vec(),
        ..speak(&[])
    }
}

/// A WAV of this length whose header says `byte_rate`.
fn wav(path: &Path, seconds: f64, byte_rate: u32) {
    let data = vec![0; (seconds * 2000.0) as usize];
    let mut file = [b"RIFF", (data.len() as u32 + 36).to_le_bytes().as_slice(), b"WAVEfmt "].concat();
    file.extend([16_u32.to_le_bytes(), [1, 0, 1, 0], 1000_u32.to_le_bytes(), byte_rate.to_le_bytes()].concat());
    file.extend([&[2, 0, 16, 0], b"data", (data.len() as u32).to_le_bytes().as_slice(), &data].concat());
    std::fs::write(path, file).unwrap();
}

#[derive(Default)]
struct Recorder {
    /// Refuses the file at this place.
    fails_at: Option<usize>,
    /// How long the first file takes to be sent.
    slow: Duration,
    made: Vec<(String, Option<u32>)>,
    paths: Vec<PathBuf>,
    progress: Vec<f32>,
}

impl Sink for Recorder {
    fn made(&mut self, file: MadeFile) -> anyhow::Result<()> {
        assert!(file.path.is_file(), "{} is not there", file.path.display());
        if self.made.is_empty() {
            std::thread::sleep(self.slow);
        }
        self.made.push((file.name, file.index));
        self.paths.push(file.path);
        if self.fails_at == Some(self.made.len() - 1) { Err(anyhow::anyhow!("no room")) } else { Ok(()) }
    }

    fn progress(&mut self, pct: f32) {
        self.progress.push(pct);
    }
}

struct Setup {
    dir: tempfile::TempDir,
    limits: Limits,
    deadline_in: Option<Duration>,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("inputs")).unwrap();
        std::fs::write(dir.path().join("inputs/voice.mimvoice"), b"voice").unwrap();
        let python = python().display().to_string().replace('\\', "/");
        std::fs::write(dir.path().join("runtime.toml"), format!("[python]\nengine = \"{python}\"\n")).unwrap();
        Self { dir, limits: Limits::default(), deadline_in: None }
    }

    fn inputs(&self) -> PathBuf {
        self.dir.path().join("inputs")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn start(&self) -> anyhow::Result<Engine> {
        let full = |p: PathBuf| FullPath::full(p).unwrap();
        let cfg = EngineConfig {
            runtime_toml: full(self.dir.path().join("runtime.toml")),
            engine_src: full(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fake_engine_src")),
            data_dir: full(self.data()),
        };
        Engine::start(&cfg, 427_193, READY_IN, |_| {})
    }

    fn check(&self, recipe: &Recipe, positions: &[u32], units: &[u64]) -> Result<(), Failure> {
        check(&Part { recipe, positions, units, language: "uk", inputs: &self.inputs() })
    }

    fn media(self, text: &str) -> Self {
        std::fs::write(self.inputs().join("media.mp4"), text).unwrap();
        self
    }

    /// The dataset, and the voice's bundle with this text.
    fn dataset(self, voice: &str) -> Self {
        wav(&self.inputs().join(DATASET[0]), 48.5, 2000);
        wav(&self.inputs().join(DATASET[1]), 41.25, 2000);
        std::fs::write(self.inputs().join("voice.mimvoice"), voice).unwrap();
        self
    }

    fn train(&self, recipe: Recipe) -> (Result<Ran, Failure>, Recorder) {
        self.run_paid(recipe, &[0], vec![STEPS], Recorder::default())
    }

    fn voice_files(&self) -> Vec<String> {
        let folder = self.data().join("voices/imported-1/dataset");
        let mut files: Vec<_> = std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().file_name()).collect();
        files.sort();
        files.into_iter().map(|name| name.into_string().unwrap()).collect()
    }

    /// The engine's hello lists only these parts.
    fn parts(self, parts: &str) -> Self {
        std::fs::create_dir_all(self.data()).unwrap();
        std::fs::write(self.data().join("parts"), parts).unwrap();
        self
    }

    fn dub(&self, recipe: Recipe, seconds: u64) -> (Result<Ran, Failure>, Recorder) {
        self.run_paid(recipe, &[0], vec![seconds], Recorder::default())
    }

    fn run(&self, recipe: Recipe, positions: &[u32], sink: Recorder) -> (Result<Ran, Failure>, Recorder) {
        let sizes = text_units(&recipe).unwrap();
        let units = positions.iter().map(|&i| sizes[i as usize]).collect();
        self.run_paid(recipe, positions, units, sink)
    }

    fn run_paid(
        &self,
        recipe: Recipe,
        positions: &[u32],
        units: Vec<u64>,
        mut sink: Recorder,
    ) -> (Result<Ran, Failure>, Recorder) {
        let mut engine = self.start().unwrap();
        if let Some(left) = self.deadline_in {
            engine.set_deadline(Instant::now() + left);
        }
        let limits = self.limits;
        let (inputs, positions) = (self.inputs(), positions.to_vec());
        let (tell, ran) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let part = Part { recipe: &recipe, positions: &positions, units: &units, language: "uk", inputs: &inputs };
            let result = check(&part).and_then(|()| run(&engine, &part, &mut sink, limits));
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
    setup.start().unwrap().stop();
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

fn refused(recipe: &Recipe, kind: Kind, model: &str) -> Option<String> {
    check_paid(recipe, kind, model).err().map(|f| f.code)
}

#[test]
fn a_recipe_of_the_kind_and_the_model_that_were_paid_for_passes() {
    assert_eq!(refused(&speak(&["Hello."]), Kind::Speak, "zonos"), None);
    let mut book = book(&["One.", "Two."], &[&[0, 1]]);
    book.params["model"] = "zonos".into();
    assert_eq!(refused(&book, Kind::Book, "zonos"), None);
    book.params["chapters"][1]["model"] = "zonos".into();
    assert_eq!(refused(&book, Kind::Book, "zonos"), None);
}

#[test]
fn a_recipe_of_another_kind_is_a_mismatch() {
    assert_eq!(refused(&speak(&["Hello."]), Kind::Book, "zonos").as_deref(), Some("mismatch"));
}

#[test]
fn a_recipe_for_another_model_or_for_none_is_a_mismatch() {
    let mut recipe = speak(&["Hello."]);
    for model in [json!("voxcpm"), json!("auto"), json!(""), json!(null), json!(["zonos"])] {
        recipe.params["model"] = model.clone();
        for paid in ["zonos", "auto", ""] {
            assert_eq!(refused(&recipe, Kind::Speak, paid).as_deref(), Some("mismatch"), "{model} for {paid:?}");
        }
    }
    recipe.params.as_object_mut().unwrap().remove("model");
    for paid in ["zonos", "auto", ""] {
        assert_eq!(refused(&recipe, Kind::Speak, paid).as_deref(), Some("mismatch"), "none for {paid:?}");
    }
}

#[test]
fn a_book_whose_second_chapter_names_another_model_is_a_mismatch() {
    let mut book = book(&["One.", "Two."], &[&[0], &[1]]);
    book.params["model"] = "zonos".into();
    book.params["chapters"][1]["model"] = "voxcpm".into();
    assert_eq!(refused(&book, Kind::Book, "zonos").as_deref(), Some("mismatch"));
}

#[test]
fn ukrainian_that_the_engine_would_read_with_holos_is_a_mismatch_for_omnivoice() {
    let mut recipe = speak(&["Hello."]);
    recipe.params["model"] = "omnivoice".into();
    assert_eq!(refused(&recipe, Kind::Speak, "omnivoice"), None);
    recipe.params["language"] = "UK".into();
    assert_eq!(refused(&recipe, Kind::Speak, "omnivoice").as_deref(), Some("mismatch"));
    recipe.params["exact_stress"] = false.into();
    assert_eq!(refused(&recipe, Kind::Speak, "omnivoice"), None);
}

/// The params as the app asks its own engine.
fn sent_by_the_app(kind: Kind) -> Recipe {
    let mut recipe = if kind == Kind::Speak { speak(&["Hello."]) } else { book(&["One."], &[&[0]]) };
    let native = Some(NativeVoice::Auto);
    let (_, params) = if kind == Kind::Speak {
        tts_generate("mine", "Hello.", 0.8, 1.0, Quality::Best, 1.0, "en", "mp3", native, true, "zonos")
    } else {
        book_start(&BookParams {
            title: "A book",
            source: Some("/Users/me/book.epub"),
            format: Some("epub"),
            chapters: vec![BookChapterIn { title: "A title", text: "One." }],
            voice_id: "mine",
            language: "en",
            expressiveness: 0.6,
            voice_match: 1.0,
            quality: Quality::Fast,
            speed: 1.1,
            accent: native,
            output_format: "mp3",
            m4b: true,
            read_titles: true,
            exact_stress: false,
            model: "zonos",
            men: Some("mine"),
            women: None,
            cast: CastMode::Careful,
        })
    };
    recipe.params = params;
    recipe
}

#[test]
fn what_the_app_sends_for_a_text_and_a_book_is_made() {
    for kind in [Kind::Speak, Kind::Book] {
        let recipe = sent_by_the_app(kind);
        assert_eq!(refused(&recipe, kind, "zonos"), None);
        let (ran, _) = Setup::new().run(recipe, &[0], Recorder::default());
        ran.unwrap();
    }
}

#[test]
fn a_param_that_a_text_or_a_book_does_not_have_is_refused_by_name() {
    let setup = Setup::new();
    for (kind, name) in [
        (Kind::Speak, "voice_path"),
        (Kind::Speak, "source"),
        (Kind::Speak, "voices"),
        (Kind::Book, "again"),
        (Kind::Book, "text"),
        (Kind::Book, "voice_path"),
    ] {
        let mut recipe = sent_by_the_app(kind);
        let units = text_units(&recipe).unwrap();
        assert_eq!(setup.check(&recipe, &[0], &units), Ok(()), "{kind:?}");
        recipe.params[name] = Value::Null;
        let failure = setup.check(&recipe, &[0], &units).unwrap_err();
        assert_eq!(failure.code, "bad_request", "{kind:?} {name}");
        assert!(failure.message.contains(name), "{}", failure.message);
    }
    let mut recipe = sent_by_the_app(Kind::Book);
    recipe.params["chapters"][0]["steps"] = 64.into();
    let failure = setup.check(&recipe, &[0], &text_units(&recipe).unwrap()).unwrap_err();
    assert_eq!(failure.code, "bad_request");
    assert!(failure.message.contains("steps"), "{}", failure.message);
}

#[test]
fn a_voice_that_the_job_does_not_bring_is_refused() {
    let setup = Setup::new();
    for (kind, at, voice) in [
        (Kind::Speak, "/voice_id", json!("../../voices/other")),
        (Kind::Speak, "/voice_id", json!(null)),
        (Kind::Book, "/voice_id", json!("other")),
        (Kind::Book, "/voices/men", json!("other")),
        (Kind::Book, "/voices/women", json!(["mine"])),
    ] {
        let mut recipe = sent_by_the_app(kind);
        *recipe.params.pointer_mut(at).unwrap() = voice;
        let units = text_units(&recipe).unwrap();
        assert_eq!(setup.check(&recipe, &[0], &units).unwrap_err().code, "bad_request", "{kind:?} {at}");
    }
}

#[test]
fn the_books_file_on_the_users_computer_is_not_named_to_the_engine() {
    let setup = Setup::new();
    let (ran, _) = setup.run(sent_by_the_app(Kind::Book), &[0], Recorder::default());
    ran.unwrap();
    let asked = &setup.requests("book.start")[0];
    assert_eq!((asked.get("source"), &asked["format"]), (None, &json!("epub")));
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
    let refusal = Failure { code: "bad_request".into(), message: "The engine refuses this text.".into(), reason: None };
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
fn an_engine_that_runs_under_another_licence_is_not_used() {
    for says in ["MVX-0000011", ""] {
        let setup = Setup::new();
        std::fs::create_dir_all(setup.data()).unwrap();
        std::fs::write(setup.data().join("says"), says).unwrap();
        let refused = setup.start().err().expect("another licence").to_string();
        assert!(refused.contains("MVX-0427193"), "{refused}");
    }
}

#[test]
fn a_model_that_is_still_loading_is_waited_for() {
    let setup = Setup::new();
    let (ran, sink) = setup.run(speak(&["LOADING ONCE"]), &[0], Recorder::default());
    assert_eq!(ran.unwrap().audio_s, 0.5);
    assert_eq!(sink.made.len(), 2);
    assert_eq!(setup.requests("tts.generate").len(), 2);
}

#[test]
fn a_model_that_never_loads_fails_as_not_ready() {
    let mut setup = Setup::new();
    setup.limits.loading = Duration::from_millis(500);
    let (ran, _) = setup.run(speak(&["LOADING FOREVER"]), &[0], Recorder::default());
    assert_eq!(
        ran.err(),
        Some(Failure {
            code: "not_ready".into(),
            message: "Still loading (2).".into(),
            reason: Some("loading".into())
        })
    );
}

#[test]
fn a_model_that_cannot_load_fails_as_soon_as_the_models_have_settled() {
    let setup = Setup::new();
    let (ran, _) = setup.run(speak(&["CANNOT LOAD"]), &[0], Recorder::default());
    assert_eq!(
        ran.err(),
        Some(Failure {
            code: "not_ready".into(),
            message: "Still loading (3).".into(),
            reason: Some("loading".into())
        })
    );
    assert_eq!(setup.requests("tts.generate").len(), 3);
}

#[test]
fn a_refusal_that_waiting_does_not_change_is_passed_on_at_once() {
    let (ran, _) = Setup::new().run(speak(&["NOT INSTALLED"]), &[0], Recorder::default());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("not_ready"));
}

#[test]
fn an_engine_that_stays_silent_fails_as_timeout_at_the_deadline() {
    for text in ["SILENT", "SILENT NOW", "LOADING FOREVER"] {
        let mut setup = Setup::new();
        setup.deadline_in = Some(Duration::from_secs(1));
        let (ran, _) = setup.run(speak(&[text]), &[0], Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("timeout"), "{text}");
    }
}

#[test]
fn a_deadline_that_has_passed_ends_every_call_and_event() {
    let setup = Setup::new();
    let mut engine = setup.start().unwrap();
    assert!(!engine.timed_out());
    engine.set_deadline(Instant::now());
    assert_eq!(engine.call("engine.language", json!({ "language": "uk" })).unwrap_err().code, "timeout");
    assert!(engine.event().is_none());
    assert!(engine.timed_out());
}

#[test]
fn a_call_with_its_own_time_may_end_after_the_deadline() {
    let setup = Setup::new();
    let mut engine = setup.start().unwrap();
    engine.set_deadline(Instant::now());
    let call = |method, params, within| engine.call_within(method, params, Duration::from_millis(within));
    call("engine.language", json!({ "language": "uk" }), 30_000).unwrap();
    assert_eq!(engine.call("engine.language", json!({ "language": "uk" })).unwrap_err().code, "timeout");
    let late = call("tts.generate", json!({ "text": "SILENT NOW" }), 300);
    assert_eq!(late.unwrap_err().code, "timeout");
}

#[test]
fn an_engine_that_died_before_the_deadline_is_not_called_late() {
    let setup = Setup::new();
    let mut engine = setup.start().unwrap();
    engine.call("tts.generate", json!({ "text": "DIE" })).unwrap();
    engine.set_deadline(Instant::now());
    let waited = Instant::now();
    while engine.timed_out() {
        assert!(waited.elapsed() < RUN_IN, "the exit is still called a timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(engine.event().is_none());
    assert_eq!(engine.call("engine.language", json!({ "language": "uk" })).unwrap_err().code, "internal");
}

#[test]
fn what_was_made_in_time_is_handed_over_after_the_deadline() {
    let mut setup = Setup::new();
    setup.deadline_in = Some(Duration::from_secs(2));
    let slow = || Recorder { slow: Duration::from_millis(2100), ..Recorder::default() };
    let (ran, sink) = setup.run(book(&["One.", "Two."], &[&[0], &[1]]), &[0, 1], slow());
    ran.unwrap();
    assert_eq!(names(&sink.made), [("out-0000.mp3", Some(0)), ("book.m4b", None), ("out-0001.mp3", Some(1))]);

    let mut setup = Setup::new();
    setup.deadline_in = Some(Duration::from_secs(2));
    let (ran, sink) = setup.run(speak(&["One.", "Two."]), &[0, 1], slow());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("timeout"));
    assert_eq!(names(&sink.made), [("out-0000.wav", None), ("out-0000.result.json", Some(0))]);
    assert_eq!(setup.requests("tts.generate").len(), 1);
}

#[test]
fn a_sink_that_fails_stops_the_run() {
    let setup = Setup::new();
    let sink = Recorder { fails_at: Some(0), ..Recorder::default() };
    let (ran, sink) = setup.run(speak(&["One.", "Two."]), &[0, 1], sink);
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("upload"));
    assert_eq!(sink.made.len(), 1);
    assert_eq!(setup.requests("tts.generate").len(), 1);
}

#[test]
fn a_part_reads_only_its_chapters_and_keeps_their_numbers() {
    let setup = Setup::new();
    let recipe = book(&["One.", "Two.", "Three.", "Four.", "Five."], &[&[0], &[1], &[2], &[3], &[4]]);
    let (ran, sink) = setup.run(recipe, &[1, 3], Recorder::default());
    let ran = ran.unwrap();
    assert_eq!(ran.audio_s, 1.0);
    assert!(ran.work_s > 0.0);
    let asked = setup.requests("book.start");
    let chapters = json!([
        { "title": "A title", "text": "Two.", "number": 2 },
        { "title": "A title", "text": "Four.", "number": 4 },
    ]);
    assert_eq!(asked.len(), 1);
    assert_eq!((&asked[0]["chapters"], &asked[0]["m4b"]), (&chapters, &json!(false)));
    assert_eq!(names(&sink.made), [("out-0001.mp3", Some(1)), ("out-0003.mp3", Some(3))]);
    assert_eq!(sink.progress, [0.5, 1.0]);
}

#[test]
fn a_chapter_that_has_a_number_keeps_it() {
    let setup = Setup::new();
    let mut recipe = book(&["One.", "Two."], &[&[0, 1]]);
    recipe.params["chapters"][0]["number"] = 7.into();
    setup.run(recipe, &[0], Recorder::default()).0.unwrap();
    let chapters = &setup.requests("book.start")[0]["chapters"];
    assert_eq!((&chapters[0]["number"], &chapters[1]["number"]), (&json!(7), &json!(2)));
}

#[test]
fn a_number_the_engine_would_ignore_is_the_chapters_place_in_the_book() {
    for number in [json!(0), json!(-3), json!(1.5), json!("9"), json!(true), json!(null)] {
        let setup = Setup::new();
        let mut recipe = book(&["One.", "Two."], &[&[0], &[1]]);
        recipe.params["chapters"][1]["number"] = number.clone();
        setup.run(recipe, &[1], Recorder::default()).0.unwrap();
        assert_eq!(setup.requests("book.start")[0]["chapters"][0]["number"], 2, "{number}");
    }
}

#[test]
fn a_book_never_goes_on_with_one_the_engine_has() {
    let setup = Setup::new();
    let mut recipe = book(&["One."], &[&[0]]);
    recipe.params["ref"] = "the apps own name".into();
    setup.run(recipe, &[0], Recorder::default()).0.unwrap();
    assert_eq!(setup.requests("book.start")[0].get("ref"), None);
}

#[test]
fn an_untitled_chapter_keeps_the_name_it_would_have_in_the_whole_book() {
    let setup = Setup::new();
    let mut recipe = book(&["One.", "Two.", "Three.", "Four.", "Five."], &[&[0], &[1], &[2], &[3], &[4]]);
    recipe.params["chapters"][3]["title"] = " \n".into();
    setup.run(recipe, &[3], Recorder::default()).0.unwrap();
    let chapters = &setup.requests("book.start")[0]["chapters"];
    assert_eq!(chapters, &json!([{ "title": "Chapter 4", "text": "Four.", "number": 4 }]));
}

#[test]
fn each_chapter_is_handed_over_as_soon_as_it_is_made() {
    // The engine ends in the second chapter, so `book.done` never comes.
    let (ran, sink) =
        Setup::new().run(book(&["No.", "One.", "DIE"], &[&[0], &[1], &[2]]), &[1, 2], Recorder::default());
    assert_eq!(names(&sink.made), [("out-0001.mp3", Some(1))]);
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"));
}

#[test]
fn a_position_is_delivered_with_its_last_chapter() {
    let recipe = book(&["One.", "Two.", "Three.", "Four."], &[&[0, 1], &[2], &[3]]);
    let (ran, sink) = Setup::new().run(recipe, &[0, 1], Recorder::default());
    ran.unwrap();
    assert_eq!(names(&sink.made), [("out-0000.mp3", None), ("out-0001.mp3", Some(0)), ("out-0002.mp3", Some(1))]);
}

#[test]
fn a_whole_book_part_keeps_the_m4b_and_delivers_last() {
    let setup = Setup::new();
    let (ran, sink) = setup.run(book(&["One.", "Two.", "Three."], &[&[0, 1, 2]]), &[0], Recorder::default());
    ran.unwrap();
    assert_eq!(setup.requests("book.start")[0]["m4b"], true);
    let made = [("out-0000.mp3", None), ("out-0001.mp3", None), ("book.m4b", None), ("out-0002.mp3", Some(0))];
    assert_eq!(names(&sink.made), made);
}

#[test]
fn only_the_last_position_of_a_whole_book_waits_for_the_m4b() {
    let (ran, sink) = Setup::new().run(book(&["One.", "Two."], &[&[0], &[1]]), &[0, 1], Recorder::default());
    ran.unwrap();
    assert_eq!(names(&sink.made), [("out-0000.mp3", Some(0)), ("book.m4b", None), ("out-0001.mp3", Some(1))]);
}

#[test]
fn a_book_whose_m4b_was_not_made_fails_and_its_last_position_is_not_delivered() {
    let (ran, sink) = Setup::new().run(book(&["One.", "NO M4B"], &[&[0], &[1]]), &[0, 1], Recorder::default());
    let failure =
        Failure { code: "internal".into(), message: "The audiobook file could not be made.".into(), reason: None };
    assert_eq!(ran.err(), Some(failure));
    assert_eq!(names(&sink.made), [("out-0000.mp3", Some(0))]);
}

#[test]
fn a_book_that_ends_without_one_of_its_chapters_fails() {
    let parts: &[&[u32]] = &[&[0, 1], &[2]];
    for (texts, positions) in [(["One.", "LOST", "Three."], [0].as_slice()), (["One.", "Two.", "LOST"], &[0, 1])] {
        let (ran, sink) = Setup::new().run(book(&texts, parts), positions, Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"), "{texts:?}");
        assert!(sink.made.iter().all(|(name, _)| name != "book.m4b"), "{texts:?}");
    }
    let (ran, sink) = Setup::new().run(book(&["LOST", "Two.", "Three."], parts), &[0], Recorder::default());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"));
    assert!(sink.made.is_empty());
}

#[test]
fn chapters_are_read_in_order_when_the_positions_are_not() {
    let setup = Setup::new();
    let recipe = book(&["One.", "Two.", "Three.", "Four."], &[&[0], &[1], &[2], &[3]]);
    let (ran, sink) = setup.run(recipe, &[3, 1], Recorder::default());
    ran.unwrap();
    let chapters = &setup.requests("book.start")[0]["chapters"];
    assert_eq!((&chapters[0]["text"], &chapters[1]["text"]), (&json!("Two."), &json!("Four.")));
    assert_eq!(names(&sink.made), [("out-0001.mp3", Some(1)), ("out-0003.mp3", Some(3))]);
}

#[test]
fn two_chapters_with_one_number_are_refused_before_the_book_starts() {
    for numbers in [[json!(2), json!(null)], [json!(0), json!(1)]] {
        let setup = Setup::new();
        let mut recipe = book(&["One.", "Two."], &[&[0, 1]]);
        for (at, number) in numbers.iter().enumerate() {
            recipe.params["chapters"][at]["number"] = number.clone();
        }
        let (ran, _) = setup.run(recipe, &[0], Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("bad_request"), "{numbers:?}");
        assert!(setup.requests("book.start").is_empty());
    }
}

#[test]
fn character_voices_are_imported_and_replaced() {
    let setup = Setup::new();
    let mut recipe = book(&["One."], &[&[0]]);
    recipe.params["voices"] = json!({ "men": "m1", "women": "w1" });
    for id in ["m1", "w1"] {
        let file = format!("{id}.mimvoice");
        std::fs::write(setup.inputs().join(&file), b"voice").unwrap();
        recipe.voices.push(VoiceIn { id: id.into(), file });
    }
    setup.run(recipe, &[0], Recorder::default()).0.unwrap();
    let asked = &setup.requests("book.start")[0];
    assert_eq!(asked["voice_id"], "imported-1");
    assert_eq!(asked["voices"], json!({ "men": "imported-2", "women": "imported-3" }));
}

#[test]
fn a_book_that_fails_keeps_the_chapters_it_made() {
    let recipe = book(&["One.", "Two.", "FAIL no_memory", "Four."], &[&[0], &[1], &[2], &[3]]);
    let (ran, sink) = Setup::new().run(recipe, &[0, 1, 2, 3], Recorder::default());
    assert_eq!(names(&sink.made), [("out-0000.mp3", Some(0)), ("out-0001.mp3", Some(1))]);
    let failure =
        Failure { code: "no_memory".into(), message: "The engine cannot read this chapter.".into(), reason: None };
    assert_eq!(ran.err(), Some(failure));
}

#[test]
fn a_book_that_is_paused_fails_as_internal() {
    let (ran, _) = Setup::new().run(book(&["PAUSE"], &[&[0]]), &[0], Recorder::default());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"));
}

#[test]
fn a_chapter_the_engine_skips_fails_the_part_instead_of_shifting_the_others() {
    let (ran, sink) = Setup::new().run(book(&[" ", "Two."], &[&[0], &[1]]), &[0, 1], Recorder::default());
    let failure = Failure {
        code: "bad_request".into(),
        message: "A chapter of the book has no words to read.".into(),
        reason: None,
    };
    assert_eq!(ran.err(), Some(failure));
    assert!(sink.made.is_empty());
}

#[test]
fn the_wait_for_loading_models_is_not_work() {
    let setup = Setup::new();
    let (ran, _) = setup.run(speak(&["LOADING SLOWLY"]), &[0], Recorder::default());
    let ran = ran.unwrap();
    assert!(ran.load_s >= 1.0, "{}", ran.load_s);
    assert!(ran.work_s > 0.0 && ran.work_s < ran.load_s, "{} {}", ran.work_s, ran.load_s);
}

#[test]
fn a_dub_is_paid_for_by_its_kind_alone() {
    let mut recipe = dub(json!({}));
    for model in [json!(null), json!("auto"), json!("zonos")] {
        recipe.params["model"] = model;
        assert_eq!(refused(&recipe, Kind::Dub, ""), None);
    }
    assert_eq!(refused(&recipe, Kind::Speak, "zonos").as_deref(), Some("mismatch"));
    assert_eq!(refused(&speak(&["Hello."]), Kind::Dub, "").as_deref(), Some("mismatch"));
}

#[test]
fn a_dub_runs_as_one_job_without_review() {
    let setup = Setup::new().media("duration 61.2");
    let (ran, sink) = setup.dub(dub(json!({ "review": true, "speed": 1.1, "path": "/the/users/own.mp4" })), 62);
    let ran = ran.unwrap();
    assert_eq!(ran.audio_s, 0.5);
    assert!(ran.work_s > 0.0);
    let media = setup.inputs().join("media.mp4");
    assert_eq!(setup.requests("redub.probe"), [json!({ "path": media })]);
    let asked = json!({
        "voice_id": "imported-1",
        "target_language": "cs",
        "output_format": "mp3",
        "speed": 1.1,
        "path": media,
        "review": false,
    });
    assert_eq!(setup.requests("redub.dub"), [asked]);
    assert_eq!(sink.progress, [0.25, 1.0]);
}

#[test]
fn the_result_its_sidecar_and_the_done_fields_are_handed_over_in_that_order() {
    let (ran, sink) = Setup::new().media("duration 60").dub(dub(json!({})), 60);
    ran.unwrap();
    let made = [("out-0000.mp3", None), ("out-0000.result.json", None), ("out-0000.done.json", Some(0))];
    assert_eq!(names(&sink.made), made);
}

#[test]
fn a_dub_without_a_sidecar_is_handed_over_without_it() {
    let (ran, sink) = Setup::new().media("duration 60\nNO SIDECAR").dub(dub(json!({})), 60);
    ran.unwrap();
    assert_eq!(names(&sink.made), [("out-0000.mp3", None), ("out-0000.done.json", Some(0))]);
}

#[test]
fn a_dubbed_video_is_handed_over_with_its_sound() {
    let (ran, sink) = Setup::new().media("duration 60").dub(dub(json!({ "output": "video" })), 60);
    ran.unwrap();
    let made = [
        ("out-0000.mp3", None),
        ("out-0000.mp4", None),
        ("out-0000.result.json", None),
        ("out-0000.done.json", Some(0)),
    ];
    assert_eq!(names(&sink.made), made);
}

#[test]
fn the_done_file_holds_no_path() {
    let setup = Setup::new().media("duration 60");
    let (ran, sink) = setup.dub(dub(json!({ "output": "video" })), 60);
    ran.unwrap();
    let done: Value = serde_json::from_slice(&std::fs::read(sink.paths.last().unwrap()).unwrap()).unwrap();
    let segments = json!([{ "start": 0, "end": 1, "text": "Hi." }]);
    let told = json!({
        "format": "mp3",
        "duration_s": 0.5,
        "mode": "dub",
        "segments": segments,
        "language": "en",
        "output": "video",
        "keep_background": true,
    });
    assert_eq!(done, told);
}

#[test]
fn a_file_two_seconds_longer_than_paid_is_accepted_and_three_is_not() {
    for (seconds, code) in [("62", None), ("62.01", Some("mismatch")), ("63", Some("mismatch"))] {
        let setup = Setup::new().media(&format!("duration {seconds}"));
        let (ran, _) = setup.dub(dub(json!({})), 60);
        assert_eq!(ran.err().map(|f| f.code).as_deref(), code, "{seconds}");
        assert_eq!(setup.requests("redub.dub").len(), usize::from(code.is_none()), "{seconds}");
    }
}

#[test]
fn the_longer_of_what_the_header_says_and_what_plays_decides() {
    for (header, plays, code) in [
        ("60", "300", Some("mismatch")),
        ("300", "60", Some("mismatch")),
        ("61.9", "61.9", None),
        ("60", "broken", Some("mismatch")),
        ("60", "none", Some("mismatch")),
    ] {
        let setup = Setup::new().media(&format!("duration {header}\npreview {plays}"));
        let (ran, _) = setup.dub(dub(json!({})), 60);
        assert_eq!(ran.err().map(|f| f.code).as_deref(), code, "{header} {plays}");
        assert_eq!(setup.requests("redub.dub").len(), usize::from(code.is_none()), "{header} {plays}");
    }
}

#[test]
fn a_file_without_sound_or_length_is_refused() {
    let (silent, endless) = ("The media file has no sound to dub.", "The length of the media file cannot be read.");
    for (text, message) in [
        ("duration 60\nNO AUDIO", silent),
        ("duration 0\npreview 1", endless),
        ("duration -1\npreview 1", endless),
        ("duration unknown", endless),
    ] {
        let setup = Setup::new().media(text);
        let (ran, _) = setup.dub(dub(json!({})), 60);
        let failure = Failure { code: "bad_request".into(), message: message.into(), reason: None };
        assert_eq!(ran.err(), Some(failure), "{text}");
        assert!(setup.requests("redub.dub").is_empty(), "{text}");
    }
}

#[test]
fn a_dub_that_lost_the_music_it_was_to_keep_is_not_handed_over() {
    let lost = "duration 60\nNO SEPARATION";
    for (text, params, reason) in [
        (lost, json!({ "keep_background": true }), Some("music_removal_failed")),
        (lost, json!({ "output": "video" }), Some("music_removal_failed")),
        (lost, json!({ "output": "video", "keep_background": false }), None),
        ("duration 60", json!({ "keep_background": true }), None),
    ] {
        let (ran, sink) = Setup::new().media(text).dub(dub(params.clone()), 60);
        let failure = ran.err();
        assert_eq!(failure.as_ref().map(|f| f.code.as_str()), reason.map(|_| "internal"), "{params}");
        assert_eq!(failure.and_then(|f| f.reason).as_deref(), reason, "{params}");
        assert_eq!(sink.made.is_empty(), reason.is_some(), "{params}");
    }
}

#[test]
fn a_dub_needs_a_translator_unless_the_speech_is_named_as_the_target_language() {
    for (parts, source, target, runs) in [
        ("speech better_translation", json!("auto"), json!("cs"), true),
        ("speech translation", json!("auto"), json!("cs"), true),
        ("speech", json!("cs"), json!("cs"), true),
        ("speech", json!("en"), json!(null), true),
        ("speech", json!("auto"), json!("cs"), false),
        ("speech", json!(null), json!("cs"), false),
        ("speech", json!("en"), json!("cs"), false),
    ] {
        let setup = Setup::new().media("duration 60").parts(parts);
        let params = json!({ "source_language": source, "target_language": target });
        let (ran, _) = setup.dub(dub(params.clone()), 60);
        let failure = ran.err().map(|f| (f.code, f.reason));
        let expected = (!runs).then(|| ("not_ready".into(), Some("translation_missing".into())));
        assert_eq!(failure, expected, "{parts} {params}");
    }
}

#[test]
fn an_engine_that_dies_in_a_dub_fails_the_part() {
    let (ran, sink) = Setup::new().media("duration 60\nDIE").dub(dub(json!({})), 60);
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"));
    assert!(sink.made.is_empty());
}

#[test]
fn a_dub_whose_files_cannot_all_be_sent_is_not_delivered() {
    let sink = Recorder { fails_at: Some(1), ..Recorder::default() };
    let (ran, sink) = Setup::new().media("duration 60").run_paid(dub(json!({})), &[0], vec![60], sink);
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("upload"));
    assert_eq!(names(&sink.made), [("out-0000.mp3", None), ("out-0000.result.json", None)]);
}

#[test]
fn a_missing_media_file_fails_before_the_engine_starts() {
    let setup = Setup::new();
    let unnamed = Recipe { media: None, ..dub(json!({})) };
    for recipe in [dub(json!({})), unnamed] {
        assert_eq!(setup.check(&recipe, &[0], &[60]).unwrap_err().code, "missing_input");
    }
    assert_eq!(setup.media("duration 60").check(&dub(json!({})), &[0], &[60]), Ok(()));
}

#[test]
fn a_dub_with_a_file_over_the_limit_hands_over_nothing() {
    for (bytes, code) in [(1000, None), (1001, Some("too_large"))] {
        let mut setup = Setup::new().media(&format!("duration 60\nSIZE {bytes}"));
        setup.limits.file = 1000;
        let recipe = dub(json!({ "output": "video", "keep_background": true }));
        let (ran, sink) = setup.run_paid(recipe, &[0], vec![60], Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), code, "{bytes}");
        assert_eq!(sink.made.len(), if code.is_none() { 4 } else { 0 }, "{bytes}");
    }
}

#[test]
fn a_position_too_large_leaves_the_ones_before_it_delivered() {
    let mut setup = Setup::new();
    setup.limits.file = 50_000;
    let (ran, sink) = setup.run(speak(&["One.", "SIZE 50001", "Three."]), &[0, 1, 2], Recorder::default());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("too_large"));
    assert_eq!(names(&sink.made), [("out-0000.wav", None), ("out-0000.result.json", Some(0))]);
    assert_eq!(setup.requests("tts.generate").len(), 2);
}

#[test]
fn the_largest_file_is_the_one_the_server_links() {
    assert_eq!(Limits::default().file, MAX_FILE);
}

#[test]
fn a_file_over_the_limit_is_not_handed_over_by_any_kind() {
    let whole_book = book(&["One."], &[&[0]]);
    let units = text_units(&whole_book).unwrap();
    for (recipe, units) in [(speak(&["One."]), vec![4]), (whole_book, units), (training(), vec![STEPS])] {
        let mut setup = Setup::new().dataset("Anna");
        setup.limits.file = 1;
        let kind = recipe.kind;
        let (ran, sink) = setup.run_paid(recipe, &[0], units, Recorder::default());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("too_large"), "{kind:?}");
        assert!(sink.made.is_empty(), "{kind:?}");
    }
}

#[test]
fn a_dub_has_one_position_and_one_size() {
    let setup = Setup::new().media("duration 60");
    assert_eq!(setup.check(&dub(json!({})), &[0], &[60]), Ok(()));
    let refused: [(&[u32], &[u64]); 5] =
        [(&[], &[]), (&[1], &[60]), (&[0], &[]), (&[0], &[60, 1]), (&[0, 1], &[60, 1])];
    for (positions, units) in refused {
        let code = setup.check(&dub(json!({})), positions, units).unwrap_err().code;
        assert_eq!(code, "mismatch", "{positions:?} {units:?}");
    }
}

#[test]
fn a_dub_that_asks_for_what_stays_on_the_users_computer_is_refused_by_name() {
    let setup = Setup::new().media("duration 60");
    let asked = [
        ("segments", json!([{ "start": 0, "end": 1, "text": "Hi." }])),
        ("translated", json!(true)),
        ("mode", json!("respeak")),
        ("result_mode", json!("dub")),
        ("images", json!(["/photo.jpg"])),
        ("picture", json!("black")),
        ("transitions", json!(true)),
    ];
    for (name, value) in &asked {
        let failure = setup.check(&dub(json!({ *name: value })), &[0], &[60]).unwrap_err();
        assert_eq!(failure.code, "bad_request", "{name}");
        assert!(failure.message.contains(name), "{}", failure.message);
    }
    let all = dub(asked.iter().map(|(name, value)| ((*name).to_owned(), value.clone())).collect());
    let message = setup.check(&all, &[0], &[60]).unwrap_err().message;
    assert!(asked.iter().all(|(name, _)| message.contains(name)), "{message}");
}

#[test]
fn a_param_that_a_dub_does_not_have_is_refused_and_every_one_it_has_passes() {
    let setup = Setup::new().media("duration 60");
    for params in [json!({ "translate_to": "de" }), json!({ "from_a_newer_app": null })] {
        let name = params.as_object().unwrap().keys().next().unwrap().clone();
        let failure = setup.check(&dub(params), &[0], &[60]).unwrap_err();
        assert_eq!(failure.code, "bad_request");
        assert!(failure.message.contains(&name), "{}", failure.message);
    }
    let unreadable = Recipe { params: json!([]), ..dub(json!({})) };
    assert_eq!(setup.check(&unreadable, &[0], &[60]).unwrap_err().code, "bad_request");

    let described: Value = serde_json::from_str(include_str!("../../api/openapi/methods.json")).unwrap();
    let method = described["methods"].as_array().unwrap().iter().find(|m| m["name"] == "redub.dub").unwrap();
    let every = method["params"]["properties"].as_object().unwrap().keys().map(|name| (name.clone(), Value::Null));
    assert_eq!(setup.check(&dub(every.collect()), &[0], &[60]), Ok(()));
}

#[test]
fn a_dub_does_not_go_on_without_a_part_it_needs() {
    let music = "speech music_removal";
    let translation = "speech translation";
    let cases = [
        (music, json!({}), Some("translation")),
        (translation, json!({ "keep_background": true }), Some("music_removal")),
        (translation, json!({ "output": "video" }), Some("music_removal")),
        (translation, json!({ "output": "video", "keep_background": null }), Some("music_removal")),
        (translation, json!({ "output": "video", "keep_background": false }), None),
        (translation, json!({}), None),
    ];
    for (parts, params, missing) in cases {
        let setup = Setup::new().media("duration 60").parts(parts);
        let (ran, _) = setup.dub(dub(params.clone()), 60);
        let failure = ran.err();
        assert_eq!(failure.as_ref().map(|f| f.code.as_str()), missing.map(|_| "not_ready"), "{params}");
        assert_eq!(failure.as_ref().and_then(|f| f.reason.clone()), missing.map(|part| format!("{part}_missing")));
        assert!(failure.is_none_or(|f| f.message.contains(missing.unwrap())), "{params}");
        assert_eq!(setup.requests("redub.dub").len(), usize::from(missing.is_none()), "{params}");
    }
}

#[test]
fn a_dub_that_fails_is_the_engines_failure() {
    for (line, code) in [("FAIL no_memory", "no_memory"), ("CRASH", "internal")] {
        let (ran, sink) = Setup::new().media(&format!("duration 60\n{line}")).dub(dub(json!({})), 60);
        let failure = ran.err().unwrap();
        assert_eq!(failure.code, code);
        assert!(["The engine cannot dub this file.", "The job crashed."].contains(&failure.message.as_str()));
        assert!(sink.made.is_empty());
    }
}

#[test]
fn a_training_is_paid_for_by_its_kind_alone() {
    assert_eq!(refused(&training(), Kind::Train, ""), None);
    assert_eq!(refused(&training(), Kind::Dub, "").as_deref(), Some("mismatch"));
    assert_eq!(refused(&training(), Kind::Speak, "zonos").as_deref(), Some("mismatch"));
    for recipe in [speak(&["Hello."]), dub(json!({}))] {
        assert_eq!(refused(&recipe, Kind::Train, "").as_deref(), Some("mismatch"));
    }
}

#[test]
fn a_dataset_is_copied_in_order_and_summarised_before_training() {
    let setup = Setup::new().dataset("Anna");
    let mut recipe = training();
    recipe.dataset.reverse();
    let (ran, sink) = setup.train(recipe);
    let ran = ran.unwrap();
    assert_eq!(ran.audio_s, 89.75);
    assert!(ran.work_s > 0.0);
    let asked: Vec<_> = setup.all_requests().iter().map(|r| r["method"].as_str().unwrap().to_owned()).collect();
    let order = ["engine.language", "voices.import", "dataset.summary", "train.start", "voices.export"];
    assert_eq!(asked[..5], order);
    assert_eq!(setup.requests("dataset.summary"), [json!({ "voice_id": "imported-1" })]);
    assert_eq!(setup.requests("train.start"), [json!({ "voice_id": "imported-1", "epochs": EPOCHS })]);
    assert_eq!(setup.voice_files(), ["part1.wav", "part2.wav"]);
    for (part, sent) in [("part1.wav", DATASET[1]), ("part2.wav", DATASET[0])] {
        let copied = std::fs::read(setup.data().join("voices/imported-1/dataset").join(part)).unwrap();
        assert!(copied == std::fs::read(setup.inputs().join(sent)).unwrap(), "{part}");
    }
    assert_eq!(sink.progress, [0.1, 1.0]);
}

#[test]
fn the_trained_voice_is_exported_and_handed_over() {
    let setup = Setup::new().dataset("Anna");
    let (ran, sink) = setup.train(training());
    ran.unwrap();
    assert_eq!(setup.requests("voices.export")[0]["id"], "imported-1");
    assert_eq!(names(&sink.made), [("out-0000.mimvoice", None), ("out-0000.done.json", Some(0))]);
    assert_eq!(std::fs::read(&sink.paths[0]).unwrap(), b"trained");
    let done: Value = serde_json::from_slice(&std::fs::read(&sink.paths[1]).unwrap()).unwrap();
    assert_eq!(done, json!({ "epochs": EPOCHS, "elapsed_s": 12.5 }));
}

#[test]
fn a_trained_voice_whose_files_cannot_all_be_sent_is_not_delivered() {
    let files = [("out-0000.mimvoice", None), ("out-0000.done.json", Some(0))];
    for fails_at in [0, 1] {
        let sink = Recorder { fails_at: Some(fails_at), ..Recorder::default() };
        let (ran, sink) = Setup::new().dataset("Anna").run_paid(training(), &[0], vec![STEPS], sink);
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("upload"));
        assert_eq!(names(&sink.made), files[..=fails_at]);
    }
}

#[test]
fn a_dataset_of_another_length_than_paid_is_a_mismatch() {
    let setup = Setup::new().dataset("Anna");
    assert_eq!(setup.check(&training(), &[0], &[STEPS]), Ok(()));
    let refused: [(&[u32], &[u64]); 7] = [
        (&[0], &[STEPS - 1]),
        (&[0], &[STEPS + 1]),
        (&[], &[]),
        (&[1], &[STEPS]),
        (&[0], &[]),
        (&[0], &[STEPS, 1]),
        (&[0, 1], &[STEPS, 1]),
    ];
    for (positions, units) in refused {
        let code = setup.check(&training(), positions, units).unwrap_err().code;
        assert_eq!(code, "mismatch", "{positions:?} {units:?}");
    }
    let fewer = Recipe { dataset: vec![DATASET[0].into()], ..training() };
    assert_eq!(setup.check(&fewer, &[0], &[STEPS]).unwrap_err().code, "mismatch");
    assert_eq!(setup.train(fewer).0.err().unwrap().code, "mismatch");
    assert!(setup.all_requests().iter().all(|r| r["method"] == "shutdown"));
}

#[test]
fn a_dataset_that_plays_longer_than_its_headers_say_is_not_trained() {
    let setup = Setup::new().dataset("Anna");
    // The header says 10 s.
    wav(&setup.inputs().join(DATASET[1]), 40.0, 8000);
    let (ran, _) = setup.run_paid(training(), &[0], vec![293], Recorder::default());
    assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("mismatch"));
    assert_eq!(setup.requests("dataset.summary").len(), 1);
    assert!(setup.requests("train.start").is_empty());
}

#[test]
fn a_dataset_with_a_missing_or_unreadable_file_is_refused() {
    let setup = Setup::new().dataset("Anna");
    std::fs::write(setup.inputs().join("text.wav"), "no WAV").unwrap();
    for (names, code) in [
        (vec![], "mismatch"),
        (vec![DATASET[0], "gone.wav"], "missing_input"),
        (vec![DATASET[0], "text.wav"], "mismatch"),
    ] {
        let recipe = Recipe { dataset: names.iter().map(|name| (*name).into()).collect(), ..training() };
        assert_eq!(setup.check(&recipe, &[0], &[STEPS]).unwrap_err().code, code, "{names:?}");
    }
}

#[test]
fn a_dataset_file_has_one_plain_name_of_its_own() {
    let setup = Setup::new().dataset("Anna");
    let full = setup.inputs().join(DATASET[0]).display().to_string();
    let bad =
        ["../in.wav", "a/b.wav", "a\\b.wav", "..", ".wav", ".hidden.wav", "data.mp3", "data", "", &full, DATASET[1]];
    std::fs::write(setup.dir.path().join("in.wav"), "outside").unwrap();
    for name in bad {
        let recipe = Recipe { dataset: vec![name.into(), DATASET[1].into()], ..training() };
        assert_eq!(setup.check(&recipe, &[0], &[STEPS]).unwrap_err().code, "bad_request", "{name}");
    }
}

#[test]
fn a_training_takes_only_a_whole_number_of_epochs() {
    let setup = Setup::new().dataset("Anna");
    for (epochs, steps) in [(1, 2), (2000, 2992)] {
        let recipe = Recipe { params: json!({ "epochs": epochs }), ..training() };
        assert_eq!(setup.check(&recipe, &[0], &[steps]), Ok(()), "{epochs}");
    }
    let given = [json!(0), json!(2001), json!(-1), json!(300.5), json!("300"), json!(null), json!(true)];
    let mut refused: Vec<_> = given.map(|epochs| json!({ "epochs": epochs })).to_vec();
    refused.extend([json!({}), json!([]), json!(null)]);
    for name in ["voice_id", "restart", "from_a_newer_app"] {
        refused.push(json!({ "epochs": EPOCHS, name: null }));
    }
    for params in refused {
        let recipe = Recipe { params: params.clone(), ..training() };
        assert_eq!(setup.check(&recipe, &[0], &[STEPS]).unwrap_err().code, "bad_request", "{params}");
    }
}

#[test]
fn a_training_has_one_voice() {
    let setup = Setup::new().dataset("Anna");
    let voice = training().voices[0].clone();
    for voices in [vec![], vec![voice.clone(), voice]] {
        let recipe = Recipe { voices, ..training() };
        assert_eq!(setup.check(&recipe, &[0], &[STEPS]).unwrap_err().code, "bad_request");
    }
}

#[test]
fn a_voice_that_commercial_mode_refuses_is_not_trained() {
    for (voice, reason) in [
        ("PERSONAL", "personal_voice"),
        ("UNSAID not_commercial", "personal_voice"),
        ("UNKNOWN", "voice_origin_unknown"),
        ("UNSAID origin_unknown", "voice_origin_unknown"),
    ] {
        let setup = Setup::new().dataset(voice);
        let failure = setup.train(training()).0.err().unwrap();
        assert_eq!((failure.code.as_str(), failure.reason.as_deref()), ("bad_request", Some(reason)));
        assert!(setup.voice_files().is_empty(), "{voice}");
        assert!(setup.requests("dataset.summary").is_empty() && setup.requests("train.start").is_empty(), "{voice}");
    }
}

/// A LIST chunk as libsndfile writes the engine's comment into a WAV.
fn comment(text: &str) -> Vec<u8> {
    let mut text = text.as_bytes().to_vec();
    text.push(0);
    text.resize(text.len().next_multiple_of(2), 0);
    let size = |bytes: usize| (bytes as u32).to_le_bytes();
    [b"LIST", size(text.len() + 12).as_slice(), b"INFOICMT", &size(text.len()), &text].concat()
}

#[test]
fn a_recording_that_commercial_mode_refuses_is_not_sent_to_the_engine() {
    let unknown = "Mimvox: the origin of this sound is not known";
    let too_large = [b"LIST".as_slice(), &(2_u32 << 20).to_le_bytes()].concat();
    for (chunk, reason) in [
        (comment("AI-generated with Mimvox"), Some("personal_voice")),
        (comment(unknown), None),
        ([comment(unknown), comment("AI-generated with Mimvox")].concat(), Some("personal_voice")),
        (too_large, Some("voice_origin_unknown")),
        (comment("AI-generated with Mimvox, licence MVX-0427193"), None),
        (comment("Recorded at home"), None),
    ] {
        for before_the_sound in [true, false] {
            let setup = Setup::new().dataset("Anna");
            let file = setup.inputs().join(DATASET[1]);
            let mut wav = std::fs::read(&file).unwrap();
            let at = if before_the_sound { 36 } else { wav.len() };
            wav.splice(at..at, chunk.clone());
            std::fs::write(&file, wav).unwrap();
            let failure = setup.check(&training(), &[0], &[STEPS]).err();
            let told = failure.map(|f| (f.code, f.reason));
            // Before the sound a chunk past the end of the file hides it.
            let expected = match reason {
                Some(_) if before_the_sound && chunk.len() == 8 => Some(("mismatch".into(), None)),
                reason => reason.map(|reason| ("bad_request".into(), Some(reason.into()))),
            };
            assert_eq!(told, expected, "{:?} {before_the_sound}", String::from_utf8_lossy(&chunk));
        }
    }
}

/// The engine leaves the tag in the recording when the user answers where it comes from.
#[test]
fn a_recording_of_once_unknown_origin_is_trained_in_a_voice_that_is_clean() {
    let setup = Setup::new().dataset("Anna");
    let file = setup.inputs().join(DATASET[1]);
    let mut wav = std::fs::read(&file).unwrap();
    wav.extend(comment("Mimvox: the origin of this sound is not known"));
    std::fs::write(&file, wav).unwrap();
    assert_eq!(setup.train(training()).0.err(), None);
    assert_eq!(setup.requests("train.start").len(), 1);
}

#[test]
fn too_little_usable_speech_fails_with_the_engines_sentence() {
    let setup = Setup::new().dataset("NOISY");
    let (ran, _) = setup.train(training());
    let message = "Only about 0 min so far.".into();
    assert_eq!(ran.err(), Some(Failure { code: "bad_request".into(), message, reason: None }));
    assert!(setup.requests("train.start").is_empty());
}

#[test]
fn a_training_error_is_passed_on() {
    let (ran, sink) = Setup::new().dataset("FAIL no_memory").train(training());
    let message = "The training of FAIL no_memory failed.".into();
    assert_eq!(ran.err(), Some(Failure { code: "no_memory".into(), message, reason: None }));
    assert!(sink.made.is_empty());
}

#[test]
fn a_training_that_is_paused_or_loses_its_engine_fails_as_internal() {
    for voice in ["PAUSE", "DIE"] {
        let (ran, sink) = Setup::new().dataset(voice).train(training());
        assert_eq!(ran.err().map(|f| f.code).as_deref(), Some("internal"), "{voice}");
        assert!(sink.made.is_empty());
    }
}

#[test]
fn a_training_that_does_not_end_fails_as_timeout_at_the_deadline() {
    let mut setup = Setup::new().dataset("SILENT");
    setup.deadline_in = Some(Duration::from_secs(1));
    assert_eq!(setup.train(training()).0.err().map(|f| f.code).as_deref(), Some("timeout"));
}

#[test]
fn a_training_that_learns_again_never_goes_back() {
    let (ran, sink) = Setup::new().dataset("AGAIN").train(training());
    ran.unwrap();
    assert_eq!(sink.progress, [0.1, 0.6, 0.6, 1.0]);
}

#[test]
fn a_worker_without_the_training_part_is_not_ready() {
    let setup = Setup::new().dataset("Anna").parts("speech translation");
    let failure = setup.train(training()).0.err().unwrap();
    assert_eq!((failure.code.as_str(), failure.reason.as_deref()), ("not_ready", Some("training_missing")));
    assert!(setup.requests("voices.import").is_empty());
}

/// The texts between each `before` and the next quote.
fn quoted(source: &str, before: &str) -> BTreeSet<String> {
    source.split(before).skip(1).filter_map(|rest| rest.split('"').next()).map(str::to_owned).collect()
}

#[test]
fn the_worker_and_the_fake_engine_use_only_what_the_real_engine_has() {
    let described: Value = serde_json::from_str(include_str!("../../api/openapi/methods.json")).unwrap();
    let names = |kind: &str| -> BTreeSet<String> {
        described[kind].as_array().unwrap().iter().map(|entry| entry["name"].as_str().unwrap().to_owned()).collect()
    };
    let worker = concat!(
        include_str!("../src/recipe.rs"),
        include_str!("../src/recipe/book.rs"),
        include_str!("../src/recipe/dub.rs"),
        include_str!("../src/recipe/train.rs")
    );
    let fake = include_str!("fake_engine_src/mimvox_engine/__main__.py");

    let mut called = quoted(worker, ".call(\"");
    called.extend(quoted(worker, "start_job(engine, \""));
    called.extend(quoted(worker, ".call_within(\""));
    let known = [
        "book.start",
        "dataset.summary",
        "engine.language",
        "redub.dub",
        "redub.probe",
        "train.start",
        "tts.generate",
        "voices.export",
        "voices.import",
    ];
    assert_eq!(called, known.map(String::from).into());
    called.extend(quoted(fake, "method == \""));
    assert!(called.is_subset(&names("methods")), "{called:?}");

    let mut events = quoted(fake, "\"event\": \"");
    events.extend(quoted(fake, " tell(\""));
    for sent in ["ready", "models", "tts.done", "book.chapter", "redub.done", "train.done"] {
        assert!(events.contains(sent), "{events:?}");
    }
    for family in ["tts.", "book.", "redub.", "train.", "job."] {
        let heard = quoted(worker, &format!("\"{family}")).into_iter().map(|name| format!("{family}{name}"));
        events.extend(heard.filter(|name| !called.contains(name)));
    }
    assert!(events.is_subset(&names("events")), "{events:?}");
}
