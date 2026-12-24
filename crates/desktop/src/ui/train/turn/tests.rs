use super::*;
use crate::engine::protocol::{EngineError, Event};
use crate::ui::queue::store;
use crate::ui::{redub, speak};
use rune::TextEdit;
use rune::runtime::{Env, Runtime};
use rune::text::TextSystem;

/// Two voices with enough recordings, `my-voice` picked, and nothing being made.
fn app() -> AppState {
    let mut s = AppState::default();
    base(&mut s);
    let other = shell::VoiceInfo { id: "anna".into(), name: "Anna".into(), ..s.shell.voices[0].clone() };
    s.shell.voices.push(other);
    s.shell.asked = Some(Vec::new());
    s
}

fn pick(s: &mut AppState, voice: &str) {
    s.shell.active_voice = Some(voice.into());
    s.train.last_voice = Some(voice.into());
    let summary = s.train.summary.take().unwrap().1;
    s.train.summary = Some((voice.into(), summary));
}

fn write_text(s: &mut AppState) {
    s.speak.text = TextEdit::new("A text.");
    speak::generate(s);
    queue::pump(s);
}

fn asked(s: &AppState) -> Vec<(&str, &Value)> {
    let jobs = |m: &str| m.starts_with("train.") || m == "tts.generate";
    s.shell.asked.iter().flatten().map(|(m, p)| (m.as_str(), p)).filter(|(m, _)| jobs(m)).collect()
}

fn methods(s: &AppState) -> Vec<&str> {
    asked(s).into_iter().map(|(m, _)| m).collect()
}

fn hear(s: &mut AppState, msg: EngineMsg) {
    shell::engine_says(s, &msg);
    queue::settle(s);
}

fn answer(s: &mut AppState, method: &str, result: Result<Value, EngineError>) {
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == method).expect(method);
    hear(s, EngineMsg::Response { id: at as u64 + 1, result });
}

fn event(s: &mut AppState, name: &str, job: &str, data: Value) {
    hear(s, EngineMsg::Event(Event { event: name.into(), job: Some(job.into()), data }));
}

fn models(s: &mut AppState, status: &str) {
    let data = json!({ "tts": status, "rvc": status });
    hear(s, EngineMsg::Event(Event { event: "models".into(), job: None, data }));
}

/// The engine's list, with the checkpoints it keeps: voice, epoch and whether the training was cut off.
fn listed_with(s: &mut AppState, kept: &[(&str, u32, bool)]) {
    if !shell::voices_loading(s) {
        shell::refresh_voices(s);
    }
    let voice = |v: &shell::VoiceInfo| {
        let kept = kept.iter().find(|(id, ..)| *id == v.id);
        let paused = kept.map(|(_, epoch, cut)| json!({ "epoch": epoch, "total_epochs": 300, "interrupted": cut }));
        json!({ "id": v.id, "name": v.name, "dataset_minutes": 6.4, "parts": 5, "training_paused": paused })
    };
    let voices: Vec<Value> = s.shell.voices.iter().map(voice).collect();
    answer(s, "voices.list", Ok(json!({ "voices": voices })));
}

fn progress(s: &mut AppState, job: &str, voice: &str, epoch: u32) {
    let data = json!({ "voice_id": voice, "stage": "train", "epoch": epoch, "total_epochs": 300, "pct": 42.0, "eta_s": 1800.0 });
    event(s, "train.progress", job, data);
}

/// The training that was asked for last runs and learns.
fn learns(s: &mut AppState) {
    let method = methods(s).into_iter().rfind(|m| matches!(*m, START | RESUME)).unwrap().to_owned();
    answer(s, &method, Ok(json!({ "job": "job-1" })));
    let voice = s.train.voice_id.clone().unwrap();
    progress(s, "job-1", &voice, 118);
}

fn engine_paused(s: &mut AppState, epoch: u32) {
    answer(s, "train.pause", Ok(json!({})));
    let voice = s.train.voice_id.clone().unwrap();
    event(s, "train.paused", "job-1", json!({ "voice_id": voice, "epoch": epoch, "total_epochs": 300 }));
    listed_with(s, &[(&voice, epoch, false)]);
}

fn states(s: &AppState) -> Vec<(&str, Status)> {
    s.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect()
}

fn why(s: &AppState, at: usize) -> &str {
    s.queue.items[at].error.as_deref().unwrap_or_default()
}

/// The app starts again with the queue as it was saved.
fn restarted(s: &AppState, name: &str) -> AppState {
    let folder = store::Folder::new(name);
    folder.write(&serde_json::to_string(&s.queue.file()).unwrap());
    let mut new = app();
    new.queue.load(store::open(&folder.path(), "cut off").0.unwrap());
    shell::refresh_voices(&mut new);
    queue::settle(&mut new);
    assert!(methods(&new).is_empty(), "the voices are not known yet");
    new
}

fn window(s: AppState) -> Runtime<AppState> {
    crate::i18n::set_for_thread(crate::i18n::Lang::En);
    let text = TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 1200.0), Env::new(true, 1.0), text);
    rt.frame(0.1);
    rt
}

fn labels(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements().iter().filter(|e| e.focusable).filter_map(|e| e.label.clone()).collect()
}

fn says(rt: &Runtime<AppState>, said: &str) -> bool {
    rt.elements().iter().any(|e| e.text.as_deref() == Some(said))
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    redraw(rt);
}

fn redraw(rt: &mut Runtime<AppState>) {
    rt.invalidate();
    rt.frame(0.1);
}

use Status::*;

#[test]
fn the_button_says_what_a_press_does() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    type Ready = fn(&mut AppState);
    let cases: [(&str, Ready, &str); 9] = [
        ("free", |_| (), "train.start"),
        ("a text", write_text, "speak.add_to_queue"),
        ("a book", |s| s.book.start_req = Some(99), "speak.add_to_queue"),
        (
            "the speakers",
            |s| (shell::all_asked().find(|a| a.what == "the speakers").unwrap().ask)(s),
            "speak.add_to_queue",
        ),
        ("an edit", |s| (shell::all_asked().find(|a| a.what == "an edit").unwrap().ask)(s), "speak.add_to_queue"),
        ("design", |s| (shell::all_asked().find(|a| a.what == "a take").unwrap().ask)(s), "speak.add_to_queue"),
        ("the paused queue", |s| s.queue.set_paused(true), "speak.add_to_queue"),
        (
            "another training",
            |s| {
                pick(s, "anna");
                add(s);
                learns(s);
                pick(s, "my-voice");
            },
            "speak.add_to_queue",
        ),
        ("no recordings", scene_short, ""),
    ];
    for (name, ready, label) in cases {
        let mut s = app();
        ready(&mut s);
        let mut rt = window(s);
        let shown = labels(&rt);
        for key in ["train.start", "speak.add_to_queue"] {
            assert_eq!(shown.contains(&t(key)), key == label, "{name}: {shown:?}");
        }
        if label.is_empty() {
            continue;
        }
        click(&mut rt, &format!("big-{}", t(label)));
        let item = rt.state.queue.items.iter().find(|i| i.voice_id == "my-voice" && i.kind == Kind::Train);
        let status = if label == "train.start" { Running } else { Waiting };
        assert_eq!(item.map(|i| i.status), Some(status), "{name}");
        assert_eq!(item.unwrap().params, json!({ "voice_id": "my-voice", "epochs": 300 }), "the number that was shown");
    }
}

#[test]
fn a_training_waits_for_a_text_and_a_book() {
    let mut s = app();
    write_text(&mut s);
    s.train.manual = true;
    s.train.epochs = 200;
    add(&mut s);
    assert_eq!(states(&s), [("A text.", Running), ("My voice", Waiting)]);
    s.train.epochs = 500;
    s.book.start_req = Some(99);
    answer(&mut s, "tts.generate", Err(EngineError::new("internal", "No.")));
    assert_eq!(s.queue.items[1].status, Waiting, "the book is read first");
    s.book.start_req = None;
    queue::settle(&mut s);
    assert_eq!(s.queue.items[1].status, Running);
    assert_eq!(asked(&s).last().unwrap(), &(START, &json!({ "voice_id": "my-voice", "epochs": 200 })));
}

#[test]
fn trainings_of_two_voices_run_one_after_the_other() {
    let mut s = app();
    add(&mut s);
    pick(&mut s, "anna");
    add(&mut s);
    add(&mut s);
    assert_eq!(states(&s), [("My voice", Running), ("Anna", Waiting)], "one per voice");
    pick(&mut s, "my-voice");
    add(&mut s);
    assert_eq!(s.queue.items.len(), 2);
    learns(&mut s);
    event(&mut s, "train.done", "job-1", json!({ "voice_id": "my-voice", "epochs": 300, "elapsed_s": 3300.0 }));
    listed_with(&mut s, &[]);
    assert_eq!(states(&s), [("My voice", Done), ("Anna", Running)]);
    assert_eq!(
        (s.queue.items[0].elapsed_s, asked(&s).last().unwrap().1["voice_id"].as_str()),
        (Some(3300.0), Some("anna"))
    );
}

#[test]
fn the_tab_shows_the_training_of_its_voice() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    pick(&mut s, "anna");
    add(&mut s);
    let mut rt = window(s);
    assert!(says(&rt, &t("train.waiting_title")) && !labels(&rt).contains(&t("speak.add_to_queue")));
    pick(&mut rt.state, "my-voice");
    redraw(&mut rt);
    assert!(says(&rt, &t("train.train_title")));
    pick(&mut rt.state, "anna");
    redraw(&mut rt);
    click(&mut rt, &t("queue.remove"));
    assert_eq!(states(&rt.state), [("My voice", Running)]);
    assert!(labels(&rt).contains(&t("speak.add_to_queue")));
}

/// What is shown of the training: on its row, the tab, and the top bar.
fn shown(s: &AppState) -> (Status, Option<String>) {
    (s.queue.items[0].status, status_line(s))
}

#[test]
fn pause_and_resume_do_the_same_everywhere() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let places = [
        (Screen::Queue, "queue-job-pause-1".to_owned(), "queue-job-resume-1".to_owned()),
        (Screen::Train, t("train.pause"), format!("big-{}", t("train.resume"))),
    ];
    for (screen, pause, resume) in places {
        let mut s = app();
        add(&mut s);
        s.screen = screen;
        learns(&mut s);
        let mut rt = window(s);
        click(&mut rt, &pause);
        assert_eq!(methods(&rt.state), [START, "train.pause"], "{screen:?}");
        assert_eq!(shown(&rt.state), (Running, Some(t("train.status_pausing"))));
        super::pause(&mut rt.state);
        assert_eq!(methods(&rt.state).len(), 2, "once");
        engine_paused(&mut rt.state, 120);
        let at: [(&str, &dyn std::fmt::Display); 2] = [("epoch", &120), ("total", &300)];
        let paused = tf("train.status_paused", &at);
        assert_eq!(shown(&rt.state), (Paused, Some(paused.clone())));
        redraw(&mut rt);
        assert_eq!(says(&rt, &paused), screen == Screen::Queue);
        click(&mut rt, &resume);
        assert_eq!(asked(&rt.state).last().unwrap(), &(RESUME, &json!({ "voice_id": "my-voice" })), "{screen:?}");
        assert_eq!(shown(&rt.state), (Running, Some(t("train.status_resuming"))));
        assert_eq!((rt.state.train.epoch, rt.state.train.total_epochs), (120, 300));
    }
}

#[test]
fn a_pause_the_engine_refuses_is_said_and_the_training_runs_on() {
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    s.screen = Screen::Queue;
    pause(&mut s);
    answer(&mut s, "train.pause", Err(EngineError::new("not_ready", "Not yet.")));
    assert!(can_pause(&s) && s.shell.toasts.iter().any(|toast| toast.text == "Not yet."));
}

#[test]
fn the_queue_goes_on_past_a_paused_training() {
    let mut s = app();
    add(&mut s);
    write_text(&mut s);
    pick(&mut s, "anna");
    add(&mut s);
    learns(&mut s);
    pause(&mut s);
    engine_paused(&mut s, 120);
    models(&mut s, "ready");
    assert_eq!(states(&s), [("My voice", Paused), ("A text.", Running), ("Anna", Waiting)]);
    resume(&mut s, "my-voice");
    assert_eq!((s.queue.first_waiting(), s.queue.get(1).unwrap().status), (Some(1), Waiting), "before the others");
    jobs::pause(&mut s, 1);
    assert_eq!(s.queue.get(1).unwrap().status, Paused, "it need not go on");
    resume(&mut s, "my-voice");
    answer(&mut s, "tts.generate", Err(EngineError::new("internal", "No.")));
    assert_eq!(asked(&s).last().unwrap().0, RESUME);
    assert_eq!(s.queue.get(1).unwrap().status, Running);
}

#[test]
fn a_restart_keeps_every_state() {
    let running = || {
        let mut s = app();
        add(&mut s);
        learns(&mut s);
        s
    };
    let mut new = restarted(&running(), "train-restart");
    listed_with(&mut new, &[("my-voice", 115, true)]);
    assert_eq!(states(&new), [("My voice", Paused)], "with a checkpoint");
    assert!(notes(&new.queue.items[0]).interrupted && methods(&new).is_empty());

    let mut new = restarted(&running(), "train-restart");
    listed_with(&mut new, &[]);
    assert_eq!((states(&new), methods(&new).len()), (vec![("My voice", Paused)], 0), "without a checkpoint");
    assert!(new.queue.items[0].is_interrupted() && paused_of(&new, &new.shell.voices[0]).is_none());
    queue::retry(&mut new, 1);
    queue::pump(&mut new);
    assert_eq!((states(&new), methods(&new)), (vec![("My voice", Running)], vec![START]), "from its beginning");

    let mut new = restarted(&running(), "train-restart");
    listed_with(&mut new, &[]);
    pick(&mut new, "my-voice");
    add(&mut new);
    assert_eq!((states(&new), methods(&new)), (vec![("My voice", Running)], vec![START]), "one row for the voice");

    let mut s = running();
    pause(&mut s);
    let mut new = restarted(&s, "train-restart");
    listed_with(&mut new, &[("my-voice", 120, true)]);
    assert_eq!(states(&new), [("My voice", Paused)]);

    engine_paused(&mut s, 120);
    let mut new = restarted(&s, "train-restart");
    assert_eq!(states(&new), [("My voice", Paused)]);
    listed_with(&mut new, &[("my-voice", 120, false)]);
    assert_eq!((states(&new), new.queue.items.len()), (vec![("My voice", Paused)], 1));
    assert!(methods(&new).is_empty());

    resume(&mut s, "my-voice");
    learns(&mut s);
    let mut new = restarted(&s, "train-restart");
    assert_eq!(states(&new), [("My voice", Paused)], "a resumed one has a checkpoint");
    listed_with(&mut new, &[("my-voice", 125, true)]);
    assert_eq!(notes(&new.queue.items[0]).epoch, 125);

    let mut s = app();
    s.queue.set_paused(true);
    add(&mut s);
    let mut new = restarted(&s, "train-restart");
    listed_with(&mut new, &[]);
    assert_eq!(states(&new), [("My voice", Waiting)]);
    new.queue.set_paused(false);
    queue::settle(&mut new);
    assert_eq!(asked(&new), [(START, &json!({ "voice_id": "my-voice", "epochs": 300 }))]);
}

#[test]
fn an_engine_that_stopped_leaves_the_training_where_it_can_go_on() {
    for kept in [false, true] {
        let mut s = app();
        add(&mut s);
        learns(&mut s);
        let ready = s.shell.engine.clone();
        hear(&mut s, EngineMsg::Exited { code: Some(1), stderr_tail: Default::default() });
        assert_eq!((states(&s), s.train.phase.clone()), (vec![("My voice", Waiting)], Phase::Idle));
        let mut new = restarted(&s, "train-stopped");
        let voices: &[_] = if kept { &[("my-voice", 115, true)] } else { &[] };
        listed_with(&mut new, voices);
        assert_eq!((states(&new), new.queue.items[0].goes_on()), (vec![("My voice", Paused)], kept), "the app closed");
        s.shell.set_engine(ready);
        shell::refresh_voices(&mut s);
        models(&mut s, "ready");
        listed_with(&mut s, voices);
        assert_eq!(states(&s), [("My voice", if kept { Paused } else { Running })], "the app stayed open");
    }
}

#[test]
fn a_training_of_another_program_gets_its_row() {
    let mut s = app();
    progress(&mut s, "job-9", "anna", 40);
    assert_eq!((states(&s), s.train.job.as_deref()), (vec![("Anna", Running)], Some("job-9")));
    assert!(is_training(&s) && can_pause(&s));
    event(&mut s, "train.paused", "job-9", json!({ "voice_id": "anna", "epoch": 45, "total_epochs": 300 }));
    listed_with(&mut s, &[("anna", 45, false)]);
    assert_eq!(states(&s), [("Anna", Paused)]);
    progress(&mut s, "job-10", "anna", 46);
    assert_eq!((states(&s), s.train.epoch), (vec![("Anna", Running)], 46), "resumed there, in the same row");
    event(&mut s, "train.error", "job-10", json!({ "code": "cancelled", "message": "x" }));
    listed_with(&mut s, &[]);
    assert_eq!(states(&s), [("Anna", Stopped)]);
}

#[test]
fn a_training_paused_before_gets_its_row_with_the_voices() {
    let mut s = app();
    listed_with(&mut s, &[("anna", 115, false)]);
    assert_eq!(states(&s), [("Anna", Paused)]);
    listed_with(&mut s, &[("anna", 115, false)]);
    assert_eq!(s.queue.items.len(), 1);
    listed_with(&mut s, &[]);
    assert_eq!(states(&s), [("Anna", Stopped)], "discarded by another program");
    queue::retry(&mut s, 1);
    queue::settle(&mut s);
    assert_eq!(asked(&s), [(START, &json!({ "voice_id": "anna", "epochs": 300 }))], "from its beginning");
}

#[test]
fn stop_and_remove_ask_what_the_tab_asks() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    pick(&mut s, "anna");
    add(&mut s);
    s.screen = Screen::Queue;
    let mut rt = window(s);
    click(&mut rt, "queue-remove-2");
    assert_eq!(states(&rt.state), [("My voice", Running)], "a waiting one goes at once");

    click(&mut rt, "queue-stop");
    assert!(says(&rt, &t("train.stop_confirm")) && methods(&rt.state) == [START]);
    click(&mut rt, "queue-remove-ask-no");
    assert!(!says(&rt, &t("train.stop_confirm")));
    click(&mut rt, "queue-stop");
    click(&mut rt, "queue-remove-ask-yes");
    assert_eq!(asked(&rt.state).last().unwrap(), &("train.cancel", &json!({ "job": "job-1" })));
    answer(&mut rt.state, "train.cancel", Ok(json!({})));
    event(&mut rt.state, "train.error", "job-1", json!({ "code": "cancelled", "message": "x" }));
    assert_eq!(states(&rt.state), [("My voice", Stopped)]);

    listed_with(&mut rt.state, &[("anna", 115, false)]);
    redraw(&mut rt);
    click(&mut rt, "queue-remove-3");
    assert!(says(&rt, &t("train.discard_confirm")));
    click(&mut rt, "queue-remove-ask-yes");
    assert_eq!(asked(&rt.state).last().unwrap(), &("train.cancel", &json!({ "voice_id": "anna" })));
    assert_eq!(states(&rt.state).len(), 2, "until the engine did it");
    answer(&mut rt.state, "train.cancel", Err(EngineError::new("internal", "No.")));
    assert_eq!(states(&rt.state)[1], ("Anna", Paused));
    jobs::stop_or_remove(&mut rt.state, 3);
    answer(&mut rt.state, "train.cancel", Ok(json!({})));
    listed_with(&mut rt.state, &[]);
    assert_eq!(states(&rt.state), [("My voice", Stopped)]);
}

#[test]
fn a_training_that_waits_to_go_on_is_not_removed_without_the_question() {
    let mut s = app();
    listed_with(&mut s, &[("anna", 115, false)]);
    s.queue.set_paused(true);
    resume(&mut s, "anna");
    let item = &s.queue.items[0];
    assert_eq!((item.status, asks(item).map(|q| q.said)), (Waiting, Some(t("train.discard_confirm"))));
}

#[test]
fn cancel_before_the_engine_answered_still_stops_it() {
    for goes_on in [false, true] {
        let mut s = app();
        if goes_on {
            listed_with(&mut s, &[("my-voice", 115, false)]);
            resume(&mut s, "my-voice");
        } else {
            add(&mut s);
        }
        let method = methods(&s)[0].to_owned();
        write_text(&mut s);
        cancel(&mut s);
        assert_eq!(states(&s), [("My voice", Running), ("A text.", Waiting)], "the engine may train by now");
        assert_eq!(methods(&s), [method.as_str()]);
        answer(&mut s, &method, Ok(json!({ "job": "job-1" })));
        assert_eq!(asked(&s)[1..], [("train.cancel", &json!({ "job": "job-1" }))]);
        assert_eq!(states(&s)[0].1, Running, "until the engine says that it stopped");
        answer(&mut s, "train.cancel", Ok(json!({})));
        event(&mut s, "train.error", "job-1", json!({ "code": "cancelled", "message": "x" }));
        assert_eq!(states(&s), [("My voice", Stopped), ("A text.", Running)]);
    }
}

#[test]
fn pause_cannot_be_pressed_before_the_engine_answered() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    for screen in [Screen::Train, Screen::Queue] {
        let mut s = app();
        listed_with(&mut s, &[("my-voice", 115, false)]);
        resume(&mut s, "my-voice");
        s.screen = screen;
        let mut rt = window(s);
        assert!(!labels(&rt).contains(&t("train.pause")), "{screen:?}: a press would be lost");
        learns(&mut rt.state);
        redraw(&mut rt);
        assert!(labels(&rt).contains(&t("train.pause")), "{screen:?}");
    }
}

#[test]
fn what_is_wrong_at_the_turn_is_said_and_the_queue_goes_on() {
    type Change = fn(&mut AppState);
    let cases: [(Change, String); 2] = [
        (|s| drop(s.shell.voices.remove(0)), tf("train.voice_gone", &[("voice", &"My voice")])),
        (
            |s| {
                licence::demo(s, true, true);
                s.shell.voices[0].not_commercial = true;
            },
            t("licence.choose_voice"),
        ),
    ];
    for (change, said) in cases {
        let mut s = app();
        s.queue.set_paused(true);
        add(&mut s);
        pick(&mut s, "anna");
        add(&mut s);
        change(&mut s);
        s.queue.set_paused(false);
        queue::settle(&mut s);
        assert_eq!(states(&s), [("My voice", Failed), ("Anna", Running)], "{said}");
        assert_eq!(why(&s, 0), said);
    }
    let mut s = app();
    add(&mut s);
    write_text(&mut s);
    let said = "Only 1.2 min of speech is recorded. Training needs at least 3 min.";
    answer(&mut s, START, Err(EngineError::new("bad_request", said)));
    assert_eq!((states(&s)[0].1, why(&s, 0)), (Failed, said));
    assert_eq!(s.train.phase, Phase::Failed(said.into()));
    listed_with(&mut s, &[]);
    assert_eq!(states(&s)[1].1, Running);
}

#[test]
fn a_failed_training_with_a_checkpoint_is_paused_with_its_reason() {
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    event(&mut s, "train.error", "job-1", json!({ "code": "no_memory", "message": "Out of memory." }));
    assert_eq!(states(&s), [("My voice", Failed)]);
    listed_with(&mut s, &[("my-voice", 115, true)]);
    assert_eq!((states(&s), why(&s, 0)), (vec![("My voice", Paused)], "Out of memory."));
}

#[test]
fn a_text_waits_for_the_models_after_the_training() {
    for end in ["train.done", "train.paused"] {
        let mut s = app();
        add(&mut s);
        write_text(&mut s);
        learns(&mut s);
        models(&mut s, "paused");
        event(
            &mut s,
            end,
            "job-1",
            json!({ "voice_id": "my-voice", "epochs": 300, "epoch": 120, "total_epochs": 300 }),
        );
        listed_with(&mut s, if end == "train.paused" { &[("my-voice", 120, false)] } else { &[] });
        let mut e = EngineError::new("not_ready", "The models are loading.");
        e.reason = Some("paused".into());
        answer(&mut s, "tts.generate", Err(e));
        assert_eq!(states(&s)[1], ("A text.", Waiting), "{end}");
        models(&mut s, "loading");
        let mut e = EngineError::new("not_ready", "The models are loading.");
        e.reason = Some("loading".into());
        answer(&mut s, "tts.generate", Err(e));
        assert_eq!(states(&s)[1], ("A text.", Waiting), "{end}");
        models(&mut s, "ready");
        assert_eq!(states(&s)[1], ("A text.", Running), "{end}");
        assert_eq!(s.queue.items[0].status, if end == "train.done" { Done } else { Paused });
    }
}

#[test]
fn a_busy_engine_is_asked_again_and_the_tab_shows_no_error() {
    let loads = EngineError { reason: Some("loading".into()), ..EngineError::new("not_ready", "Still loading.") };
    for e in [EngineError::new("busy", "Busy."), loads] {
        for method in [START, RESUME] {
            let mut s = app();
            if method == RESUME {
                listed_with(&mut s, &[("my-voice", 115, false)]);
                resume(&mut s, "my-voice");
            } else {
                add(&mut s);
            }
            answer(&mut s, method, Err(e.clone()));
            assert_eq!((states(&s), s.train.phase.clone()), (vec![("My voice", Waiting)], Phase::Idle), "{e:?}");
            models(&mut s, "ready");
            assert_eq!((states(&s), methods(&s)), (vec![("My voice", Running)], vec![method, method]), "{e:?}");
            cancel(&mut s);
            let lists = |s: &AppState| s.shell.asked.iter().flatten().filter(|(m, _)| m == "voices.list").count();
            let before = lists(&s);
            answer(&mut s, method, Err(e.clone()));
            assert_ne!(states(&s)[0].1, Waiting, "cancelled: {method} {e:?}");
            assert_eq!((s.train.phase.clone(), s.train.note.is_none()), (Phase::Idle, true));
            assert!(lists(&s) > before, "the list tells of a kept checkpoint");
        }
    }
}

#[test]
fn a_finished_row_opens_speak_with_its_voice() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    event(&mut s, "train.done", "job-1", json!({ "voice_id": "my-voice", "epochs": 300, "elapsed_s": 3300.0 }));
    pick(&mut s, "anna");
    s.screen = Screen::Queue;
    let mut rt = window(s);
    click(&mut rt, "queue-train-speak-1");
    assert_eq!((rt.state.screen, rt.state.shell.active_voice.as_deref()), (Screen::Speak, Some("my-voice")));
}

#[test]
fn an_older_reader_keeps_a_training_as_it_is() {
    let mut s = app();
    listed_with(&mut s, &[("anna", 115, false)]);
    let saved: Value = serde_json::to_value(s.queue.file()).unwrap();
    let line = &saved["items"][0];
    assert_eq!((&line["kind"], &line["status"], &line["method"]), (&json!("train"), &json!("paused"), &json!(RESUME)));
    assert_eq!((&line["id"], &line["params"]), (&json!(1), &json!({ "voice_id": "anna" })));
    let folder = store::Folder::new("train-released");
    folder.write(&saved.to_string());
    store::by_the_released_version(&folder, |_| ());
    let q = queue::books::tests::load(&folder);
    assert_eq!(q.items, s.queue.items);
}

#[test]
fn an_edit_job_cannot_be_paused() {
    let mut s = app();
    redub::turn::scene_queue(&mut s);
    let id = s.queue.running().unwrap();
    jobs::pause(&mut s, id);
    jobs::resume(&mut s, id);
    assert_eq!(s.queue.running(), Some(id));
}

fn fails(s: &mut AppState, said: &str) {
    event(s, "train.error", "job-1", json!({ "code": "internal", "message": said }));
}

/// The list again, with the voice trained at that time.
fn trained(s: &mut AppState, voice: &str, at: &str) {
    if !shell::voices_loading(s) {
        shell::refresh_voices(s);
    }
    let of = |v: &shell::VoiceInfo| {
        let made = v.id == voice;
        json!({ "id": v.id, "name": v.name, "trained": made, "trained_at": made.then_some(at) })
    };
    let voices: Vec<Value> = s.shell.voices.iter().map(of).collect();
    answer(s, "voices.list", Ok(json!({ "voices": voices })));
}

fn failed_once() -> AppState {
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    fails(&mut s, "No.");
    listed_with(&mut s, &[]);
    s
}

#[test]
fn a_new_training_takes_the_place_of_the_old_row_of_its_voice() {
    let mut s = failed_once();
    assert_eq!(states(&s), [("My voice", Failed)]);
    add(&mut s);
    assert_eq!(states(&s), [("My voice", Running)]);
    learns(&mut s);
    cancel(&mut s);
    event(&mut s, "train.error", "job-1", json!({ "code": "cancelled", "message": "x" }));
    listed_with(&mut s, &[]);
    assert_eq!(states(&s), [("My voice", Stopped)]);
    progress(&mut s, "job-9", "my-voice", 40);
    assert_eq!(states(&s), [("My voice", Running)], "started by another program");
}

#[test]
fn a_file_with_two_trainings_of_a_voice_makes_one() {
    let mut s = failed_once();
    s.queue.set_paused(true);
    let v = s.shell.voices[0].clone();
    s.queue.add_job(new_job(&v, &Notes { epochs: 300, ..Default::default() }), 0.0);
    s.queue.set_paused(false);
    queue::settle(&mut s);
    assert_eq!(states(&s), [("My voice", Running)]);
}

#[test]
fn try_again_makes_no_second_training_of_a_voice() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    type Other = fn(&mut AppState);
    let others: [(Status, Other); 3] = [
        (Waiting, |_| ()),
        (Running, |s| {
            s.queue.set_paused(false);
            queue::settle(s);
        }),
        (Paused, |s| listed_with(s, &[("my-voice", 115, false)])),
    ];
    for (status, other) in others {
        let mut s = failed_once();
        s.queue.set_paused(true);
        let v = s.shell.voices[0].clone();
        let id = s.queue.add_job(new_job(&v, &Notes { epochs: 300, ..Default::default() }), 0.0);
        other(&mut s);
        assert_eq!(s.queue.get(id).unwrap().status, status);
        if status != Waiting {
            // An older file can hold a failed row beside it.
            let old = s.queue.add_job(new_job(&v, &Notes::default()), 0.0);
            s.queue.failed(old, "No.".into());
        }
        let before = states(&s).len();
        let old = s.queue.items.iter().find(|i| i.status == Failed).unwrap().id;
        queue::retry(&mut s, old);
        queue::retry_failed(&mut s);
        assert_eq!((s.queue.get(old).unwrap().status, states(&s).len()), (Failed, before), "{status:?}");
        s.screen = Screen::Queue;
        let rt = window(s);
        let button = rt.elements().iter().find(|e| e.key.as_deref() == Some(&format!("queue-retry-{old}"))).cloned();
        assert!(button.is_some_and(|b| !b.focusable && b.help == Some(t("train.again_open"))), "{status:?}");
        assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some("queue-try-failed")), "nothing to try");
    }
}

#[test]
fn a_voice_trained_since_is_not_trained_again_by_the_queue() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = failed_once();
    trained(&mut s, "my-voice", "2026-12-23T10:00:00");
    queue::retry_failed(&mut s);
    queue::settle(&mut s);
    assert_eq!((states(&s), methods(&s)), (vec![("My voice", Failed)], vec![START]));
    s.screen = Screen::Queue;
    let rt = window(s);
    let said = format!("No. · {}", t("train.again_trained"));
    assert!(says(&rt, &said), "the row says it");

    let mut s = app();
    s.queue.set_paused(true);
    add(&mut s);
    trained(&mut s, "my-voice", "2026-12-23T10:00:00");
    s.queue.set_paused(false);
    queue::settle(&mut s);
    assert_eq!((states(&s)[0].1, why(&s, 0)), (Failed, t("train.again_trained").as_str()), "trained while it waited");
    assert!(methods(&s).is_empty());
}

#[test]
fn a_trained_voice_is_trained_again_from_the_tab_only_which_says_so() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    trained(&mut s, "my-voice", "2026-12-23T10:00:00");
    let mut rt = window(s);
    assert!(says(&rt, &t("train.again_replaces")) && !labels(&rt).contains(&t("train.start")));
    click(&mut rt, &format!("big-{}", t("train.train_again")));
    assert_eq!(states(&rt.state), [("My voice", Running)]);
    learns(&mut rt.state);
    fails(&mut rt.state, "No.");
    trained(&mut rt.state, "my-voice", "2026-12-23T10:00:00");
    queue::retry_failed(&mut rt.state);
    queue::settle(&mut rt.state);
    assert_eq!(methods(&rt.state), [START], "its old model stays until the user asks on the tab");
}

#[test]
fn a_cancelled_training_does_not_start_again_after_the_app_closed() {
    for job in [false, true] {
        let mut s = app();
        add(&mut s);
        if job {
            learns(&mut s);
        }
        cancel(&mut s);
        closing(&mut s);
        let mut new = restarted(&s, "train-cancelled");
        listed_with(&mut new, &[]);
        assert_eq!((states(&new), methods(&new).len()), (vec![("My voice", Stopped)], 0));
        listed_with(&mut new, &[("my-voice", 115, true)]);
        assert_eq!(states(&new), [("My voice", Paused)], "the engine kept a checkpoint after all");
    }
}

#[test]
fn the_tab_follows_the_row_after_a_failure() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    fails(&mut s, "Out of memory.");
    listed_with(&mut s, &[("my-voice", 115, true)]);
    let mut rt = window(s);
    assert!(says(&rt, "Out of memory.") && labels(&rt).contains(&t("train.resume")), "{:?}", labels(&rt));
    rt.state.shell.toasts.clear();
    rt.state.book.start_req = Some(99);
    let id = rt.state.queue.items[0].id;
    jobs::resume(&mut rt.state, id);
    redraw(&mut rt);
    let left: Vec<_> =
        rt.elements().into_iter().filter(|e| !e.exiting && e.text.as_deref() == Some("Out of memory.")).collect();
    assert!(says(&rt, &t("train.waiting_title")) && left.is_empty(), "{left:?}");

    let mut rt = window(failed_once());
    assert!(says(&rt, "No."));
    rt.state.queue.set_paused(true);
    queue::retry(&mut rt.state, 1);
    redraw(&mut rt);
    assert!(says(&rt, &t("train.waiting_title")));
}

#[test]
fn the_waiting_page_says_why_it_waits() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    s.queue.set_paused(true);
    let mut rt = window(s);
    assert!(says(&rt, &t("queue.paused_note")));
    add(&mut rt.state);
    redraw(&mut rt);
    assert!(says(&rt, &t("train.waiting_title")) && says(&rt, &t("queue.paused_note")));
    assert!(!says(&rt, &tf("train.sub_training", &[("name", &"My voice")])), "it only waits");

    let mut s = app();
    models(&mut s, "loading");
    let mut rt = window(s);
    let why = [("why", &t("engine.loading") as &dyn std::fmt::Display)];
    assert!(says(&rt, &tf("queue.starts_after", &why)) && labels(&rt).contains(&t("speak.add_to_queue")));
    add(&mut rt.state);
    let mut e = EngineError::new("not_ready", "The models are loading.");
    e.reason = Some("loading".into());
    answer(&mut rt.state, START, Err(e));
    redraw(&mut rt);
    assert!(says(&rt, &t("train.waiting_title")) && says(&rt, &tf("queue.waits_for", &why)));
}

#[test]
fn a_press_on_the_mark_opens_the_tab_and_changes_no_training() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    s.screen = Screen::Speak;
    let mut rt = window(s);
    click(&mut rt, "train-badge");
    assert_eq!((rt.state.screen, methods(&rt.state)), (Screen::Train, vec![START]));

    let mut s = app();
    listed_with(&mut s, &[("my-voice", 115, false), ("anna", 45, false)]);
    s.book.start_req = Some(99);
    s.screen = Screen::Speak;
    let mut rt = window(s);
    click(&mut rt, "train-badge");
    click(&mut rt, "train-badge");
    assert_eq!(states(&rt.state), [("My voice", Paused), ("Anna", Paused)]);
}

#[test]
fn the_top_bar_shows_a_training_that_waits_to_go_on() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    listed_with(&mut s, &[("my-voice", 115, false), ("anna", 45, false)]);
    s.queue.set_paused(true);
    resume(&mut s, "my-voice");
    let line = status_line(&s).unwrap();
    assert!(line.contains(&t("train.waiting_title")) && line.contains("115"), "{line}");
    s.screen = Screen::Speak;
    let rt = window(s);
    assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("train-badge")));
}

#[test]
fn a_resume_refused_during_cancel_keeps_one_row_with_the_checkpoint() {
    for refused in [true, false] {
        let mut s = app();
        listed_with(&mut s, &[("my-voice", 115, false)]);
        resume(&mut s, "my-voice");
        cancel(&mut s);
        if refused {
            answer(&mut s, RESUME, Err(EngineError::new("bad_request", "The recordings changed.")));
        } else {
            hear(&mut s, EngineMsg::Exited { code: Some(1), stderr_tail: Default::default() });
            s.shell.set_engine(shell::EngineStatus::Ready { device: None, tts: None, rvc: None });
        }
        listed_with(&mut s, &[("my-voice", 115, false)]);
        assert_eq!(states(&s), [("My voice", Paused)], "{refused}");
        assert_eq!((notes(&s.queue.items[0]).epoch, s.train.note.is_none()), (115, true));
    }
}

#[test]
fn a_failed_list_of_voices_does_not_hold_the_queue() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    s.queue.set_paused(true);
    add(&mut s);
    write_text(&mut s);
    let voices = std::mem::take(&mut s.shell.voices);
    s.queue.set_paused(false);
    s.screen = Screen::Queue;
    queue::settle(&mut s);
    let lists = |s: &AppState| s.shell.asked.iter().flatten().filter(|(m, _)| m == "voices.list").count();
    assert_eq!(lists(&s), 1);
    let no = || EngineError::new("internal", "No.");
    let mut rt = window(s);
    assert!(says(&rt, &tf("queue.waits_for", &[("why", &t("train.voices_not_listed"))])));
    answer(&mut rt.state, "voices.list", Err(no()));
    assert_eq!((lists(&rt.state), states(&rt.state)[0].1), (2, Waiting), "asked again");
    answer(&mut rt.state, "voices.list", Err(no()));
    answer(&mut rt.state, "voices.list", Err(no()));
    assert_eq!(states(&rt.state), [("My voice", Failed), ("A text.", Running)]);
    assert_eq!((lists(&rt.state), why(&rt.state, 0)), (3, t("train.voices_failed").as_str()));
    drop(voices);
}

#[test]
fn remove_on_a_paused_row_says_what_it_does() {
    let mut s = app();
    listed_with(&mut s, &[("my-voice", 115, false)]);
    assert_eq!(asks(&s.queue.items[0]).unwrap().help, t("train.remove_help"));
}

#[test]
fn no_training_is_tried_again_before_the_voices_are_known() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    trained(&mut s, "my-voice", "2026-12-23T10:00:00");
    add(&mut s);
    learns(&mut s);
    fails(&mut s, "No.");
    write_text(&mut s);
    let text = s.queue.running().unwrap();
    s.queue.failed(text, "No.".into());
    let mut s = restarted(&s, "train-not-listed");
    let voices = std::mem::take(&mut s.shell.voices);
    s.screen = Screen::Queue;
    let mut rt = window(s);
    let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("queue-retry-1")).unwrap();
    assert_eq!((row.focusable, row.help), (false, Some(t("train.voices_not_listed"))));
    click(&mut rt, "queue-try-failed");
    rt.state.shell.voices = voices;
    trained(&mut rt.state, "my-voice", "2026-12-23T10:00:00");
    assert_eq!(states(&rt.state), [("My voice", Failed), ("A text.", Running)]);
}

#[test]
fn try_failed_again_passes_over_a_voice_trained_since() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = failed_once();
    trained(&mut s, "my-voice", "2026-12-23T10:00:00");
    pick(&mut s, "anna");
    add(&mut s);
    learns(&mut s);
    fails(&mut s, "No.");
    write_text(&mut s);
    let text = s.queue.running().unwrap();
    s.queue.failed(text, "No.".into());
    s.speak = Default::default();
    s.screen = Screen::Queue;
    s.queue.set_paused(true);
    let mut rt = window(s);
    click(&mut rt, "queue-try-failed");
    assert_eq!(states(&rt.state), [("My voice", Failed), ("Anna", Waiting), ("A text.", Waiting)]);
    assert!(!rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some("queue-try-failed")));
}

#[test]
fn closing_the_app_saves_a_cancelled_training_as_stopped() {
    let folder = store::Folder::new("train-quit");
    let mut s = app();
    s.queue.follow(&folder.dir(), || Some(folder.path()));
    add(&mut s);
    learns(&mut s);
    cancel(&mut s);
    s.train.quit_requested = true;
    assert!(take_quit(&mut s, &mut rune::Tx::default()));
    let saved = store::open(&folder.path(), "cut off").0.unwrap();
    assert_eq!(saved.items.iter().map(|i| i.status).collect::<Vec<_>>(), [Stopped]);
}

#[test]
fn a_voice_with_a_paused_training_does_not_say_cancelling_for_good() {
    let mut s = app();
    add(&mut s);
    cancel(&mut s);
    answer(&mut s, START, Err(EngineError::new("paused", "x")));
    assert_eq!((states(&s), s.train.phase.clone()), (vec![("My voice", Paused)], Phase::Idle));
    assert!(s.train.note.is_none());
}

#[test]
fn while_a_training_is_cancelled_neither_pause_nor_cancel_can_be_pressed() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    s.screen = Screen::Train;
    let mut rt = window(s);
    let can = |rt: &Runtime<AppState>| [t("train.pause"), t("train.cancel")].map(|label| labels(rt).contains(&label));
    assert_eq!(can(&rt), [true, true]);
    cancel(&mut rt.state);
    redraw(&mut rt);
    assert_eq!(can(&rt), [false, false]);
    pause(&mut rt.state);
    assert_eq!(methods(&rt.state), [START, "train.cancel"]);

    answer(&mut rt.state, "train.cancel", Err(EngineError::new("internal", "No.")));
    redraw(&mut rt);
    assert_eq!((can(&rt), states(&rt.state)[0].1), ([true, true], Running), "the refused cancel gives them back");
}

#[test]
fn a_training_that_ends_while_it_is_cancelled_is_done() {
    let mut s = app();
    add(&mut s);
    learns(&mut s);
    cancel(&mut s);
    event(&mut s, "train.done", "job-1", json!({ "voice_id": "my-voice", "epochs": 300, "elapsed_s": 3300.0 }));
    assert_eq!((states(&s), s.train.stopping), (vec![("My voice", Done)], false));
    assert!(s.train.note.is_none());
}
