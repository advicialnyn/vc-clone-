use super::*;
use crate::engine::protocol::Event;
use crate::ui::queue::listen;
use rune::runtime::{Env, Runtime};
use serde_json::Value;

fn app(mode: RedubMode) -> AppState {
    let mut s = AppState::default();
    demo_dub_file(&mut s);
    set_mode(&mut s, mode);
    file(&mut s, "a.mp3");
    s.shell.asked = Some(Vec::new());
    s
}

/// The tab takes this file, as a drop does.
fn file(s: &mut AppState, name: &str) {
    set_file(s, FullPath::full(Path::new("/films").join(name)).unwrap());
    let f = s.redub.file.as_mut().unwrap();
    f.probe = Probe::Ready(RedubProbe { duration_s: 60.0, has_audio: true, ..Default::default() });
}

fn write_text(s: &mut AppState) {
    s.speak.text = TextEdit::new("A text.");
    speak::generate(s);
    queue::pump(s);
}

fn asked(s: &AppState) -> Vec<(&str, &Value)> {
    let jobs = |m: &str| m.starts_with("redub.") || m.starts_with("tts.generate");
    s.shell.asked.iter().flatten().map(|(m, p)| (m.as_str(), p)).filter(|(m, _)| jobs(m)).collect()
}

fn methods(s: &AppState) -> Vec<&str> {
    asked(s).into_iter().map(|(m, _)| m).collect()
}

fn hear(s: &mut AppState, msg: EngineMsg) {
    queue::on_engine(s, &msg);
    speak::on_engine(s, &msg);
    on_engine(s, &msg);
    queue::pump(s);
}

fn answer(s: &mut AppState, method: &str, result: Result<Value, EngineError>) {
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == method).expect(method);
    hear(s, EngineMsg::Response { id: at as u64 + 1, result });
}

fn begun(s: &mut AppState, method: &str) {
    answer(s, method, Ok(json!({ "job": "job1" })));
}

fn event(s: &mut AppState, name: &str, data: Value) {
    hear(s, EngineMsg::Event(Event { event: name.into(), job: Some("job1".into()), data }));
}

fn finished(s: &mut AppState) {
    event(s, "redub.done", json!({ "path": "/o/r.wav", "duration_s": 60.0, "elapsed_s": 30.0 }));
}

fn transcript(words: &[&str]) -> Value {
    let line = |(i, said): (usize, &&str)| json!({ "start": i, "end": i + 1, "text": said, "source_text": "x" });
    let lines: Vec<Value> = words.iter().enumerate().map(line).collect();
    json!({ "language": "en", "source_language": "uk", "translated": true, "segments": lines })
}

fn states(s: &AppState) -> Vec<(&str, Status)> {
    s.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect()
}

fn shown(s: &AppState) -> Vec<&str> {
    s.redub.segments.iter().map(|g| g.edit.text.as_str()).collect()
}

fn why(s: &AppState, at: usize) -> &str {
    s.queue.items[at].error.as_deref().unwrap_or_default()
}

fn window(s: AppState) -> Runtime<AppState> {
    crate::i18n::set_for_thread(crate::i18n::Lang::En);
    let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 900.0), Env::new(true, 1.0), text);
    rt.frame(0.1);
    rt
}

fn hold(s: &mut AppState) {
    s.train.phase = train::Phase::Running;
}

fn free(s: &mut AppState) {
    s.train.phase = train::Phase::Idle;
}

#[test]
fn two_jobs_and_a_text_are_made_in_a_row() {
    let mut s = app(RedubMode::Dub);
    s.redub.to = "de".into();
    start_primary(&mut s);
    file(&mut s, "b.mp3");
    s.redub.to = "fr".into();
    start_primary(&mut s);
    write_text(&mut s);
    use Status::*;
    assert_eq!(states(&s), [("a.mp3", Running), ("b.mp3", Waiting), ("A text.", Waiting)]);
    assert_eq!(methods(&s), ["redub.dub"]);
    s.redub.to = "pl".into();
    s.shell.active_voice = Some("pro".into());
    begun(&mut s, "redub.dub");
    finished(&mut s);
    assert_eq!(states(&s), [("a.mp3", Done), ("b.mp3", Running), ("A text.", Waiting)]);
    let second = asked(&s)[1].1;
    assert_eq!(second["path"], "/films/b.mp3");
    assert_eq!((&second["target_language"], &second["voice_id"]), (&json!("fr"), &json!("me")), "as it was added");
    begun(&mut s, "redub.dub");
    finished(&mut s);
    assert_eq!(methods(&s), ["redub.dub", "redub.dub", "tts.generate"]);
    let made: Vec<_> = s.redub.history.iter().map(|r| (r.name.as_str(), r.to.as_deref())).collect();
    assert_eq!(made, [("b.mp3", Some("fr")), ("a.mp3", Some("de"))]);
    assert_eq!(s.redub.result, Some(s.redub.history[0].id), "only the open file shows its result");
}

#[test]
fn every_job_of_the_tab_can_wait() {
    type Ready = fn(&mut AppState);
    let lines: Ready = |s| {
        demo_segments(s);
        s.redub.transcript_lang = Some("en".into());
    };
    let review: Ready = |s| {
        demo_segments(s);
        s.redub.reviewing = true;
    };
    let tracks: Ready = |s| editor::demo(s);
    let jobs: [(RedubMode, Ready, Ready, &str); 9] = [
        (RedubMode::Dub, |_| (), start_primary, "redub.dub"),
        (RedubMode::Dub, |s| s.redub.review_first = true, start_primary, "redub.dub"),
        (RedubMode::Dub, review, start_primary, "redub.render"),
        (RedubMode::Respeak, lines, start_primary, "redub.render"),
        (RedubMode::Respeak, |_| (), start_transcribe, "redub.transcribe"),
        (RedubMode::Convert, |_| (), start_primary, "redub.render"),
        (RedubMode::Subtitles, lines, start_primary, "redub.render"),
        (RedubMode::Tracks, |_| (), start_primary, "redub.tracks"),
        (RedubMode::Tracks, tracks, |s| export_tracks(s, false), "redub.tracks_export"),
    ];
    for (mode, ready, press, method) in jobs {
        let mut s = app(mode);
        ready(&mut s);
        hold(&mut s);
        press(&mut s);
        assert_eq!(states(&s), [("a.mp3", Status::Waiting)], "{method}");
        assert!(asked(&s).is_empty() && s.redub.error.is_none());
        assert!(s.shell.toasts.iter().any(|toast| toast.text == tf("queue.added", &[("n", &1)])));
        free(&mut s);
        queue::pump(&mut s);
        assert_eq!((methods(&s), states(&s)[0].1), (vec![method], Status::Running), "{mode:?}");
        assert!(!s.queue.items[0].preset.is_empty());
    }
}

#[test]
fn the_buttons_say_what_a_press_does() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    type Change = fn(&mut AppState);
    let states: [(&str, Change, bool, bool); 6] = [
        ("free", |_| (), false, true),
        ("training", hold, true, true),
        ("paused", |s| s.queue.set_paused(true), true, true),
        ("a job of the open file", |s| demo(s, "redub.dub", ("translate", 5.0), 0.0), true, true),
        (
            "a job of another file",
            |s| {
                demo(s, "redub.dub", ("translate", 5.0), 0.0);
                file(s, "b.mp3");
            },
            true,
            true,
        ),
        ("no voice", |s| s.shell.active_voice = None, false, false),
    ];
    for (name, change, queued, on) in states {
        let mut s = app(RedubMode::Dub);
        s.screen = Screen::Redub;
        change(&mut s);
        let rt = window(s);
        let all = rt.elements();
        let button = all.iter().find(|e| e.key.as_deref() == Some("render")).expect(name);
        let label = if queued { t("speak.add_to_queue") } else { t("redub.go_dub") };
        assert_eq!((button.label.as_deref(), button.focusable), (Some(label.as_str()), on), "{name}");
        let here = name == "a job of the open file";
        assert_eq!(all.iter().any(|e| e.key.as_deref() == Some("cancel-render")), here, "{name}");
    }
}

#[test]
fn a_video_with_subtitles_is_made_beside_a_book() {
    let mut s = app(RedubMode::Subtitles);
    s.book.start_req = Some(99);
    assert!(waits(&s), "a transcription waits for the book");
    demo_segments(&mut s);
    assert!(!waits(&s));
    start_primary(&mut s);
    assert_eq!((methods(&s), states(&s).len()), (vec!["redub.render"], 0));
    assert!(waits(&s), "the next one waits");
    begun(&mut s, "redub.render");
    finished(&mut s);
    assert_eq!((s.redub.history.len(), s.redub.busy()), (1, false));
}

#[test]
fn lines_to_review_wait_for_the_user_in_the_tab_and_on_the_item() {
    let mut s = app(RedubMode::Dub);
    s.redub.review_first = true;
    start_primary(&mut s);
    begun(&mut s, "redub.dub");
    event(&mut s, "redub.transcript", transcript(&["One.", "Two."]));
    assert_eq!((states(&s), shown(&s)), (vec![("a.mp3", Status::Done)], vec!["One.", "Two."]));
    assert!(s.redub.reviewing);
    s.redub.segments[0].edit = TextEdit::new("First.");
    hold(&mut s);
    start_primary(&mut s);
    let sent = &s.queue.items[1].params;
    assert_eq!((&sent["segments"][0]["text"], &sent["result_mode"]), (&json!("First."), &json!("dub")));

    file(&mut s, "b.mp3");
    assert!(shown(&s).is_empty());
    let first = s.queue.items[0].id;
    open(&mut s, first);
    assert_eq!(s.redub.open_file(), Some(Path::new("/films/a.mp3")));
    assert_eq!((shown(&s), s.redub.reviewing), (vec!["First.", "Two."], true), "as they were edited");
    s.redub.segments[1].edit = TextEdit::new("Second.");
    open(&mut s, first);
    assert_eq!(shown(&s), ["First.", "Second."], "opening them again keeps the edits");

    free(&mut s);
    queue::pump(&mut s);
    begun(&mut s, "redub.render");
    finished(&mut s);
    assert_eq!(shown(&s), ["First.", "Second."], "lines changed since stay");
    assert_eq!(s.redub.history[0].mode, Some(RedubMode::Dub));
}

#[test]
fn a_finished_dub_clears_the_lines_it_was_made_of() {
    let mut s = app(RedubMode::Dub);
    demo_segments(&mut s);
    s.redub.reviewing = true;
    start_primary(&mut s);
    begun(&mut s, "redub.render");
    set_mode(&mut s, RedubMode::Convert);
    finished(&mut s);
    set_mode(&mut s, RedubMode::Dub);
    assert!(shown(&s).is_empty() && !s.redub.reviewing);
}

#[test]
fn lines_of_another_file_come_with_the_button_of_their_row() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app(RedubMode::Respeak);
    start_transcribe(&mut s);
    begun(&mut s, "redub.transcribe");
    file(&mut s, "b.mp3");
    demo_segments(&mut s);
    let own = s.redub.segments.len();
    set_mode(&mut s, RedubMode::Dub);
    event(&mut s, "redub.transcript", transcript(&["One."]));
    assert_eq!(s.redub.others[0].1.segments.len(), own, "the open file keeps its lines");
    s.screen = Screen::Queue;
    let id = s.queue.items[0].id;
    let mut rt = window(s);
    let said = format!("{} · {} · {}", t("queue.lines_ready"), t("redub.mode_respeak"), t("redub.transcribe"));
    assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some(said.as_str())), "{said}");
    rt.click(&format!("queue-edit-open-{id}"));
    let s = &rt.state;
    assert_eq!((s.screen, s.redub.mode), (Screen::Redub, RedubMode::Respeak));
    assert_eq!((s.redub.open_file(), shown(s)), (Some(Path::new("/films/a.mp3")), vec!["One."]));
}

#[test]
fn a_second_review_does_not_replace_the_one_being_edited() {
    let mut s = app(RedubMode::Dub);
    s.redub.review_first = true;
    start_primary(&mut s);
    start_primary(&mut s);
    for said in ["One.", "Uno."] {
        begun(&mut s, "redub.dub");
        event(&mut s, "redub.transcript", transcript(&[said]));
    }
    assert_eq!(shown(&s), ["One."]);
    let second = s.queue.items[1].id;
    open(&mut s, second);
    assert_eq!(shown(&s), ["Uno."]);
}

#[test]
fn no_speech_fails_the_item_and_the_next_one_starts() {
    let mut s = app(RedubMode::Respeak);
    start_transcribe(&mut s);
    write_text(&mut s);
    begun(&mut s, "redub.transcribe");
    event(&mut s, "redub.transcript", transcript(&[]));
    assert_eq!(states(&s), [("a.mp3", Status::Failed), ("A text.", Status::Running)]);
    assert_eq!(
        (why(&s, 0), s.redub.error.as_deref()),
        (t("redub.no_speech").as_str(), Some(t("redub.no_speech").as_str()))
    );
}

#[test]
fn a_split_goes_to_its_own_file() {
    let made = json!({ "path": "", "elapsed_s": 5.0, "project": {
        "id": "0123456789ab", "folder": std::env::temp_dir(), "duration_s": 60.0, "has_video": false,
        "tracks": [{ "track": "music", "file": "m.flac", "path": "/p/m.flac", "peaks": "/p/none", "duration_s": 60.0 }],
    } });
    for another in [false, true] {
        let mut s = app(RedubMode::Tracks);
        start_primary(&mut s);
        begun(&mut s, "redub.tracks");
        if another {
            file(&mut s, "b.mp3");
        }
        event(&mut s, "redub.done", made.clone());
        assert_eq!((s.redub.editor.project.is_some(), states(&s)[0].1), (!another, Status::Done));
        let id = s.queue.items[0].id;
        open(&mut s, id);
        assert!(s.redub.editor.project.is_some() && splitting(&s), "{another}");
        assert!(s.redub.history.is_empty());
    }
}

#[test]
fn cancel_ends_the_running_item_and_the_next_one_starts() {
    for early in [false, true] {
        let mut s = app(RedubMode::Convert);
        start_primary(&mut s);
        file(&mut s, "b.mp3");
        start_primary(&mut s);
        if early {
            jobs::cancel(&mut s);
            assert_eq!(states(&s)[0].1, Status::Running, "the engine has not named the job yet");
            begun(&mut s, "redub.render");
        } else {
            begun(&mut s, "redub.render");
            jobs::cancel(&mut s);
            queue::pump(&mut s);
        }
        assert_eq!(states(&s), [("a.mp3", Status::Stopped), ("b.mp3", Status::Running)]);
        assert_eq!(methods(&s), ["redub.render", "redub.cancel", "redub.render"]);
        answer(&mut s, "redub.render", Err(EngineError::new("busy", "")));
        assert_eq!(states(&s)[1].1, Status::Waiting, "the engine still ends the first");
        event(&mut s, "redub.error", json!({ "code": "cancelled", "message": "" }));
        assert_eq!(states(&s), [("a.mp3", Status::Stopped), ("b.mp3", Status::Running)]);
        let first = s.queue.items[0].id;
        queue::retry(&mut s, first);
        assert_eq!(states(&s), [("b.mp3", Status::Running), ("a.mp3", Status::Waiting)]);
    }
}

#[test]
fn a_job_waits_again_after_the_engine_stopped() {
    let mut s = app(RedubMode::Convert);
    start_primary(&mut s);
    begun(&mut s, "redub.render");
    let ready = s.shell.engine.clone();
    s.shell.set_engine(EngineStatus::Starting { since: 0.0 });
    hear(&mut s, EngineMsg::Exited { code: Some(1), stderr_tail: String::new() });
    assert_eq!((states(&s)[0].1, s.redub.busy(), &s.redub.error), (Status::Waiting, false, &None));
    s.shell.set_engine(ready);
    queue::pump(&mut s);
    assert_eq!((methods(&s), s.queue.items[0].starts), (vec!["redub.render", "redub.render"], 2));
}

#[test]
fn a_paused_queue_starts_no_job() {
    let mut s = app(RedubMode::Convert);
    s.queue.set_paused(true);
    start_primary(&mut s);
    assert_eq!((states(&s)[0].1, asked(&s).len()), (Status::Waiting, 0));
    s.queue.set_paused(false);
    queue::pump(&mut s);
    assert_eq!(states(&s)[0].1, Status::Running);
}

#[test]
fn a_job_is_made_in_the_mode_that_is_on_at_its_turn() {
    type Change = fn(&mut AppState);
    let cases: [(Change, &str); 3] = [
        (|s| s.shell.voices[0].not_commercial = true, "licence.choose_voice"),
        (
            |s| {
                note(s, 1, |notes| notes.personal = true);
            },
            "licence.why_made",
        ),
        (|_| (), ""),
    ];
    for (change, said) in cases {
        let mut s = app(RedubMode::Convert);
        hold(&mut s);
        start_primary(&mut s);
        write_text(&mut s);
        licence::demo(&mut s, true, true);
        change(&mut s);
        free(&mut s);
        queue::pump(&mut s);
        if said.is_empty() {
            begun(&mut s, "redub.render");
            finished(&mut s);
            assert!(!s.queue.items[0].personal && !s.redub.history[0].personal);
        } else {
            assert_eq!((states(&s)[0].1, why(&s, 0)), (Status::Failed, t(said).as_str()));
            assert_eq!(states(&s)[1].1, Status::Running, "the queue goes on");
            assert_eq!(s.redub.error.as_deref(), Some(t(said).as_str()), "the tab says it too");
        }
    }
}

#[test]
fn a_job_whose_file_voice_or_module_is_gone_says_what_to_do() {
    type Change = fn(&mut AppState);
    let voice = voice_gone();
    let cases: [(Change, String); 2] = [
        (|s| s.shell.voices.retain(|v| v.id != "me"), voice),
        (|s| s.shell.components = Some(vec!["speech".into()]), t("redub.dub_needs_translation")),
    ];
    for (change, said) in cases {
        let mut s = app(RedubMode::Dub);
        hold(&mut s);
        start_primary(&mut s);
        file(&mut s, "b.mp3");
        write_text(&mut s);
        change(&mut s);
        free(&mut s);
        queue::pump(&mut s);
        assert_eq!((states(&s)[0].1, why(&s, 0)), (Status::Failed, said.as_str()));
        assert_eq!((states(&s)[1].1, &s.redub.error), (Status::Running, &None), "the open file is another one");
    }

    let folder = std::env::temp_dir().join(format!("mimvox-edit-gone-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let film = folder.join("film.mp3");
    std::fs::write(&film, b"x").unwrap();
    let mut s = app(RedubMode::Convert);
    s.redub.file.as_mut().unwrap().path = film.clone();
    hold(&mut s);
    start_primary(&mut s);
    std::fs::remove_file(&film).unwrap();
    free(&mut s);
    let item = s.queue.items[0].clone();
    assert_eq!(gone(&item), Some(tf("redub.file_gone", &[("name", &"film.mp3")])));
    std::fs::write(&film, b"x").unwrap();
    assert_eq!(gone(&item), None);
    std::fs::remove_dir_all(&folder).unwrap();
}

fn voice_gone() -> String {
    tf("redub.voice_gone", &[("voice", &"My voice")])
}

#[test]
fn a_job_waits_for_the_list_of_voices() {
    let mut s = app(RedubMode::Dub);
    hold(&mut s);
    start_primary(&mut s);
    free(&mut s);
    let voices = std::mem::take(&mut s.shell.voices);
    shell::refresh_voices(&mut s);
    queue::pump(&mut s);
    assert_eq!(states(&s)[0].1, Status::Waiting);
    let at = s.shell.asked.as_ref().unwrap().len() as u64;
    shell::on_engine(&mut s, &EngineMsg::Response { id: at, result: Ok(json!({ "voices": [] })) });
    s.shell.voices = voices;
    queue::pump(&mut s);
    assert_eq!(states(&s)[0].1, Status::Running);
}

#[test]
fn the_player_passes_the_jobs_by() {
    let mut s = app(RedubMode::Convert);
    start_primary(&mut s);
    write_text(&mut s);
    let text = s.queue.items[1].id;
    s.queue.started(text);
    assert_eq!(listen::next_after(&s.queue.items, None, true), listen::Next::Live(text));
}

#[test]
fn the_time_left_counts_a_job_once_its_speed_is_known() {
    let mut s = app(RedubMode::Convert);
    start_primary(&mut s);
    assert_eq!(speak::queue_time(&s), None);
    begun(&mut s, "redub.render");
    finished(&mut s);
    hold(&mut s);
    start_primary(&mut s);
    assert_eq!(speak::queue_time(&s), Some(book::fmt_len(30.0)));
}

#[test]
fn lines_of_an_item_survive_a_restart() {
    let mut s = app(RedubMode::Dub);
    s.redub.review_first = true;
    start_primary(&mut s);
    begun(&mut s, "redub.dub");
    file(&mut s, "b.mp3");
    event(&mut s, "redub.transcript", transcript(&["One."]));
    let text = serde_json::to_string(&s.queue.file()).unwrap();
    let mut s = app(RedubMode::Convert);
    s.queue.load(serde_json::from_str(&text).unwrap());
    let id = s.queue.items[0].id;
    open(&mut s, id);
    assert_eq!((shown(&s), s.redub.mode), (vec!["One."], RedubMode::Dub));
}

#[test]
fn a_job_that_failed_opens_with_the_lines_it_was_added_with() {
    let mut s = app(RedubMode::Respeak);
    demo_segments(&mut s);
    let lines: Vec<String> = shown(&s).into_iter().map(str::to_owned).collect();
    start_primary(&mut s);
    begun(&mut s, "redub.render");
    file(&mut s, "b.mp3");
    event(&mut s, "redub.error", json!({ "code": "internal", "message": "" }));
    assert_eq!(states(&s)[0].1, Status::Failed);
    let id = s.queue.items[0].id;
    open(&mut s, id);
    assert_eq!(shown(&s), lines);
}

fn models(s: &mut AppState, status: &str) {
    shell_hears(
        s,
        EngineMsg::Event(Event { event: "models".into(), job: None, data: json!({ "tts": status, "rvc": status }) }),
    );
}

fn shell_hears(s: &mut AppState, msg: EngineMsg) {
    shell::on_engine(s, &msg);
    train::on_engine(s, &msg);
    hear(s, msg);
}

fn voices_listed(s: &mut AppState) {
    let asked = s.shell.asked.as_ref().unwrap();
    let Some(at) = asked.iter().rposition(|(m, _)| m == "voices.list") else { return };
    let voice = |id: &str| json!({ "id": id, "name": id, "trained": true, "ready": true });
    let voices: Vec<Value> = s.shell.voices.iter().map(|v| voice(&v.id)).collect();
    shell_hears(s, EngineMsg::Response { id: at as u64 + 1, result: Ok(json!({ "voices": voices })) });
}

fn refuse(s: &mut AppState, reason: &str) {
    let asked = s.shell.asked.as_ref().unwrap();
    let job = |(m, _): &(String, Value)| m.starts_with("redub.") || m.starts_with("tts.generate");
    let at = asked.iter().rposition(job).unwrap() as u64 + 1;
    let mut e = EngineError::new("not_ready", "The engine is still loading its models. Try again in a moment.");
    e.reason = Some(reason.into());
    shell_hears(s, EngineMsg::Response { id: at, result: Err(e) });
}

/// `train.done` and `train.paused` come while the models still say `paused`; Edit's jobs are refused as `loading` then.
#[test]
fn what_waited_for_a_training_starts_when_the_models_are_back() {
    type Add = fn(&mut AppState);
    let kinds: [(Add, &str, &str); 3] = [
        (start_primary, "redub.render", "loading"),
        (write_text, "tts.generate", "loading"),
        (write_text, "tts.generate", "paused"),
    ];
    let ends = [
        ("train.done", json!({ "voice_id": "me", "epochs": 3, "elapsed_s": 9.0 })),
        ("train.paused", json!({ "voice_id": "me", "epoch": 1, "total_epochs": 3 })),
        ("train.error", json!({ "code": "cancelled", "message": "" })),
    ];
    for (add, method, reason) in kinds {
        for (event, data) in &ends {
            let mut s = app(RedubMode::Convert);
            hold(&mut s);
            models(&mut s, "paused");
            add(&mut s);
            file(&mut s, "b.mp3");
            add(&mut s);
            assert!(asked(&s).is_empty(), "the training goes first");
            let ended = Event { event: (*event).into(), job: Some("job9".into()), data: data.clone() };
            shell_hears(&mut s, EngineMsg::Event(ended));
            voices_listed(&mut s);
            assert_eq!(methods(&s), [method], "{event}");
            refuse(&mut s, reason);
            assert_eq!(methods(&s), [method], "{event}: not again before the engine says something");
            models(&mut s, "loading");
            refuse(&mut s, "loading");
            models(&mut s, "ready");
            let states: Vec<Status> = s.queue.items.iter().map(|i| i.status).collect();
            assert_eq!(states, [Status::Running, Status::Waiting], "{method} {event} {reason}");
            assert_eq!(s.queue.items[0].starts, 1, "a refusal is no start");
        }
    }
}

fn split_of(id: &str) -> Value {
    json!({ "path": "", "elapsed_s": 5.0, "project": {
        "id": id, "folder": "/gone", "duration_s": 60.0, "has_video": false,
        "tracks": [{ "track": "music", "file": "m.flac", "path": "/p/m.flac", "peaks": "/p/none", "duration_s": 60.0 }],
    } })
}

#[test]
fn clear_finished_leaves_what_waits_for_the_user_and_remove_asks() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app(RedubMode::Tracks);
    start_primary(&mut s);
    set_mode(&mut s, RedubMode::Respeak);
    start_transcribe(&mut s);
    set_mode(&mut s, RedubMode::Convert);
    start_primary(&mut s);
    file(&mut s, "z.mp3");
    begun(&mut s, "redub.tracks");
    event(&mut s, "redub.done", split_of("0123456789ab"));
    begun(&mut s, "redub.transcribe");
    event(&mut s, "redub.transcript", transcript(&["One."]));
    begun(&mut s, "redub.render");
    finished(&mut s);
    s.screen = Screen::Queue;
    let mut rt = window(s);
    let says = |rt: &Runtime<AppState>, said: String| rt.elements().iter().any(|e| e.text.as_ref() == Some(&said));
    rt.click("queue-clear");
    rt.frame(0.1);
    assert!(says(&rt, format!("{} {}", t("queue.clear_confirm"), t("queue.clear_keeps"))));
    rt.click("queue-clear-yes");
    rt.frame(0.1);
    assert_eq!(rt.state.queue.items.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 2]);
    for (id, said) in [(1, "queue.remove_tracks"), (2, "queue.remove_lines")] {
        rt.click(&format!("queue-remove-{id}"));
        rt.frame(0.1);
        assert!(says(&rt, t(said)));
        rt.click("queue-remove-ask-no");
        rt.frame(0.1);
        assert!(!says(&rt, t(said)) && rt.state.queue.get(id).is_some());
        rt.click(&format!("queue-remove-{id}"));
        rt.frame(0.1);
        rt.click("queue-remove-ask-yes");
        rt.frame(0.1);
        assert!(rt.state.queue.get(id).is_none());
    }
}

#[test]
fn lines_are_finished_with_once_a_result_is_made_of_them() {
    for corrected in [false, true] {
        let mut s = app(RedubMode::Dub);
        s.redub.review_first = true;
        start_primary(&mut s);
        begun(&mut s, "redub.dub");
        event(&mut s, "redub.transcript", transcript(&["One."]));
        s.redub.segments[0].edit = TextEdit::new("First.");
        start_primary(&mut s);
        assert!(s.queue.items[0].needed());
        begun(&mut s, "redub.render");
        if corrected {
            s.redub.segments[0].edit = TextEdit::new("Better.");
        }
        finished(&mut s);
        assert_eq!(s.queue.items[0].needed(), corrected);
        file(&mut s, "b.mp3");
        s.queue.clear_finished();
        assert_eq!(s.queue.items.len(), usize::from(corrected));
    }
}

#[test]
fn a_split_names_the_tracks_that_are_still_needed() {
    let mut s = app(RedubMode::Tracks);
    editor::demo(&mut s);
    export_tracks(&mut s, false);
    let export = s.queue.items[0].params["project"].as_str().unwrap().to_owned();
    s.redub.editor = Editor::default();
    let ids: Vec<String> = (0..8).map(|n| format!("{n:012x}")).collect();
    for n in 0..8 {
        file(&mut s, &format!("{n}.mp3"));
        start_primary(&mut s);
    }
    file(&mut s, "z.mp3");
    begun(&mut s, "redub.tracks_export");
    event(&mut s, "redub.error", json!({ "code": "internal", "message": "" }));
    for id in &ids {
        begun(&mut s, "redub.tracks");
        event(&mut s, "redub.done", split_of(id));
    }
    let last = asked(&s).last().unwrap().1["keep"].clone();
    let mut wanted = ids[..7].to_vec();
    wanted.push(export);
    wanted.sort();
    assert_eq!(last, json!(wanted));
    for (n, id) in ids.iter().enumerate() {
        open(&mut s, n as u64 + 2);
        assert_eq!(&s.redub.editor.project.as_ref().unwrap().id, id);
        assert!(!s.queue.items[n + 1].needed());
    }
}

#[test]
fn a_row_does_not_promise_tracks_that_are_gone() {
    let mut s = app(RedubMode::Tracks);
    start_primary(&mut s);
    file(&mut s, "b.mp3");
    begun(&mut s, "redub.tracks");
    event(&mut s, "redub.done", split_of("0123456789ab"));
    let text = serde_json::to_string(&s.queue.file()).unwrap();
    s.queue.load(serde_json::from_str(&text).unwrap());
    assert!(s.queue.items[0].needed() && !text.contains("/gone"), "after a restart too, without the folder");
    find_lost_tracks(&mut s);
    assert_eq!((states(&s)[0].1, why(&s, 0)), (Status::Failed, t("queue.tracks_gone").as_str()));
    queue::retry(&mut s, 1);
    queue::pump(&mut s);
    let again = asked(&s).last().unwrap().1;
    assert_eq!((&again["path"], &again["keep"]), (&json!("/films/a.mp3"), &json!([])));
}

#[test]
fn a_waiting_transcription_leaves_the_lines_that_are_there() {
    let mut s = app(RedubMode::Respeak);
    demo_segments(&mut s);
    let lines = shown(&s).len();
    hold(&mut s);
    start_transcribe(&mut s);
    assert_eq!(shown(&s).len(), lines);
}

#[test]
fn a_deleted_voice_is_named_before_a_missing_module() {
    let mut s = app(RedubMode::Convert);
    hold(&mut s);
    start_primary(&mut s);
    s.shell.voices.clear();
    s.shell.components = Some(vec!["speech".into()]);
    free(&mut s);
    queue::pump(&mut s);
    assert_eq!(why(&s, 0), voice_gone());
}

#[test]
fn notes_are_read_once_after_a_change() {
    let mut s = app(RedubMode::Dub);
    start_primary(&mut s);
    let read = |s: &AppState| notes(&s.queue.items[0]);
    let first = read(&s);
    assert!(Arc::ptr_eq(&first, &read(&s)));
    note(&mut s, 1, |notes| notes.personal = true);
    assert!(read(&s).personal && !Arc::ptr_eq(&first, &read(&s)));
}

#[test]
fn a_queue_paused_for_memory_says_why_in_edit() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    for tracks in [false, true] {
        let mut s = app(if tracks { RedubMode::Tracks } else { RedubMode::Convert });
        if tracks {
            editor::demo(&mut s);
        }
        speak::scene_paused_memory(&mut s);
        s.screen = Screen::Redub;
        assert!(window(s).elements().iter().any(|e| e.key.as_deref() == Some("redub-queue-paused")), "{tracks}");
    }
}

#[test]
fn a_recording_opened_by_hand_shows_its_finished_tracks() {
    let mut s = app(RedubMode::Tracks);
    start_primary(&mut s);
    file(&mut s, "b.mp3");
    begun(&mut s, "redub.tracks");
    event(&mut s, "redub.done", split_of("0123456789ab"));
    file(&mut s, "c.mp3");
    assert!(s.redub.editor.project.is_none() && s.queue.items[0].needed());
    note(&mut s, 1, |notes| notes.stamp = Some((1, 1)));
    file(&mut s, "a.mp3");
    assert!(s.redub.editor.project.is_none() && s.queue.items[0].needed(), "another recording under this name");
    note(&mut s, 1, |notes| notes.stamp = None);
    file(&mut s, "a.mp3");
    assert_eq!(s.redub.editor.project.as_ref().unwrap().id, "0123456789ab");
    assert!(!s.queue.items[0].needed());
}

/// A result is made of the lines of item 1, which are corrected in the tab after that.
fn corrected_after_a_result() -> AppState {
    let mut s = app(RedubMode::Respeak);
    start_transcribe(&mut s);
    begun(&mut s, "redub.transcribe");
    event(&mut s, "redub.transcript", transcript(&["One."]));
    start_primary(&mut s);
    begun(&mut s, "redub.render");
    finished(&mut s);
    assert!(!s.queue.items[0].needed());
    s.redub.segments[0].edit = TextEdit::new("Better.");
    s.screen = Screen::Queue;
    s
}

#[test]
fn lines_corrected_after_a_result_are_not_removed_in_silence() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut rt = window(corrected_after_a_result());
    rt.click("queue-clear");
    rt.frame(0.1);
    rt.click("queue-clear-yes");
    rt.frame(0.1);
    assert_eq!(states(&rt.state), [("a.mp3", Status::Done)]);
    let said = |rt: &Runtime<AppState>, key: &str| rt.elements().iter().any(|e| e.text.as_ref() == Some(&t(key)));
    assert!(rt.state.queue.items[0].needed());

    let mut rt = window(corrected_after_a_result());
    rt.click("queue-remove-1");
    rt.frame(0.1);
    assert!(said(&rt, "queue.remove_lines"));
    file(&mut rt.state, "b.mp3");
    open(&mut rt.state, 1);
    assert_eq!(shown(&rt.state), ["Better."]);
}

#[test]
fn the_limit_of_the_list_leaves_corrected_lines() {
    let mut s = corrected_after_a_result();
    for _ in 0..500 {
        let id = s.queue.add_job(queue::jobs::tests::job("z"), 0.0);
        queue::on_engine(&mut s, &EngineMsg::Event(Event { event: "tts.done".into(), job: None, data: json!({}) }));
        s.queue.stopped(id);
    }
    assert!(s.queue.get(1).is_some_and(queue::Item::needed) && s.queue.get(2).is_none());
}

#[test]
fn a_video_made_beside_a_book_is_done_with_the_lines_of_their_row() {
    let mut s = app(RedubMode::Subtitles);
    start_transcribe(&mut s);
    begun(&mut s, "redub.transcribe");
    event(&mut s, "redub.transcript", transcript(&["One."]));
    assert!(s.queue.items[0].needed());
    s.book.start_req = Some(99);
    start_primary(&mut s);
    begun(&mut s, "redub.render");
    finished(&mut s);
    assert_eq!((s.queue.items.len(), s.queue.items[0].needed()), (1, false));
}

#[test]
fn a_discarded_review_is_not_needed_any_more() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app(RedubMode::Dub);
    s.redub.review_first = true;
    start_primary(&mut s);
    begun(&mut s, "redub.dub");
    event(&mut s, "redub.transcript", transcript(&["One."]));
    s.screen = Screen::Redub;
    let mut rt = window(s);
    rt.click("review-discard");
    assert!(shown(&rt.state).is_empty() && !rt.state.queue.items[0].needed());
}

#[test]
fn a_job_begins_without_the_computers_that_helped_before() {
    let mut s = app(RedubMode::Respeak);
    receivers::scene_queue_edits(&mut s);
    s.queue = Default::default();
    s.redub.run = None;
    file(&mut s, "b.mp3");
    assert!(receivers::computers(&s).is_some());
    start_transcribe(&mut s);
    assert_eq!((s.redub.busy(), receivers::computers(&s)), (true, None));
}

#[test]
fn a_video_beside_a_book_leaves_the_book_its_computers() {
    let mut s = app(RedubMode::Subtitles);
    receivers::scene_queue_books(&mut s);
    s.redub.run = None;
    s.redub.mode = RedubMode::Subtitles;
    file(&mut s, "b.mp3");
    demo_segments(&mut s);
    let helped = receivers::computers(&s);
    start_primary(&mut s);
    assert!(s.redub.busy() && helped.is_some());
    assert_eq!(receivers::computers(&s), helped);
    begun(&mut s, "redub.render");
    finished(&mut s);
    assert_eq!(receivers::computers(&s), helped);
}
