use super::*;
use crate::engine::protocol::Event;
use crate::state::Screen;
use crate::ui::queue::{books, store};
use rune::runtime::{Env, Runtime};

/// The form is filled in and nothing is being made.
fn app() -> AppState {
    let mut s = AppState::default();
    scene_omnivoice(&mut s);
    s.settings.autoplay = false;
    s.shell.asked = Some(Vec::new());
    s
}

fn write_text(s: &mut AppState) {
    s.speak.text = TextEdit::new("A text.");
    speak::generate(s);
    queue::pump(s);
}

fn text_ended(s: &mut AppState) {
    let id = s.queue.running().unwrap();
    s.queue.stopped(id);
    s.speak = Default::default();
    queue::pump(s);
}

fn asked(s: &AppState) -> Vec<&Value> {
    s.shell.asked.iter().flatten().filter(|(m, _)| m == MAKE).map(|(_, p)| p).collect()
}

fn hear(s: &mut AppState, msg: EngineMsg) {
    shell::engine_says(s, &msg);
    queue::settle(s);
}

fn answer(s: &mut AppState, result: Result<Value, EngineError>) {
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == MAKE).unwrap();
    hear(s, EngineMsg::Response { id: at as u64 + 1, result });
}

fn made(s: &mut AppState, id: &str) {
    let take = json!({ "id": id, "path": format!("/d/{id}/speech.wav"), "reference": format!("/d/{id}/voice.wav"),
        "duration_s": 5.7, "model": "omnivoice", "language": "en", "description": "female" });
    answer(s, Ok(take));
}

fn states(s: &AppState) -> Vec<(&str, Status)> {
    s.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect()
}

fn takes(s: &AppState) -> Vec<&str> {
    s.design.takes.iter().map(|t| t.id.as_str()).collect()
}

fn window(s: AppState) -> Runtime<AppState> {
    crate::i18n::set_for_thread(crate::i18n::Lang::En);
    let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 1500.0), Env::new(true, 1.0), text);
    rt.frame(0.1);
    rt
}

fn redraw(rt: &mut Runtime<AppState>) {
    rt.invalidate();
    rt.frame(0.1);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    rt.click(key);
    redraw(rt);
}

fn label(rt: &Runtime<AppState>) -> String {
    let button = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("design-generate")).unwrap();
    assert!(button.focusable, "it can be pressed");
    button.label.unwrap()
}

fn said(rt: &Runtime<AppState>) -> Vec<String> {
    let its = |e: &rune::runtime::ElementInfo| !e.exiting && e.key.as_deref() == Some("design-open-said");
    rt.elements().into_iter().filter(its).filter_map(|e| e.text).collect()
}

use Status::*;

const FIRST: &str = "Female, middle-aged, low pitch, british accent";

#[test]
fn the_button_says_what_a_press_does() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    fn ask(s: &mut AppState, what: &str) {
        (shell::all_asked().find(|a| a.what == what).unwrap().ask)(s);
    }
    type Ready = fn(&mut AppState);
    let cases: [(&str, Ready, &str); 7] = [
        ("free", |_| (), "design.generate"),
        ("a text", write_text, "speak.add_to_queue"),
        ("a book", |s| ask(s, "a new book"), "speak.add_to_queue"),
        ("a training", |s| ask(s, "a training"), "speak.add_to_queue"),
        ("an edit", |s| ask(s, "an edit"), "speak.add_to_queue"),
        ("another take", generate, "speak.add_to_queue"),
        ("the paused queue", |s| s.queue.set_paused(true), "speak.add_to_queue"),
    ];
    for (name, ready, says) in cases {
        let mut s = app();
        ready(&mut s);
        let before = s.queue.items.len();
        let mut rt = window(s);
        assert_eq!(label(&rt), t(says), "{name}");
        click(&mut rt, "design-generate");
        let s = &rt.state;
        let item = s.queue.items.last().unwrap();
        assert_eq!((s.queue.items.len(), item.kind), (before + 1, Kind::Design), "{name}");
        assert_eq!(item.status, if name == "free" { Running } else { Waiting }, "{name}");
    }
}

#[test]
fn takes_are_made_one_behind_the_other_with_the_choices_of_their_press() {
    let mut s = app();
    write_text(&mut s);
    generate(&mut s);
    s.design.picks = [1, 0, 0, 0, 0];
    s.design.text = TextEdit::new("Another text.");
    generate(&mut s);
    s.design.picks = [0; 5];
    assert_eq!(states(&s), [("A text.", Running), (FIRST, Waiting), ("Male", Waiting)]);
    text_ended(&mut s);
    assert_eq!(asked(&s)[0]["description"], "female, middle-aged, low pitch, british accent");
    made(&mut s, "one");
    assert_eq!(asked(&s)[1]["text"], "Another text.");
    made(&mut s, "two");
    assert_eq!((states(&s)[1].1, states(&s)[2].1, takes(&s)), (Done, Done, vec!["two", "one"]));
}

#[test]
fn the_same_choices_make_another_voice_each_time() {
    let mut s = app();
    generate(&mut s);
    generate(&mut s);
    assert_eq!(states(&s), [(FIRST, Running), (FIRST, Waiting)]);
}

#[test]
fn a_take_lands_in_the_list_also_on_another_tab() {
    let mut s = app();
    generate(&mut s);
    s.settings.autoplay = true;
    s.screen = Screen::Speak;
    made(&mut s, "one");
    let item = &s.queue.items[0];
    assert_eq!((takes(&s), item.status, item.path.clone()), (vec!["one"], Done, Some("/d/one/speech.wav".into())));
    assert!(s.playbar.now.is_none(), "nothing starts to sound on another tab");
    assert!(item.personal, "an answer without a licence");
}

#[test]
fn the_tab_says_what_became_of_each_take() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    write_text(&mut s);
    generate(&mut s);
    generate(&mut s);
    let mut rt = window(s);
    let waits = tf("queue.waits_for", &[("why", &t("modules.busy_speech"))]);
    let place = |n: usize| format!("{} · {waits}", tf("queue.in_line", &[("n", &n)]));
    assert_eq!(said(&rt), [place(1), place(2)]);
    text_ended(&mut rt.state);
    redraw(&mut rt);
    assert_eq!(said(&rt)[0], t("design.generating"));
    click(&mut rt, "design-unqueue-3");
    assert_eq!((said(&rt).len(), states(&rt.state).len()), (1, 2), "taken back");
    click(&mut rt, "design-cancel");
    assert_eq!(said(&rt), [t("design.cancelling")]);
    assert_eq!(rt.state.shell.asked.as_ref().unwrap().last().unwrap().0, "voices.design_cancel");
    answer(&mut rt.state, Err(EngineError::new("cancelled", "x")));
    redraw(&mut rt);
    assert_eq!((states(&rt.state)[1].1, said(&rt).len(), rt.state.design.error.clone()), (Stopped, 0, None));
    assert_eq!(label(&rt), t("design.generate"));
}

#[test]
fn a_take_refused_in_the_mode_of_its_turn_fails_with_the_reason_and_the_next_starts() {
    let mut s = app();
    write_text(&mut s);
    generate(&mut s);
    pick_model(&mut s, "voxcpm");
    s.design.description = TextEdit::new("a warm voice");
    generate(&mut s);
    licence::demo(&mut s, true, true);
    text_ended(&mut s);
    assert_eq!(states(&s)[1..], [(FIRST, Failed), ("A warm voice", Running)]);
    assert_eq!(s.queue.items[1].error, Some(t("licence.why_model")));
    assert_eq!(asked(&s).len(), 1);
}

#[test]
fn exact_stress_is_refused_in_commercial_mode_too() {
    let mut s = app();
    pick_model(&mut s, "voxcpm");
    set_language(&mut s, "uk");
    write_text(&mut s);
    generate(&mut s);
    assert_eq!(s.queue.items[1].params["exact_stress"], true);
    licence::demo(&mut s, true, true);
    text_ended(&mut s);
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Failed, Some(t("licence.why_stress"))));
}

#[test]
fn a_model_removed_before_the_turn_fails_the_take() {
    let mut s = app();
    without(&mut s, &[]);
    write_text(&mut s);
    generate(&mut s);
    without(&mut s, &["omnivoice"]);
    text_ended(&mut s);
    let why = tf("setup.card_missing_title", &[("name", &part_name("omnivoice"))]);
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Failed, Some(why.clone())));
    assert_eq!(s.design.error, Some(why));
}

#[test]
fn an_engine_that_is_not_free_is_asked_again() {
    let mut paused = EngineError::new("not_ready", "A voice trains.");
    paused.reason = Some("paused".into());
    for refused in [EngineError::new("busy", "Busy."), paused] {
        let mut s = app();
        generate(&mut s);
        answer(&mut s, Err(refused));
        assert_eq!((states(&s)[0].1, asked(&s).len(), s.design.error.clone()), (Waiting, 1, None));
        hear(&mut s, EngineMsg::Event(Event { event: "models".into(), job: None, data: json!({}) }));
        assert_eq!((states(&s)[0].1, asked(&s).len()), (Running, 2));
    }
    let mut s = app();
    generate(&mut s);
    answer(&mut s, Err(EngineError::new("internal", "No.")));
    assert_eq!((states(&s)[0].1, s.design.error.is_some()), (Failed, true));
}

/// The engine tells nobody when a take that another program asked for is made.
#[test]
fn a_busy_engine_that_says_nothing_is_asked_again_after_a_while() {
    let mut s = app();
    s.shell.now = 100.0;
    generate(&mut s);
    answer(&mut s, Err(EngineError::new("busy", "Busy.")));
    let due = queue::asks_again_at(&s).unwrap();
    s.shell.now = due - 0.1;
    queue::settle(&mut s);
    assert_eq!(asked(&s).len(), 1);
    s.shell.now = due;
    queue::settle(&mut s);
    assert_eq!((asked(&s).len(), states(&s)[0].1, queue::asks_again_at(&s)), (2, Running, None));
}

#[test]
fn takes_come_back_after_a_restart_and_only_a_stopped_engine_makes_one_again() {
    let folder = store::Folder::new("design-back");
    let mut s = app();
    generate(&mut s);
    generate(&mut s);
    let file = books::tests::save(&mut s.queue, &folder);
    let line = &file["items"][0];
    assert_eq!((&line["kind"], &line["method"], &line["title"]), (&json!("design"), &json!(MAKE), &json!(FIRST)));
    store::by_the_released_version(&folder, |_| ());
    let back = books::tests::load(&folder);
    let seen: Vec<_> = back.items.iter().map(|i| (i.kind, i.status, i.params.clone())).collect();
    let was = s.queue.items.iter().zip([Paused, Waiting]);
    let was: Vec<_> = was.map(|(i, status)| (Kind::Design, status, i.params.clone())).collect();
    assert_eq!(seen, was);

    hear(&mut s, EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!((states(&s)[0].1, s.design.error.clone(), generating(&s)), (Waiting, None, false));
}

#[test]
fn the_queue_has_what_a_take_needs() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    generate(&mut s);
    made(&mut s, "one");
    generate(&mut s);
    s.screen = Screen::Queue;
    let mut rt = window(s);
    let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    for key in ["queue-play-1", "queue-stop", "queue-design-1"] {
        assert!(keys.iter().any(|k| k == key), "{key}: {keys:?}");
    }
    assert!(!keys.iter().any(|k| k.starts_with("queue-pause-")), "the engine cannot pause it");
    click(&mut rt, "queue-stop");
    assert!(rt.state.design.cancelling);
    click(&mut rt, "queue-design-1");
    assert_eq!(rt.state.screen, Screen::Design);
}

#[test]
fn the_row_of_a_take_that_gave_way_to_newer_ones_says_so() {
    let mut s = app();
    generate(&mut s);
    made(&mut s, "one");
    let said = |s: &AppState| says(s, &s.queue.items[0]);
    assert!(!said(&s).contains(&t("queue.take_deleted")));
    let listed = |s: &AppState| s.shell.asked.iter().flatten().filter(|(m, _)| m == "voices.design_takes").count();
    let before = listed(&s);
    let one = s.design.takes[0].clone();
    s.design.takes = (0..40).map(|n| Take { id: format!("newer-{n}"), ..one.clone() }).chain([one.clone()]).collect();
    generate(&mut s);
    made(&mut s, "last");
    assert_eq!(listed(&s), before + 1, "the engine deleted some");
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == "voices.design_takes").unwrap();
    assert!(!said(&s).contains(&t("queue.take_deleted")), "not before the list is here");
    hear(&mut s, EngineMsg::Response { id: at as u64 + 1, result: Ok(json!({ "takes": [] })) });
    assert!(said(&s).contains(&t("queue.take_deleted")), "{}", said(&s));
}

#[test]
fn a_take_cancelled_before_the_engine_refused_it_is_not_made_later() {
    let not_ready =
        |reason: &str| EngineError { reason: Some(reason.into()), ..EngineError::new("not_ready", "Later.") };
    for e in [EngineError::new("busy", "x"), not_ready("loading"), not_ready("paused")] {
        let mut s = app();
        generate(&mut s);
        super::super::cancel(&mut s);
        answer(&mut s, Err(e.clone()));
        hear(&mut s, EngineMsg::Event(Event { event: "models".into(), job: None, data: json!({}) }));
        assert_eq!((states(&s)[0].1, asked(&s).len(), generating(&s)), (Stopped, 1, false), "{e:?}");
        assert_eq!((s.design.error.clone(), s.design.cancelling), (None, false));
    }
}
