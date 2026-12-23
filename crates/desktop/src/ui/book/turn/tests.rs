use super::*;
use crate::engine::protocol::{EngineError, Event};
use crate::ui::queue::tests::new as text;

const BOOK: &str = "moby-1";

fn draft(s: &mut AppState, path: &str) {
    scene_imported(s);
    let d = s.book.draft.as_mut().unwrap();
    d.file.path = path.into();
    d.file.title = Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
    for (i, c) in d.chapters.iter_mut().enumerate() {
        c.text = format!("{path}, chapter {i}.");
    }
    s.book.book_keys.clear();
    s.shell.asked.get_or_insert_default();
}

fn app() -> AppState {
    let mut s = AppState::default();
    draft(&mut s, "/b/Moby.epub");
    s
}

fn asked(s: &AppState) -> Vec<&str> {
    s.shell.asked.iter().flatten().map(|(method, _)| method.as_str()).filter(|m| *m != "book.list").collect()
}

fn sent(s: &AppState, method: &str) -> Value {
    s.shell.asked.iter().flatten().rev().find(|(m, _)| m == method).expect(method).1.clone()
}

fn answer(s: &mut AppState, method: &str, result: Result<Value, EngineError>) {
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == method).expect(method);
    on_engine(s, &EngineMsg::Response { id: at as u64 + 1, result });
    queue::pump(s);
}

fn event(s: &mut AppState, name: &str, data: Value) {
    let msg = EngineMsg::Event(Event { event: name.into(), job: None, data });
    queue::on_engine(s, &msg);
    on_engine(s, &msg);
    queue::pump(s);
}

fn begun(s: &mut AppState, id: &str) {
    answer(s, "book.start", Ok(json!({ "id": id, "job": format!("job-{id}"), "folder": "/o" })));
}

fn reads(id: &str) -> Value {
    json!({ "id": id, "chapter": 0, "chapters": 8, "segment": 2, "segments": 9, "percent": 1.0, "audio_s": 30.0,
        "elapsed_s": 10.0, "eta_s": 600.0, "est_audio_s": 3000.0 })
}

fn states(s: &AppState) -> Vec<(&str, Status)> {
    s.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect()
}

fn toasts(s: &AppState) -> Vec<&str> {
    s.shell.toasts.iter().map(|toast| toast.text.as_str()).collect()
}

/// Moby is being read, and Dick waits behind it.
fn two() -> AppState {
    let mut s = app();
    read_book(&mut s);
    begun(&mut s, BOOK);
    draft(&mut s, "/b/Dick.epub");
    read_book(&mut s);
    s
}

#[test]
fn a_book_starts_at_once_when_nothing_is_made_and_is_an_item_all_the_same() {
    let mut s = app();
    assert!(!queue::waits_turn(&s));
    read_book(&mut s);
    assert_eq!((asked(&s), states(&s)), (vec!["book.start"], vec![("Moby", Status::Running)]));
    assert!(toasts(&s).is_empty(), "{:?}", toasts(&s));
    begun(&mut s, BOOK);
    assert_eq!(linked(&s).map(|b| (b.id.as_str(), b.status.as_str())), Some((BOOK, "running")));
    event(&mut s, "book.progress", reads(BOOK));
    let item = s.queue.items[0].clone();
    assert_eq!(state(&s, &item).0, tf("book.chapter_of_pct", &[("k", &1), ("total", &8), ("pct", &"1")]));
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 3000.0, "elapsed_s": 900.0 }));
    let item = &s.queue.items[0];
    assert_eq!((item.status, item.duration_s, item.elapsed_s), (Status::Done, 3000.0, Some(900.0)));
}

#[test]
fn a_book_waits_behind_a_text_a_book_a_job_and_a_paused_queue() {
    type Hold = fn(&mut AppState);
    let holds: [Hold; 4] = [
        |s| {
            let id = s.queue.add(text("a"), 1.0);
            s.queue.started(id);
        },
        |s| s.book.project = Some(BookSummary { id: "api".into(), status: "running".into(), ..Default::default() }),
        |s| crate::ui::train::scene_running(s),
        |s| s.queue.set_paused(true),
    ];
    for (n, hold) in holds.into_iter().enumerate() {
        let mut s = app();
        hold(&mut s);
        s.shell.toasts.clear();
        assert!(queue::waits_turn(&s), "{n}");
        assert_eq!(read_blocker(&s), None, "{n}");
        read_book(&mut s);
        assert_eq!(asked(&s), Vec::<&str>::new(), "{n}");
        assert_eq!(states(&s).last(), Some(&("Moby", Status::Waiting)), "{n}");
        assert_eq!(toasts(&s), [tf("queue.added", &[("n", &1)])], "{n}");
        assert!(waits(&s) && !reading_locked(&s), "{n}");
        read_book(&mut s);
        assert_eq!(s.queue.items.iter().filter(|i| i.book.is_some()).count(), 1, "{n}: added once");
    }
}

#[test]
fn a_waiting_book_is_read_as_it_was_when_it_was_added() {
    let wanted = {
        let mut s = app();
        draft(&mut s, "/b/Dick.epub");
        s.speak.speed = 1.2;
        read_book(&mut s);
        sent(&s, "book.start")
    };
    let mut s = app();
    read_book(&mut s);
    begun(&mut s, BOOK);
    draft(&mut s, "/b/Dick.epub");
    s.speak.speed = 1.2;
    read_book(&mut s);
    (s.speak.speed, s.book.m4b, s.book.read_titles) = (0.8, false, false);
    let d = s.book.draft.as_mut().unwrap();
    d.chapters.truncate(2);
    d.chapters[1].text = "Changed.".into();
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    let (mut now, mut then) = (sent(&s, "book.start"), wanted);
    assert_eq!(now["chapters"].as_array().unwrap().len(), CHAPTERS.len() - 1);
    assert!(now["ref"].take().is_string() && then["ref"].take().is_string());
    assert_eq!(now, then);
    assert_eq!(states(&s), [("Moby", Status::Done), ("Dick", Status::Running)]);
}

#[test]
fn a_paused_book_lets_the_next_one_run_and_goes_on_right_after_it() {
    let mut s = two();
    s.queue.add(text("a"), 9.0);
    let first = s.queue.items[0].id;
    stop_book(&mut s, BOOK, "pause");
    assert_eq!(asked(&s).last(), Some(&"book.pause"));
    assert!(!can_stop(&s, &s.queue.items[0]), "it is stopping already");
    event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused", "chapters": 8, "percent": 1.0 }));
    begun(&mut s, "dick-1");
    assert_eq!(states(&s), [("Moby", Status::Paused), ("Dick", Status::Running), ("a", Status::Waiting)]);
    s.queue.go_on(first);
    queue::pump(&mut s);
    assert_eq!(asked(&s).last(), Some(&"book.start"), "one thing at a time");
    event(&mut s, "book.done", json!({ "id": "dick-1", "audio_s": 60.0 }));
    assert_eq!(sent(&s, "book.resume"), json!({ "id": BOOK }));
    assert_eq!(states(&s), [("Moby", Status::Running), ("Dick", Status::Done), ("a", Status::Waiting)]);
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
    assert_eq!(s.book.project.as_ref().map(|b| (b.id.as_str(), b.status.as_str())), Some((BOOK, "running")));
}

#[test]
fn a_paused_queue_holds_the_next_book_and_not_the_one_being_read() {
    let mut s = two();
    s.queue.set_paused(true);
    event(&mut s, "book.progress", reads(BOOK));
    assert_eq!(s.queue.items[0].status, Status::Running);
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    assert_eq!(states(&s), [("Moby", Status::Done), ("Dick", Status::Waiting)]);
    s.queue.set_paused(false);
    queue::pump(&mut s);
    assert_eq!(s.queue.items[1].status, Status::Running);
}

#[test]
fn a_book_that_fails_says_why_and_reads_on_when_tried_again() {
    let mut s = two();
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "internal", "message": "The disk is full." }));
    let item = s.queue.items[0].clone();
    assert_eq!((item.status, item.error.as_deref()), (Status::Failed, Some("The disk is full.")));
    assert_eq!(s.queue.items[1].status, Status::Running, "the next one runs");
    begun(&mut s, "dick-1");
    queue::retry(&mut s, item.id);
    event(&mut s, "book.done", json!({ "id": "dick-1", "audio_s": 60.0 }));
    assert_eq!(sent(&s, "book.resume"), json!({ "id": BOOK }));
}

#[test]
fn a_start_the_engine_refuses_fails_and_a_busy_engine_is_asked_again() {
    let mut s = app();
    read_book(&mut s);
    answer(&mut s, "book.start", Err(EngineError::new("busy", "Busy.")));
    assert_eq!((states(&s), asked(&s).len()), (vec![("Moby", Status::Waiting)], 1));
    event(&mut s, "models", json!({}));
    assert_eq!((states(&s), asked(&s).len()), (vec![("Moby", Status::Running)], 2));
    answer(&mut s, "book.start", Err(EngineError::new("not_found", "The voice is gone.")));
    assert_eq!(s.queue.items[0].status, Status::Failed);
    assert!(s.queue.items[0].error.is_some() && !toasts(&s).is_empty());
}

#[test]
fn cancel_stops_a_book_being_read_and_a_paused_one() {
    let mut s = two();
    stop_book(&mut s, BOOK, "cancel");
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "Stopped." }));
    assert_eq!(states(&s), [("Moby", Status::Stopped), ("Dick", Status::Running)]);
    let mut s = two();
    event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused" }));
    begun(&mut s, "dick-1");
    s.book.recent = vec![BookSummary { id: BOOK.into(), status: "paused".into(), ..Default::default() }];
    stop_book(&mut s, BOOK, "cancel");
    assert_eq!(sent(&s, "book.cancel"), json!({ "id": BOOK }));
    assert_eq!(states(&s), [("Moby", Status::Stopped), ("Dick", Status::Running)]);
    assert_eq!(s.book.recent[0].status, "cancelled");
}

#[test]
fn the_draft_keeps_its_book_while_another_one_is_read() {
    let mut s = two();
    draft(&mut s, "/b/Moby.epub");
    s.book.draft.as_mut().unwrap().book_id = Some(BOOK.into());
    event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused" }));
    begun(&mut s, "dick-1");
    assert_eq!(linked(&s).map(|b| b.status.as_str()), Some("paused"));
    assert_eq!(s.book.project.as_ref().unwrap().id, "dick-1");
    assert!(!reading_locked(&s));
    event(&mut s, "book.progress", reads("dick-1"));
    assert_eq!(linked(&s).unwrap().totals.audio_s, 0.0);
    stop(&mut s, "cancel");
    assert_eq!(sent(&s, "book.cancel"), json!({ "id": BOOK }), "the book on the screen, not the one being read");
}

#[test]
fn a_book_opened_while_another_is_read_is_loaded_beside_it() {
    let mut s = two();
    s.queue.items.pop();
    s.book.draft.as_mut().unwrap().book_id = Some("dick-0".into());
    link_book(&mut s);
    read_book(&mut s);
    assert_eq!(asked(&s).last(), Some(&"book.get"), "its chapters are not known yet");
    let row = json!({ "index": 0, "title": "One", "status": "done", "text": "/b/Dick.epub, chapter 1." });
    answer(&mut s, "book.get", Ok(json!({ "id": "dick-0", "status": "paused", "chapter_list": [row] })));
    assert_eq!(linked(&s).map(|b| b.id.as_str()), Some("dick-0"));
    read_book(&mut s);
    assert_eq!(states(&s), [("Moby", Status::Running), ("Dick", Status::Waiting)]);
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    let add = sent(&s, "book.add");
    assert_eq!((add["id"].as_str(), add["chapters"].as_array().unwrap().len()), (Some("dick-0"), CHAPTERS.len() - 2));
    answer(&mut s, "book.add", Ok(json!({ "id": "dick-0", "status": "paused", "chapter_list": [] })));
    assert_eq!(sent(&s, "book.resume"), json!({ "id": "dick-0" }));
    assert!(s.queue.items[1].book.as_ref().unwrap().begun);
}

#[test]
fn the_engine_that_stops_pauses_the_book_and_leaves_the_others_waiting() {
    let mut s = two();
    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!(states(&s), [("Moby", Status::Paused), ("Dick", Status::Waiting)]);
    assert!(state(&s, &s.queue.items[0]).0.starts_with(&t("book.status_interrupted")));
    let mut s = app();
    read_book(&mut s);
    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!(states(&s), [("Moby", Status::Waiting)], "the engine had not taken it");
}

#[test]
fn a_paused_book_hears_what_became_of_it() {
    for (status, now) in [("done", Status::Done), ("cancelled", Status::Stopped), ("error", Status::Failed)] {
        let mut s = two();
        event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused" }));
        request_list(&mut s);
        answer(&mut s, "book.list", Ok(json!({ "books": [{ "id": BOOK, "status": status, "audio_s": 9.0 }] })));
        assert_eq!(s.queue.items[0].status, now, "{status}");
    }
}

#[test]
fn a_book_begun_in_one_mode_does_not_go_on_in_the_other() {
    for (licence, commercial) in [(None, true), (Some("MVX-0000001".to_owned()), false)] {
        let mut s = two();
        event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused" }));
        begun(&mut s, "dick-1");
        event(&mut s, "book.done", json!({ "id": "dick-1", "audio_s": 60.0 }));
        crate::ui::licence::demo(&mut s, true, commercial);
        s.book.recent = vec![BookSummary { id: BOOK.into(), status: "paused".into(), licence, ..Default::default() }];
        let id = s.queue.items[0].id;
        let why = cannot_go_on(&s, &s.queue.items[0]).unwrap();
        s.queue.go_on(id);
        s.queue.add(text("a"), 9.0);
        s.shell.asked = Some(Vec::new());
        queue::pump(&mut s);
        let item = s.queue.get(id).unwrap();
        assert_eq!((item.status, item.error.as_ref()), (Status::Failed, Some(&why)), "{commercial}");
        assert_eq!(asked(&s), ["tts.generate"], "the next item runs");
    }
}

#[test]
fn a_book_whose_text_is_gone_fails_and_the_next_item_runs() {
    let mut s = two();
    s.queue.add(text("a"), 9.0);
    s.queue.items[1].book.as_mut().unwrap().chapters = None;
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    assert_eq!(states(&s), [("Moby", Status::Done), ("Dick", Status::Failed), ("a", Status::Running)]);
    assert_eq!(s.queue.items[1].error, Some(t("queue.book_text_gone")));
}

#[test]
fn a_forgotten_book_leaves_the_queue() {
    let mut s = two();
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    forget_book(&mut s, BOOK);
    assert_eq!(states(&s), [("Dick", Status::Running)]);
}

#[test]
fn your_books_and_the_draft_say_that_a_book_waits() {
    let mut s = two();
    let words = |s: &AppState| -> Vec<(String, String, bool)> {
        book_entries(s).into_iter().map(|e| (e.title, e.word, e.waits)).collect()
    };
    let waiting = ("Dick".to_owned(), t("book.in_queue"), true);
    assert!(words(&s).contains(&waiting), "{:?}", words(&s));
    stash_current(&mut s);
    draft(&mut s, "/b/Other.epub");
    assert!(words(&s).contains(&waiting), "{:?}", words(&s));
}

fn screen(s: AppState) -> (Vec<rune::runtime::ElementInfo>, rune::runtime::Runtime<AppState>) {
    let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let env = rune::runtime::Env::new(true, 1.0);
    let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, (1320.0, 1200.0), env, text);
    rt.frame(0.0);
    (rt.elements(), rt)
}

#[test]
fn the_bar_reads_the_book_adds_it_or_takes_it_out() {
    let says = |s: AppState, key: &str| {
        let (all, _) = screen(s);
        let at = all.iter().position(|e| e.key.as_deref() == Some(key))?;
        all[at..].iter().find_map(|e| e.text.clone())
    };
    assert_eq!(says(app(), "book-start"), Some(t("book.read")));
    let mut s = two();
    let waiting = s.queue.items[1].id;
    s.queue.remove(waiting);
    assert_eq!(says(s, "book-start"), Some(t("speak.add_to_queue")));
    assert_eq!(says(two(), "book-start"), None);
    assert_eq!(says(two(), "book-bar"), Some(t("book.in_queue")));
    assert_eq!(says(two(), "book-unqueue"), Some(t("queue.remove")));
}
