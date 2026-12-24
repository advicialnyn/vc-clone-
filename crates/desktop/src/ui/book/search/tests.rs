use super::*;
use crate::engine::protocol::{EngineError, Event};
use crate::ui::book::turn::tests::{BOOK, answer, asked, begun, draft, event, reads, sent, states, summary_json};
use crate::ui::queue::{books, store, tests::new as text};
use Status::*;

/// Three voices are picked for Moby, and nobody looked for its speakers yet.
fn app() -> AppState {
    let mut s = AppState::default();
    draft(&mut s, "/b/Moby.epub");
    s.shell.components = None;
    (s.book.voices, s.book.second) = (3, Role::Men);
    (s.book.cast.men, s.book.cast.women) = (Some("me".into()), Some("pro".into()));
    s
}

fn text_waits(s: &mut AppState) -> u64 {
    let id = s.queue.add(text("a"), 1.0);
    s.queue.started(id);
    id
}

fn frees(s: &mut AppState, id: u64) {
    s.queue.stopped(id);
    queue::pump(s);
}

fn job() -> Result<Value, EngineError> {
    Ok(json!({ "job": "j", "key": "k" }))
}

fn speakers() -> Value {
    json!({ "key": "k", "mode": "fast", "characters": [{ "name": "Ahab", "gender": "m", "lines": 9 }],
        "lines": { "men": 9, "women": 1, "narrator": 3 }, "voices": { "narrator": "male, elderly", "men": "male, child",
        "women": "female, teenager" } })
}

fn found_it(s: &AppState) -> Option<&str> {
    s.book.cast.found.as_ref().map(|c| c.characters[0].name.as_str())
}

#[test]
fn a_search_starts_at_once_or_waits_behind_a_text_a_book_and_a_training() {
    let mut s = app();
    add(&mut s, false);
    assert_eq!((asked(&s), states(&s)), (vec!["book.cast"], vec![("Moby", Running)]));
    type Hold = fn(&mut AppState);
    let holds: [Hold; 4] = [
        |s| _ = text_waits(s),
        |s| s.book.project = Some(BookSummary { id: "x".into(), status: "running".into(), ..Default::default() }),
        |s| crate::ui::train::scene_running(s),
        |s| s.queue.set_paused(true),
    ];
    for (n, hold) in holds.into_iter().enumerate() {
        let mut s = app();
        hold(&mut s);
        add(&mut s, false);
        add(&mut s, true);
        let waits = s.queue.items.iter().filter(|i| (i.kind, i.status) == (Kind::Cast, Waiting)).count();
        assert_eq!((asked(&s), waits), (vec![], 1), "{n}: added once");
    }
}

#[test]
fn a_search_sends_the_chapters_of_its_press_and_brings_the_speakers() {
    let mut s = app();
    let id = text_waits(&mut s);
    add(&mut s, false);
    let d = s.book.draft.as_mut().unwrap();
    d.chapters.truncate(2);
    frees(&mut s, id);
    let params = sent(&s, "book.cast");
    assert_eq!(params["chapters"].as_array().unwrap().len(), CHAPTERS.len() - 1, "the ticked ones");
    assert_eq!((&params["cast"], params.get("again")), (&json!("fast"), None));
    answer(&mut s, "book.cast", job());
    assert!(finding_speakers(&s) && runs(&s));
    event(&mut s, "book.cast_progress", json!({ "key": "k", "pct": 40.0 }));
    assert_eq!(status(&s), tf("book.finding_pct", &[("pct", &"40")]));
    event(&mut s, "book.cast_done", speakers());
    assert_eq!((found_it(&s), states(&s)[1].1, finding_speakers(&s)), (Some("Ahab"), Done, false));
}

#[test]
fn speakers_found_while_another_book_is_open_are_there_when_the_book_opens_again() {
    let _slots = Slots::new("search-slot");
    let mut s = app();
    add(&mut s, false);
    answer(&mut s, "book.cast", job());
    stash_current(&mut s);
    draft(&mut s, "/b/Dick.epub");
    s.book.cast = Cast::default();
    assert!(!runs(&s), "Dick is not searched");
    add(&mut s, false);
    assert_eq!(states(&s), [("Moby", Running), ("Dick", Waiting)]);
    event(&mut s, "book.cast_done", speakers());
    assert_eq!((found_it(&s), states(&s)[1].1), (None, Running), "the next search runs");
    stash_current(&mut s);
    open_entry(&mut s, Some("/b/Moby.epub".into()), None);
    assert_eq!(found_it(&s), Some("Ahab"));
}

#[test]
fn a_book_with_voices_for_all_needs_no_search_of_its_own() {
    let mut s = app();
    text_waits(&mut s);
    assert_eq!(start_blocker(&s), None);
    add(&mut s, false);
    assert_eq!(start_blocker(&s), None, "nor does a search that waits hold it");
    read_book(&mut s);
    assert_eq!(states(&s)[1..], [("Moby", Waiting), ("Moby", Waiting)]);
}

#[test]
fn cancel_before_the_answer_still_ends_the_search() {
    let mut s = app();
    add(&mut s, false);
    cancel(&mut s);
    assert_eq!(asked(&s), ["book.cast"]);
    answer(&mut s, "book.cast", job());
    assert_eq!(asked(&s), ["book.cast", "book.cast_cancel"]);
    event(&mut s, "book.cast_error", json!({ "key": "k", "code": "cancelled", "message": "x" }));
    assert_eq!((states(&s)[0].1, s.book.cast.error.clone()), (Stopped, None));
}

#[test]
fn a_search_that_fails_says_so_on_the_screen_and_on_its_row() {
    let mut s = app();
    add(&mut s, false);
    answer(&mut s, "book.cast", job());
    let msg =
        Event { event: "job.error".into(), job: Some("j".into()), data: json!({ "code": "x", "message": "No." }) };
    on_engine(&mut s, &EngineMsg::Event(msg));
    assert_eq!((states(&s)[0].1, s.book.cast.error.clone()), (Failed, s.queue.items[0].error.clone()));
    assert!(s.book.cast.error.is_some());
    add(&mut s, false);
    assert_eq!((states(&s), s.book.cast.error.clone()), (vec![("Moby", Running)], None), "in place of the failed one");
}

#[test]
fn an_engine_that_is_not_free_is_asked_again() {
    let not_ready = |reason: &str| {
        let mut e = EngineError::new("not_ready", "Later.");
        e.reason = Some(reason.into());
        e
    };
    type Start = fn(&mut AppState);
    let goes_on = |s: &mut AppState| {
        read_book(s);
        begun(s, BOOK);
        event(s, "book.paused", summary_json(BOOK, "paused"));
        s.shell.asked = Some(Vec::new());
        read_book(s);
    };
    let starts: [(Start, &str); 3] =
        [(|s| add(s, false), "book.cast"), (read_book, "book.start"), (goes_on, "book.resume")];
    for (start, method) in starts {
        for e in [EngineError::new("busy", "x"), not_ready("paused"), not_ready("loading")] {
            // A search or a stopped one can take the models away before the app hears of it.
            for heard in [true, false] {
                let mut s = app();
                start(&mut s);
                if let EngineStatus::Ready { tts, .. } = &mut s.shell.engine {
                    *tts = e.reason.clone().filter(|_| heard).or(Some("ready".into()));
                }
                answer(&mut s, method, Err(e.clone()));
                assert_eq!((states(&s)[0].1, s.book.cast.error.clone()), (Waiting, None), "{method} {e:?} {heard}");
                event(&mut s, "models", json!({}));
                assert_eq!((states(&s)[0].1, asked(&s)), (Running, vec![method, method]), "{method} {e:?} {heard}");
            }
        }
    }
}

#[test]
fn what_is_gone_at_its_turn_fails_the_search() {
    type Change = fn(&mut AppState);
    let cases: [(Change, &str); 2] = [
        (|s| s.shell.components = Some(Vec::new()), "book.install_cast"),
        (|s| remove_entry(s, Some("/b/Moby.epub".into()), None), "queue.book_text_gone"),
    ];
    for (change, why) in cases {
        let mut s = app();
        let id = text_waits(&mut s);
        add(&mut s, false);
        s.queue.add(text("b"), 3.0);
        change(&mut s);
        s.queue.stopped(id);
        assert!(queue::pump(&mut s));
        assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Failed, Some(t(why))));
        assert_eq!(states(&s)[2].1, Running, "the queue goes on");
    }
}

#[test]
fn a_search_comes_back_with_its_text_and_only_a_stopped_engine_makes_it_again() {
    let folder = store::Folder::new("search-back");
    let mut s = app();
    add(&mut s, false);
    answer(&mut s, "book.cast", job());
    let saved = books::tests::save(&mut s.queue, &folder);
    let line = &saved["items"][0];
    assert_eq!(
        (&line["kind"], &line["method"], &line["about"]["theirs"]),
        (&json!("cast"), &json!(FIND), &json!(false))
    );
    assert!(line["params"].get("chapters").is_none() && line["text"].as_str().unwrap().starts_with("queue-books/"));
    store::by_the_released_version(&folder, |_| ());
    let mut t = app();
    t.queue = books::tests::load(&folder);
    queue::pump(&mut t);
    assert_eq!((states(&t), asked(&t)), (vec![("Moby", Paused)], vec![]));
    let was = sent(&s, "book.cast");
    queue::retry(&mut t, 1);
    queue::pump(&mut t);
    assert_eq!(sent(&t, "book.cast"), was);

    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!((states(&s)[0].1, finding_speakers(&s)), (Waiting, false));
}

#[test]
fn find_who_speaks_takes_the_place_of_an_interrupted_search() {
    let folder = store::Folder::new("search-anew");
    let mut s = app();
    add(&mut s, false);
    books::tests::save(&mut s.queue, &folder);
    let mut s = app();
    s.queue = books::tests::load(&folder);
    assert!(of_draft(&s).is_none(), "the button is there");
    add(&mut s, false);
    assert_eq!(states(&s), [("Moby", Running)]);
}

#[test]
fn a_search_of_another_program_has_a_row_and_is_never_started_here() {
    let mut s = app();
    event(&mut s, "book.cast_progress", json!({ "key": "api", "pct": 5.0 }));
    assert_eq!((states(&s), asked(&s)), (vec![(t("book.find").as_str(), Running)], vec![]));
    assert!(finding_speakers(&s) && !runs(&s));
    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!(states(&s)[0].1, Stopped);
}

#[test]
fn kept_speakers_come_without_a_row() {
    let mut s = app();
    text_waits(&mut s);
    ask_kept_cast(&mut s);
    answer(
        &mut s,
        "book.cast",
        Ok(json!({ "key": "k", "job": null, "characters": [{ "name": "Ahab", "gender": "m", "lines": 9 }] })),
    );
    assert_eq!((found_it(&s), s.queue.items.len()), (Some("Ahab"), 1));
}

fn window(s: AppState) -> rune::runtime::Runtime<AppState> {
    use rune::runtime::{Env, Runtime};
    crate::i18n::set_for_thread(crate::i18n::Lang::En);
    let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 1300.0), Env::new(true, 1.0), text);
    rt.frame(0.1);
    rt
}

fn redraw(rt: &mut rune::runtime::Runtime<AppState>) {
    rt.invalidate();
    rt.frame(0.1);
}

fn element(rt: &rune::runtime::Runtime<AppState>, key: &str) -> Option<String> {
    let e = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key))?;
    e.text.or(e.label)
}

#[test]
fn the_screen_says_what_became_of_the_search() {
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut rt = window(app());
    assert_eq!(element(&rt, "book-find-go"), Some(t("book.find")));
    let id = text_waits(&mut rt.state);
    redraw(&mut rt);
    assert_eq!(element(&rt, "book-find-go"), Some(t("speak.add_to_queue")));
    rt.click("book-find-go");
    redraw(&mut rt);
    let waits = format!("{}: {}", t("book.find"), where_it_waits(&rt.state, 2));
    assert_eq!(element(&rt, "book-find-waits"), Some(waits));
    rt.click("book-find-unqueue");
    redraw(&mut rt);
    assert_eq!((element(&rt, "book-find-waits"), rt.state.queue.items.len()), (None, 1));
    rt.click("book-find-go");
    frees(&mut rt.state, id);
    redraw(&mut rt);
    assert_eq!(element(&rt, "book-find"), Some(tf("book.finding_pct", &[("pct", &"0")])));
    assert_eq!(element(&rt, "book-find-cancel"), Some(t("book.cancel")));
}

#[test]
fn a_book_that_is_read_lets_the_search_of_another_wait() {
    let mut s = app();
    read_book(&mut s);
    begun(&mut s, BOOK);
    event(&mut s, "book.progress", reads(BOOK));
    draft(&mut s, "/b/Dick.epub");
    s.book.cast = Cast::default();
    add(&mut s, false);
    assert_eq!(states(&s), [("Moby", Running), ("Dick", Waiting)]);
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
    assert_eq!(states(&s), [("Moby", Done), ("Dick", Running)]);
}

#[test]
fn a_search_again_that_failed_is_said_beside_the_older_result() {
    use rune::runtime::{Env, Runtime};
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    add(&mut s, false);
    answer(&mut s, "book.cast", Ok(speakers()));
    add(&mut s, true);
    answer(&mut s, "book.cast", Err(EngineError::new("internal", "The disk is full.")));
    let error = s.book.cast.error.clone().unwrap();
    s.shell.toasts.clear();
    let fonts = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 1300.0), Env::new(true, 1.0), fonts);
    rt.frame(0.1);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    let found = cast_caption(rt.state.book.cast.found.as_ref().unwrap());
    assert!(texts.contains(&error) && texts.contains(&found), "{texts:?}");
}

#[test]
fn the_queue_starts_nothing_while_the_kept_speakers_are_fetched() {
    let mut s = app();
    ask_kept_cast(&mut s);
    s.queue.add(text("a"), 1.0);
    queue::pump(&mut s);
    assert_eq!(s.queue.running(), None);
    answer(&mut s, "book.cast", Ok(speakers()));
    assert!(s.queue.running().is_some());
}

#[test]
fn a_search_cancelled_before_the_engine_refused_it_is_not_made_later() {
    let not_ready =
        |reason: &str| EngineError { reason: Some(reason.into()), ..EngineError::new("not_ready", "Later.") };
    for e in [EngineError::new("busy", "x"), not_ready("loading"), not_ready("paused")] {
        let mut s = app();
        add(&mut s, false);
        cancel(&mut s);
        answer(&mut s, "book.cast", Err(e.clone()));
        event(&mut s, "models", json!({}));
        assert_eq!((states(&s), asked(&s)), (vec![("Moby", Stopped)], vec!["book.cast"]), "{e:?}");
        assert!(s.book.cast.error.is_none() && !finding_speakers(&s));
    }
}
