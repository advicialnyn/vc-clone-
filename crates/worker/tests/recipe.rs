//! Runs recipes on the engine in tests/fake_engine_src.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::python;
use mimvox_engine_client::EngineConfig;
use mimvox_engine_client::path::FullPath;
use mimvox_licence::cloud::{Kind, Recipe, VoiceIn, text_units};
use mimvox_worker::engine::Engine;
use mimvox_worker::recipe::{Failure, Limits, MadeFile, Part, Ran, Sink, check, check_paid, run_with};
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

    fn run(&self, recipe: Recipe, positions: &[u32], mut sink: Recorder) -> (Result<Ran, Failure>, Recorder) {
        let mut engine = self.start().unwrap();
        if let Some(left) = self.deadline_in {
            engine.set_deadline(Instant::now() + left);
        }
        let limits = self.limits;
        let (inputs, positions) = (self.inputs(), positions.to_vec());
        let (tell, ran) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let sizes = text_units(&recipe).unwrap();
            let units: Vec<u64> = positions.iter().map(|&i| sizes[i as usize]).collect();
            let part = Part { recipe: &recipe, positions: &positions, units: &units, language: "uk", inputs: &inputs };
            let result = check(&part).and_then(|()| run_with(&engine, &part, &mut sink, limits));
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
fn a_sink_that_fails_stops_the_run() {
    let setup = Setup::new();
    let sink = Recorder { fails: true, ..Recorder::default() };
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
    let worker = concat!(include_str!("../src/recipe.rs"), include_str!("../src/recipe/book.rs"));
    let fake = include_str!("fake_engine_src/mimvox_engine/__main__.py");

    let mut called = quoted(worker, ".call(\"");
    called.extend(quoted(worker, "start_job(engine, \""));
    assert_eq!(called, ["book.start", "engine.language", "tts.generate", "voices.import"].map(String::from).into());
    called.extend(quoted(fake, "method == \""));
    assert!(called.is_subset(&names("methods")), "{called:?}");

    let mut events = quoted(fake, "\"event\": \"");
    events.extend(quoted(fake, " tell(\""));
    for sent in ["ready", "models", "tts.done", "book.chapter"] {
        assert!(events.contains(sent), "{events:?}");
    }
    for family in ["tts.", "book.", "job."] {
        let heard = quoted(worker, &format!("\"{family}")).into_iter().map(|name| format!("{family}{name}"));
        events.extend(heard.filter(|name| !called.contains(name)));
    }
    assert!(events.is_subset(&names("events")), "{events:?}");
}
