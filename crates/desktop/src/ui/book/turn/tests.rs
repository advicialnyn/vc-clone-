use super::*;
use crate::engine::protocol::{EngineError, Event};
use crate::ui::queue::{store, tests::new as text};

mod pairs;
mod places;

pub(in crate::ui::book) const BOOK: &str = "moby-1";

pub(in crate::ui::book) fn draft(s: &mut AppState, path: &str) {
    scene_imported(s);
    let d = s.book.draft.as_mut().unwrap();
    d.file.path = path.into();
    d.file.title = Path::new(path).file_stem().unwrap().to_string_lossy().into_owned();
    for (i, c) in d.chapters.iter_mut().enumerate() {
        c.text = format!("{path}, chapter {i}.");
    }
    s.book.book_texts.clear();
    s.shell.asked.get_or_insert_default();
}

pub(in crate::ui::book) fn app() -> AppState {
    let mut s = AppState::default();
    draft(&mut s, "/b/Moby.epub");
    s
}

pub(in crate::ui::book) fn asked(s: &AppState) -> Vec<&str> {
    s.shell.asked.iter().flatten().map(|(method, _)| method.as_str()).filter(|m| *m != "book.list").collect()
}

pub(in crate::ui::book) fn sent(s: &AppState, method: &str) -> Value {
    s.shell.asked.iter().flatten().rev().find(|(m, _)| m == method).expect(method).1.clone()
}

pub(in crate::ui::book) fn answer(s: &mut AppState, method: &str, result: Result<Value, EngineError>) {
    let at = s.shell.asked.as_ref().unwrap().iter().rposition(|(m, _)| m == method).expect(method);
    on_engine(s, &EngineMsg::Response { id: at as u64 + 1, result });
    queue::pump(s);
}

pub(in crate::ui::book) fn event(s: &mut AppState, name: &str, data: Value) {
    let msg = EngineMsg::Event(Event { event: name.into(), job: None, data });
    queue::on_engine(s, &msg);
    on_engine(s, &msg);
    queue::pump(s);
}

pub(in crate::ui::book) fn begun(s: &mut AppState, id: &str) {
    let mut rows = sent(s, "book.start")["chapters"].clone();
    rows.as_array_mut().unwrap().retain(|row| !row["text"].as_str().unwrap().trim().is_empty());
    for (at, row) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
        (row["index"], row["status"]) = (json!(at), json!("waiting"));
    }
    answer(s, "book.start", Ok(json!({ "id": id, "job": format!("job-{id}"), "folder": "/o" })));
    if s.book.link_req.is_some() {
        let mut book = serde_json::to_value(linked(s).unwrap()).unwrap();
        book["chapter_list"] = rows;
        answer(s, "book.get", Ok(book));
    }
}

pub(in crate::ui::book) fn reads(id: &str) -> Value {
    json!({ "id": id, "chapter": 0, "chapters": 8, "segment": 2, "segments": 9, "percent": 1.0, "audio_s": 30.0,
        "elapsed_s": 10.0, "eta_s": 600.0, "est_audio_s": 3000.0 })
}

pub(in crate::ui::book) fn states(s: &AppState) -> Vec<(&str, Status)> {
    s.queue.items.iter().map(|i| (i.text.as_str(), i.status)).collect()
}

pub(in crate::ui::book) fn toasts(s: &AppState) -> Vec<&str> {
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
    assert_eq!(asked(&s)[asked(&s).len() - 2..], ["book.start", "book.get"], "one thing at a time");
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

fn places(params: &Value) -> Vec<u64> {
    params["chapters"].as_array().unwrap().iter().filter_map(|c| c["number"].as_u64()).collect()
}

#[test]
fn a_new_book_tells_the_places_of_its_chapters_in_the_file() {
    let mut s = app();
    let chapters = &mut s.book.draft.as_mut().unwrap().chapters;
    chapters.iter_mut().enumerate().for_each(|(i, c)| c.include = i == 2 || i == 4);
    read_book(&mut s);
    let start = sent(&s, "book.start");
    assert_eq!((places(&start), &start["total"]), (vec![3, 5], &json!(CHAPTERS.len())));
}

#[test]
fn chapters_added_later_tell_the_places_of_those_the_book_has() {
    let mut s = app();
    let d = s.book.draft.as_mut().unwrap();
    d.book_id = Some(BOOK.into());
    d.chapters.iter_mut().enumerate().for_each(|(i, c)| c.include = i < 3);
    link_book(&mut s);
    let row = |index: usize, text: &str| json!({ "index": index, "title": "A", "status": "done", "text": text });
    let rows = [row(0, "/b/Moby.epub, chapter 2."), row(1, "Joined since."), row(2, "/b/Moby.epub, chapter 4.")];
    answer(&mut s, "book.get", Ok(json!({ "id": BOOK, "status": "paused", "chapter_list": rows })));
    read_book(&mut s);
    let add = sent(&s, "book.add");
    assert_eq!((places(&add), &add["numbers"]), (vec![1, 2], &json!([3, null, 5])));
    assert_eq!(add["total"], json!(CHAPTERS.len()));
}

/// An old book of chapters 3 and 5, then 1: every chapter of the draft is in it.
fn old_book(texts: [&str; 3], status: [&str; 3]) -> AppState {
    let mut s = app();
    let d = s.book.draft.as_mut().unwrap();
    d.book_id = Some(BOOK.into());
    d.chapters.iter_mut().enumerate().for_each(|(i, c)| c.include = [0, 2, 4].contains(&i));
    link_book(&mut s);
    let row = |at: usize| json!({ "index": at, "title": "A", "status": status[at], "text": texts[at] });
    let book = json!({ "id": BOOK, "status": "paused", "chapter_list": [row(0), row(1), row(2)] });
    answer(&mut s, "book.get", Ok(book));
    s
}

const TEXTS: [&str; 3] = ["/b/Moby.epub, chapter 2.", "/b/Moby.epub, chapter 4.", "/b/Moby.epub, chapter 0."];

#[test]
fn an_old_book_hears_the_places_of_its_chapters_when_it_is_resumed_finished_or_read_again() {
    type Press = fn(&mut AppState);
    let again: Press = |s| reread(s, None, Some(vec![1]));
    for (what, method, press, last) in [
        ("resumed", "book.resume", read_book as Press, "waiting"),
        ("finished", "book.resume", read_book, "done"),
        ("read again", "book.reread", again, "done"),
    ] {
        let mut s = old_book(TEXTS, ["done", "done", last]);
        press(&mut s);
        assert_eq!(sent(&s, method)["numbers"], json!([3, 5, 1]), "{what}");
    }
}

#[test]
fn a_book_hears_no_places_when_the_list_has_not_every_chapter_once() {
    let hears = |mut s: AppState| {
        reread(&mut s, None, Some(vec![1]));
        sent(&s, "book.reread").get("numbers").cloned()
    };
    let gone = [TEXTS[0], "Undone.", TEXTS[2]];
    assert_eq!(hears(old_book(gone, ["done", "done", "waiting"])), None);
    let mut twice = old_book(TEXTS, ["done", "done", "waiting"]);
    let chapters = &mut twice.book.draft.as_mut().unwrap().chapters;
    let same = chapters[4].clone();
    chapters.insert(0, same);
    assert_eq!(hears(twice), None);
}

/// The app with this document, of which the book has the chapters `read`, in that order. "X" is a text of its own.
fn document(list: &[&str], read: &[&str]) -> AppState {
    let words = |name: &&str| json!(format!("One of {name}.\n\nTwo of {name}.\n\nThree of {name}."));
    let mut s = app();
    let d = s.book.draft.as_mut().unwrap();
    let one = d.chapters[0].clone();
    let chapter = |name: &&str| {
        let mut c = serde_json::to_value(&one).unwrap();
        (c["title"], c["text"], c["include"]) = (json!(name), words(name), json!(false));
        serde_json::from_value(c).unwrap()
    };
    d.chapters = list.iter().map(chapter).collect();
    d.book_id = Some(BOOK.into());
    link_book(&mut s);
    let row = |(at, name)| json!({ "index": at, "title": name, "status": "done", "text": words(name) });
    let rows: Vec<Value> = read.iter().enumerate().map(row).collect();
    answer(&mut s, "book.get", Ok(json!({ "id": BOOK, "status": "paused", "chapter_list": rows })));
    s
}

#[test]
fn a_book_hears_where_its_chapters_are_in_the_list_of_now() {
    type Case = (&'static str, &'static [&'static str], &'static [&'static str], fn(&mut AppState), Value);
    fn auto(s: &mut AppState, at: usize) {
        let d = s.book.draft.as_mut().unwrap();
        let before = d.chapters.clone();
        let whole = before[at].clone();
        d.chapters = vec![whole];
        split(s, 0);
        let d = s.book.draft.as_mut().unwrap();
        let mut parts = before.clone();
        parts.splice(at..=at, std::mem::replace(&mut d.chapters, before));
        d.auto = Some(("breaks".into(), parts));
        auto_split(s);
    }
    let cases: [Case; 18] = [
        ("the list is as it was", &["1", "2", "3"], &["3", "1"], |_| {}, json!([3, 1])),
        ("renames 3", &["1", "2", "3"], &["1", "3"], |s| d(s).chapters[2].title = "New".into(), json!([1, 3])),
        ("splits 3", &["1", "2", "3"], &["1", "3"], |s| split(s, 2), json!([1, 3])),
        ("splits 1 and 3", &["1", "2", "3"], &["1", "3"], |s| (split(s, 2), split(s, 0)).1, json!([1, 4])),
        ("splits 1 twice", &["1", "2"], &["1", "2"], |s| (split(s, 0), split(s, 0)).1, json!([1, 4])),
        ("splits 1 automatically", &["1", "2"], &["1", "2"], |s| auto(s, 0), json!([1, 3])),
        ("undoes the split", &["1", "2"], &["1", "2"], |s| (auto(s, 0), undo_split(s)).1, json!([1, 2])),
        (
            "splits 1, removes the first part",
            &["1", "2"],
            &["1", "2"],
            |s| (split(s, 0), remove_chapter(s, 0)).1,
            json!([1, 2]),
        ),
        ("joins 1 and 2", &["1", "2", "3"], &["1", "3"], |s| merge_next(s, 0), json!([1, 2])),
        ("joins 2 and 3, both read", &["1", "2", "3"], &["2", "3"], |s| merge_next(s, 1), json!([2, 2])),
        ("removes 3", &["1", "2", "3"], &["1", "3"], |s| remove_chapter(s, 2), json!([1, null])),
        ("removes 1", &["1", "2", "3"], &["1", "3"], |s| remove_chapter(s, 0), json!([null, 2])),
        (
            "removes 2 and the unread 1",
            &["1", "2", "3"],
            &["2"],
            |s| (remove_chapter(s, 1), remove_chapter(s, 0)).1,
            json!([null]),
        ),
        ("removes all that is read", &["1", "2"], &["1"], |s| remove_chapter(s, 0), json!([null])),
        ("has two of one text", &["1", "X", "2", "X", "3"], &["1", "X", "X", "3"], |_| {}, json!([1, 2, 4, 5])),
        ("has two of one text, one read", &["1", "X", "2", "X"], &["1", "X"], |_| {}, json!([1, null])),
        ("splits one of two of one text", &["1", "X", "2", "X"], &["1", "X", "X"], |s| split(s, 1), json!([1, 2, 5])),
        (
            "has a short chapter in a removed one",
            &["of", "2", "3"],
            &["2", "3"],
            |s| {
                d(s).chapters[0].text = "of".into();
                remove_chapter(s, 1);
            },
            json!([null, 2]),
        ),
    ];
    let mut wrong = Vec::new();
    for (what, list, read, edit, places) in cases {
        let mut s = document(list, read);
        edit(&mut s);
        d(&mut s).chapters.push(document(&["new"], &[]).book.draft.unwrap().chapters.remove(0));
        d(&mut s).chapters.last_mut().unwrap().include = true;
        let again = places.as_array().is_some_and(|all| all.iter().all(|place| !place.is_null()));
        let again = if again { places.clone() } else { Value::Null };
        read_book(&mut s);
        let add = sent(&s, "book.add");
        let last = json!(d(&mut s).chapters.len());
        if add["numbers"] != places || add["total"] != last || add["chapters"][0]["number"] != last {
            wrong.push(format!("{what}: {} is not {places}", add["numbers"]));
        }
        for press in ["resume", "reread"] {
            let mut s = document(list, read);
            edit(&mut s);
            if press == "resume" {
                crate::ui::book::resume(&mut s)
            } else {
                reread(&mut s, None, Some(vec![0]))
            }
            let numbers = sent(&s, &format!("book.{press}"))["numbers"].clone();
            if numbers != again {
                wrong.push(format!("{what}, {press}: {numbers} is not {again}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn d(s: &mut AppState) -> &mut Draft {
    s.book.draft.as_mut().unwrap()
}

#[test]
fn an_empty_chapter_that_the_engine_drops_moves_no_other() {
    let mut s = app();
    let chapters = &mut s.book.draft.as_mut().unwrap().chapters;
    chapters.iter_mut().enumerate().for_each(|(i, c)| c.include = i < 3);
    chapters[1].text = " ".into();
    read_book(&mut s);
    begun(&mut s, BOOK);
    assert_eq!(linked(&s).unwrap().chapter_list.len(), 2);
    event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused", "chapters": 2 }));
    s.book.draft.as_mut().unwrap().chapters[3].include = true;
    s.book.draft.as_mut().unwrap().chapters[1].include = false;
    read_book(&mut s);
    assert_eq!(sent(&s, "book.add")["numbers"], json!([1, 3]));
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

pub(in crate::ui::book) fn screen(s: AppState) -> (Vec<rune::runtime::ElementInfo>, rune::runtime::Runtime<AppState>) {
    screen_of(s, (1320.0, 1200.0))
}

fn screen_of(s: AppState, size: (f32, f32)) -> (Vec<rune::runtime::ElementInfo>, rune::runtime::Runtime<AppState>) {
    let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let env = rune::runtime::Env::new(true, 1.0);
    let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, size, env, text);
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

pub(in crate::ui::book) fn summary_json(id: &str, status: &str) -> Value {
    json!({ "id": id, "title": "Moby", "status": status, "chapters": 8, "chapters_done": 2, "audio_s": 700.0,
        "elapsed_s": 90.0, "language": "en", "source": "/b/Moby.epub" })
}

/// Moby is paused, on the Book screen and the only item; the engine is free.
fn paused() -> AppState {
    let mut s = app();
    read_book(&mut s);
    begun(&mut s, BOOK);
    event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused", "chapters": 8, "percent": 1.0 }));
    s.book.recent = vec![serde_json::from_value(summary_json(BOOK, "paused")).unwrap()];
    s.shell.asked = Some(Vec::new());
    s
}

fn wait_behind_a_text(s: &mut AppState) {
    let id = s.queue.add(text("a"), 9.0);
    s.queue.make_next(id);
    s.queue.started(id);
}

fn text_ended(s: &mut AppState) {
    let id = s.queue.running().unwrap();
    s.queue.stopped(id);
    queue::pump(s);
}

#[test]
fn the_book_screen_calls_a_paused_book_paused() {
    let keys = |s: AppState| -> Vec<String> { screen(s).0.into_iter().filter_map(|e| e.key).collect() };
    for busy in [false, true] {
        let mut s = paused();
        if busy {
            wait_behind_a_text(&mut s);
        }
        let entry = book_entries(&s).into_iter().find(|e| e.current).unwrap();
        assert_eq!(entry.word, t("book.status_paused"));
        let (all, mut rt) = screen(s);
        let bar = all.iter().position(|e| e.key.as_deref() == Some("book-bar")).unwrap();
        let said: Vec<&str> = all[bar..].iter().filter_map(|e| e.text.as_deref()).collect();
        assert_eq!(said[0], t("book.status_paused"));
        assert!(said.contains(&t("book.resume").as_str()) && said.contains(&t("book.cancel").as_str()), "{said:?}");
        assert_eq!(said.contains(&t("queue.resume_in_line").as_str()), busy, "{said:?}");
        assert!(!all.iter().any(|e| e.key.as_deref() == Some("book-start")));
        rt.click("book-resume");
        rt.frame(0.1);
        let status = if busy { Status::Waiting } else { Status::Running };
        assert_eq!(states(&rt.state).iter().find(|i| i.0 == "Moby").unwrap().1, status);
        assert_eq!(asked(&rt.state).contains(&"book.resume"), !busy);
    }
    let mut s = paused();
    s.book.project.as_mut().unwrap().interrupted = true;
    assert_eq!(draft_status(&s).0, t("book.status_interrupted"));
    let mut s = paused();
    stop(&mut s, "cancel");
    assert!(!keys(s).iter().any(|k| k == "book-resume"), "a cancelled book is not paused");
}

/// The engine is stopped, and the draft of a book it read a part of is opened.
fn opened_without_the_engine() -> AppState {
    let mut s = paused();
    s.shell.asked = None;
    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    draft(&mut s, "/b/Emma.epub");
    s.book.draft.as_mut().unwrap().book_id = Some("emma-1".into());
    s.shell.asked = None;
    link_book(&mut s);
    s.shell.asked = Some(Vec::new());
    s
}

#[test]
fn a_book_opened_while_the_engine_was_down_is_asked_for_once_it_runs() {
    let mut s = opened_without_the_engine();
    on_engine(&mut s, &EngineMsg::Ready(Default::default()));
    settle(&mut s);
    assert_eq!(sent(&s, "book.get")["id"], "emma-1");
    read_book(&mut s);
    assert!(!asked(&s).contains(&"book.start"), "its chapters are not known yet");
}

#[test]
fn a_new_book_from_a_draft_whose_old_book_cannot_be_read_is_followed() {
    let mut s = opened_without_the_engine();
    let old = NewBook {
        step: Step::Resume,
        id: Some("emma-1".into()),
        source: Some("/b/Emma.epub".into()),
        title: "Old Emma".into(),
        voice_id: String::new(),
        voice: String::new(),
        lang: "en".into(),
        preset: String::new(),
        params: json!({ "id": "emma-1" }),
        chapters: None,
        audio_s: 0.0,
        awaits: Default::default(),
        numbers: Vec::new(),
    };
    let old = s.queue.put_book(old, 5.0);
    s.queue.book_begun(old, "emma-1");
    s.queue.book_paused(old, false);
    link_book(&mut s);
    answer(&mut s, "book.get", Err(EngineError::new("internal", "The file is damaged.")));
    read_book(&mut s);
    assert!(starting(&s));
    begun(&mut s, "emma-2");
    assert_eq!(linked(&s).map(|b| (b.id.as_str(), b.status.as_str())), Some(("emma-2", "running")));
    assert!(reading_locked(&s));
    assert_eq!(s.queue.get(old).map(|i| i.status), Some(Status::Paused), "the old book keeps its item");
}

#[test]
fn a_paused_book_resumed_by_another_program_runs_in_its_row() {
    let mut s = paused();
    event(&mut s, "book.progress", reads(BOOK));
    let item = s.queue.items[0].clone();
    assert_eq!((item.status, can_stop(&s, &item)), (Status::Running, true));
    assert_eq!(state(&s, &item).0, tf("book.chapter_of_pct", &[("k", &1), ("total", &8), ("pct", &"1")]));
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 3000.0, "elapsed_s": 900.0 }));
    assert_eq!((states(&s), s.queue.items[0].duration_s), (vec![("Moby", Status::Done)], 3000.0));
}

#[test]
fn a_book_another_program_started_gets_a_row() {
    let mut s = app();
    event(&mut s, "book.progress", reads("api-1"));
    event(&mut s, "book.progress", reads("api-1"));
    let lists = s.shell.asked.iter().flatten().filter(|(m, _)| m == "book.list").count();
    assert_eq!((states(&s), lists), (vec![], 1), "its name is asked for, once");
    let mut book = summary_json("api-1", "running");
    book["source"] = Value::Null;
    answer(&mut s, "book.list", Ok(json!({ "books": [book] })));
    assert_eq!(states(&s), [("Moby", Status::Running)]);
    event(&mut s, "book.progress", reads("api-1"));
    assert!(can_stop(&s, &s.queue.items[0]) && fraction(&s, &s.queue.items[0]).is_some());
    draft(&mut s, "/b/Dick.epub");
    read_book(&mut s);
    assert_eq!(states(&s), [("Moby", Status::Running), ("Dick", Status::Waiting)]);
    event(&mut s, "book.done", json!({ "id": "api-1", "audio_s": 60.0 }));
    assert_eq!(states(&s), [("Moby", Status::Done), ("Dick", Status::Running)]);
}

#[test]
fn the_progress_of_a_book_of_the_app_makes_no_second_row() {
    let mut s = app();
    read_book(&mut s);
    event(&mut s, "book.progress", reads(BOOK));
    begun(&mut s, BOOK);
    event(&mut s, "book.progress", reads(BOOK));
    assert_eq!(states(&s), [("Moby", Status::Running)]);
}

#[test]
fn resume_of_a_finished_book_ends_as_done() {
    for (status, now) in [("done", Status::Done), ("paused", Status::Failed)] {
        let mut s = paused();
        let id = s.queue.items[0].id;
        s.queue.go_on(id);
        queue::pump(&mut s);
        answer(&mut s, "book.resume", Err(EngineError::new("bad_request", "This book is finished.")));
        assert_eq!(s.queue.items[0].status, Status::Running, "the engine is asked what became of it");
        answer(&mut s, "book.get", Ok(summary_json(BOOK, status)));
        let item = &s.queue.items[0];
        assert_eq!(item.status, now, "{status}");
        assert_eq!(item.error.is_some(), status == "paused");
        if status == "done" {
            assert_eq!((item.duration_s, item.elapsed_s), (700.0, Some(90.0)));
            assert!(toasts(&s).iter().all(|said| !said.contains("finished")), "{:?}", toasts(&s));
        }
    }
}

/// Every chapter of Moby is read, one more is ticked and waits behind a text.
fn more_chapters_wait() -> AppState {
    let mut s = paused();
    let b = s.book.project.as_mut().unwrap();
    (b.status, b.chapters_done) = ("done".into(), b.chapters);
    (b.totals.audio_s, b.totals.est_audio_s) = (3000.0, Some(3000.0));
    b.chapter_list.iter_mut().for_each(|c| c.status = "done".into());
    let id = s.queue.items[0].id;
    s.queue.book_done(id, 3000.0, 900.0);
    wait_behind_a_text(&mut s);
    s.book.draft.as_mut().unwrap().chapters[0].include = true;
    read_book(&mut s);
    s
}

#[test]
fn a_finished_book_with_more_to_read_has_time_left() {
    let s = more_chapters_wait();
    let item = of_draft(&s).unwrap();
    assert_eq!(item.status, Status::Waiting);
    let one = s.book.draft.as_ref().unwrap().chapters[0].est_s;
    assert!((left_s(&s, item) - one).abs() < 0.1, "{} of {one}", left_s(&s, item));
}

#[test]
fn another_program_that_reads_the_book_does_not_take_its_new_chapters_away() {
    let mut s = more_chapters_wait();
    let id = s.queue.running().unwrap();
    s.queue.set_paused(true);
    s.queue.stopped(id);
    event(&mut s, "book.progress", reads(BOOK));
    let item = of_draft(&s).unwrap();
    assert!(item.status == Status::Waiting && s.queue.chapters(item).is_some());
}

#[test]
fn only_a_book_that_has_the_chapters_goes_on_after_a_second_try() {
    let refused = |reason: Option<&str>| {
        let mut e = EngineError::new("bad_request", "Not now.");
        e.reason = reason.map(str::to_owned);
        Err(e)
    };
    let second_try = || {
        let mut s = more_chapters_wait();
        text_ended(&mut s);
        let id = of_draft(&s).unwrap().id;
        s.queue.cut_off(id, "The engine stopped.".into());
        s.book.add_req = None;
        queue::pump(&mut s);
        assert_eq!(of_draft(&s).unwrap().starts, 2);
        s
    };
    let failed = |s: &AppState| {
        let item = of_draft(s).unwrap();
        assert_eq!((item.status, item.book.as_ref().unwrap().begun), (Status::Failed, false));
        assert!(s.queue.chapters(item).is_some(), "the chapters can be tried again");
    };
    let mut s = second_try();
    answer(&mut s, "book.add", refused(Some("personal_voice")));
    failed(&s);
    let list = |text: &str| {
        let mut b = summary_json(BOOK, "paused");
        b["chapter_list"] = json!([{ "index": 0, "title": "One", "status": "waiting", "text": text }]);
        Ok(b)
    };
    let mut s = second_try();
    answer(&mut s, "book.add", refused(None));
    answer(&mut s, "book.get", list("Something else."));
    failed(&s);
    let mut s = second_try();
    answer(&mut s, "book.add", refused(None));
    answer(&mut s, "book.get", list("/b/Moby.epub, chapter 0."));
    assert_eq!(sent(&s, "book.resume"), json!({ "id": BOOK }));
    assert!(of_draft(&s).unwrap().book.as_ref().unwrap().begun);
}

#[test]
fn the_output_boxes_change_a_book_being_read_and_not_one_that_waits() {
    let mut s = paused();
    wait_behind_a_text(&mut s);
    let id = of_draft(&s).unwrap().id;
    s.queue.go_on(id);
    send_settings(&mut s);
    assert!(!asked(&s).contains(&"book.settings"));
    text_ended(&mut s);
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
    send_settings(&mut s);
    assert!(asked(&s).contains(&"book.settings"));
}

#[test]
fn only_a_new_book_stops_the_player() {
    let plays = |s: &mut AppState| {
        let (source, status) = (playbar::Source::Speak, playbar::Status::Playing);
        playbar::scene_now(s, "/o/01.wav", "One", "One", source, status, 1.0, 60.0);
    };
    let playing = |s: &AppState| s.playbar.now.as_ref().is_some_and(|n| n.status == playbar::Status::Playing);
    let mut s = app();
    plays(&mut s);
    read_book(&mut s);
    assert!(!playing(&s));
    let mut s = paused();
    plays(&mut s);
    read_book(&mut s);
    assert!(asked(&s).contains(&"book.resume") && playing(&s));
}

#[test]
fn a_chapter_read_again_waits_its_turn_and_is_read_into_its_book() {
    let mut s = more_chapters_wait();
    let id = of_draft(&s).unwrap().id;
    s.queue.remove(id);
    reread(&mut s, None, Some(vec![2]));
    let item = s.queue.items.last().unwrap();
    assert_eq!((item.status, item.book.as_ref().unwrap().step), (Status::Waiting, Step::Reread));
    text_ended(&mut s);
    let params = sent(&s, "book.reread");
    assert_eq!((&params["id"], &params["chapters"]), (&json!(BOOK), &json!([2])));
    let mut b = summary_json(BOOK, "paused");
    b["chapter_list"] = json!([]);
    answer(&mut s, "book.reread", Ok(b));
    assert_eq!(sent(&s, "book.resume"), json!({ "id": BOOK }));
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
    event(&mut s, "book.done", json!({ "id": BOOK, "audio_s": 3100.0 }));
    let item = of_draft(&s).unwrap();
    assert_eq!((item.status, item.duration_s), (Status::Done, 3100.0));
}

pub(in crate::ui::book) fn voice(s: &mut AppState, id: &str, name: &str) {
    s.shell.voices.push(VoiceInfo { id: id.into(), name: name.into(), ..Default::default() });
}

/// Moby, read by Anna as the active voice, is paused and open on the Book screen; Boris is there too.
fn paused_by_anna() -> AppState {
    let mut s = app();
    voice(&mut s, "anna", "Anna");
    voice(&mut s, "boris", "Boris");
    s.shell.active_voice = Some("anna".into());
    read_book(&mut s);
    begun(&mut s, BOOK);
    event(&mut s, "book.progress", reads(BOOK));
    let summary = json!({ "id": BOOK, "status": "paused", "chapters": 8, "audio_s": 30.0, "voice_id": "anna" });
    event(&mut s, "book.paused", summary);
    s.shell.asked = Some(Vec::new());
    s
}

fn says(voices: &[&str]) -> String {
    let key = if voices.len() == 1 { "book.other_voice" } else { "book.other_voices" };
    tf(key, &[("voice", &voices.join(", "))])
}

/// The texts of the Book screen's bar and of the book's row, and the app after a press of the named Resume.
fn both(mut s: AppState, press: Option<Screen>) -> (Vec<String>, String, AppState) {
    let id = s.queue.of_book(Some(BOOK), None).unwrap().id;
    let drawn = |s: AppState, on: Screen, button: &str| {
        let (all, mut rt) = screen(AppState { screen: on, ..s });
        if press == Some(on) {
            rt.click(button);
            rt.frame(0.1);
        }
        (all, rt.state)
    };
    s.book.shown = true;
    let (all, s) = drawn(s, Screen::Speak, "book-resume");
    let bar = all.iter().position(|e| e.key.as_deref() == Some("book-bar")).unwrap();
    let said = all[bar..].iter().filter_map(|e| e.text.clone()).collect();
    let (all, s) = drawn(s, Screen::Queue, &format!("queue-book-resume-{id}"));
    let row = format!("queue-book-{id}");
    let caption = all.iter().find(|e| e.key.as_deref() == Some(&row)).and_then(|e| e.text.clone()).unwrap_or_default();
    (said, caption, s)
}

fn made_by_resume(s: &AppState) -> Vec<(String, Value)> {
    s.shell.asked.iter().flatten().filter(|(m, _)| m.starts_with("book.") && m != "book.list").cloned().collect()
}

#[test]
fn both_resume_buttons_send_what_the_book_screen_shows() {
    type Change = fn(&mut AppState);
    let changes: [(Change, &str, &str); 4] = [
        (|_| (), "book.resume", "anna"),
        (|s| s.shell.active_voice = Some("boris".into()), "book.resume", "boris"),
        (|s| set_role_voice(s, Role::Narrator, "boris"), "book.resume", "boris"),
        (|s| s.book.draft.as_mut().unwrap().chapters[0].include = true, "book.add", "anna"),
    ];
    for (n, (change, method, voice)) in changes.into_iter().enumerate() {
        let after = |press| {
            let mut s = paused_by_anna();
            s.book.m4b = !s.book.m4b;
            change(&mut s);
            both(s, Some(press)).2
        };
        let (book, row) = (made_by_resume(&after(Screen::Speak)), made_by_resume(&after(Screen::Queue)));
        assert_eq!(book.len(), 1, "{n}: {book:?}");
        assert_eq!((book[0].0.as_str(), &book[0].1["voice_id"]), (method, &json!(voice)), "{n}");
        assert_eq!(book, row, "{n}");
    }
}

#[test]
fn resume_is_off_in_both_places_when_every_ticked_chapter_is_read() {
    let mut s = paused_by_anna();
    s.book.project.as_mut().unwrap().chapter_list.iter_mut().skip(1).for_each(|c| c.status = "done".into());
    let unread = &s.book.project.as_ref().unwrap().chapter_list[0].title;
    let at = s.book.draft.as_ref().unwrap().chapters.iter().position(|c| c.title == *unread).unwrap();
    s.book.draft.as_mut().unwrap().chapters[at].include = false;
    let (said, _, s) = both(s, Some(Screen::Queue));
    assert!(said.contains(&t("book.all_ticked_read")), "{said:?}");
    assert_eq!((made_by_resume(&s), states(&s)), (vec![], vec![("Moby", Status::Paused)]));
}

#[test]
fn a_book_not_open_on_the_book_screen_goes_on_as_it_was_from_its_row() {
    let mut s = paused_by_anna();
    draft(&mut s, "/b/Dick.epub");
    s.shell.asked = Some(Vec::new());
    s.shell.active_voice = Some("boris".into());
    let (_, caption, s) = both(s, Some(Screen::Queue));
    assert_eq!(made_by_resume(&s), [("book.resume".to_owned(), json!({ "id": BOOK }))]);
    assert!(!caption.contains("Boris"), "{caption}");
}

#[test]
fn another_voice_is_named_before_resume_and_only_then() {
    let notice = says(&["Boris"]);
    let named = |change: fn(&mut AppState)| {
        let mut s = paused_by_anna();
        change(&mut s);
        let (said, caption, _) = both(s, None);
        assert!(said.contains(&t("book.hint_linked")), "{said:?}");
        assert_eq!(said.contains(&notice), caption.contains(&notice), "{said:?} {caption}");
        said.contains(&notice)
    };
    assert!(!named(|_| ()));
    assert!(named(|s| s.shell.active_voice = Some("boris".into())));
    assert!(named(|s| set_role_voice(s, Role::Narrator, "boris")));
    assert!(!named(|s| {
        s.shell.active_voice = Some("boris".into());
        set_role_voice(s, Role::Narrator, "anna");
    }));
    assert!(!named(|s| set_role_voice(s, Role::Men, "boris")), "only one voice reads");
    assert!(
        !named(|s| {
            s.shell.active_voice = Some("boris".into());
            let b = s.book.project.as_mut().unwrap();
            b.totals.audio_s = 0.0;
            b.chapter_list.iter_mut().for_each(|c| c.segment = 0);
        }),
        "nothing is read yet"
    );
    assert!(
        named(|s| {
            s.shell.active_voice = Some("boris".into());
            wait_behind_a_text(s);
        }),
        "also when it goes on later"
    );
}

#[test]
fn a_character_with_another_voice_is_named() {
    let mut s = paused_by_anna();
    (s.book.voices, s.book.second) = (2, Role::Men);
    set_role_voice(&mut s, Role::Men, "boris");
    assert_eq!(other_voice(&s), Some(says(&["Boris"])));
    let voices = [("men".to_owned(), Some("boris".to_owned())), ("women".to_owned(), None)];
    s.book.project.as_mut().unwrap().voices = Some(voices.into_iter().collect());
    assert_eq!(other_voice(&s), None);
}

#[test]
fn a_book_that_went_on_with_another_voice_has_that_voice() {
    for stops in [false, true] {
        let mut s = paused_by_anna();
        set_role_voice(&mut s, Role::Narrator, "boris");
        read_book(&mut s);
        answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
        if stops {
            on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
        } else {
            event(&mut s, "book.paused", json!({ "id": BOOK, "status": "paused", "voice_id": "boris" }));
        }
        assert_eq!(other_voice(&s), None);
        set_role_voice(&mut s, Role::Narrator, "anna");
        assert!(other_voice(&s).unwrap().contains("Anna"));
    }
}

#[test]
fn a_resume_that_waits_keeps_the_choices_it_was_pressed_with() {
    for press in [Screen::Speak, Screen::Queue] {
        let mut s = paused_by_anna();
        wait_behind_a_text(&mut s);
        set_role_voice(&mut s, Role::Narrator, "boris");
        let mut s = both(s, Some(press)).2;
        assert_eq!((of_draft(&s).unwrap().status, made_by_resume(&s)), (Status::Waiting, vec![]));
        assert!(toasts(&s).contains(&tf("queue.added", &[("n", &1)]).as_str()), "{:?}", toasts(&s));
        set_role_voice(&mut s, Role::Narrator, "anna");
        s.book.m4b = !s.book.m4b;
        let m4b = !s.book.m4b;
        text_ended(&mut s);
        let params = sent(&s, "book.resume");
        assert_eq!((&params["voice_id"], &params["m4b"]), (&json!("boris"), &json!(m4b)));
    }
}

/// `book.start` with the `ref` of a finished book, as `test_start_with_the_ref_of_a_finished_book_starts_nothing` of
/// the engine has it.
#[test]
fn a_start_whose_book_was_read_to_its_end_meanwhile_is_done() {
    let mut s = app();
    read_book(&mut s);
    let finished = json!({
        "id": BOOK, "folder": "/o", "chapters": 8, "words": 900, "ref": "1-1000", "licence": null, "existing": true,
        "job": null, "status": "done",
    });
    answer(&mut s, "book.start", Ok(finished));
    let mut book = summary_json(BOOK, "done");
    let chapters = s.book.draft.as_ref().unwrap().chapters.iter().filter(|c| c.include);
    let rows = chapters.enumerate().map(|(i, c)| json!({ "index": i, "status": "done", "text": c.text }));
    book["chapter_list"] = rows.collect();
    answer(&mut s, "book.get", Ok(book));
    let item = &s.queue.items[0];
    assert_eq!((item.status, item.duration_s, item.elapsed_s), (Status::Done, 700.0, Some(90.0)));
    assert_eq!(linked(&s).map(|b| b.status.as_str()), Some("done"));
    assert!(new_chapters(&s).is_empty(), "the draft knows its chapters are read");
    assert!(!s.book.running() && toasts(&s).is_empty(), "{:?}", toasts(&s));
}

type Voices = Option<std::collections::BTreeMap<String, Option<String>>>;

fn characters(men: Option<&str>, women: Option<&str>) -> Voices {
    let of = |role: &str, id: Option<&str>| (role.to_owned(), id.map(str::to_owned));
    Some([of("men", men), of("women", women)].into_iter().collect())
}

/// Anna's paused book with these character voices; Clara and Dora are there too.
fn paused_with(voices: Voices) -> AppState {
    let mut s = paused_by_anna();
    voice(&mut s, "clara", "Clara");
    voice(&mut s, "dora", "Dora");
    s.book.project.as_mut().unwrap().voices = voices;
    s
}

#[test]
fn every_reader_that_resume_changes_is_named() {
    type Change = fn(&mut AppState);
    let both_roles = || characters(Some("boris"), Some("clara"));
    fn cast(s: &mut AppState, count: u8, second: Role) {
        (s.book.voices, s.book.second) = (count, second);
        set_role_voice(s, Role::Men, "boris");
        set_role_voice(s, Role::Women, "clara");
    }
    let cases: Vec<(&str, Voices, Change, &[&str])> = vec![
        ("all the same", both_roles(), |s| cast(s, 3, Role::Men), &[]),
        ("men dropped", both_roles(), |s| cast(s, 2, Role::Women), &["Anna"]),
        ("women dropped", both_roles(), |s| cast(s, 2, Role::Men), &["Anna"]),
        ("from men to women", characters(Some("boris"), None), |s| cast(s, 2, Role::Women), &["Anna", "Clara"]),
        (
            "app-wide settings only",
            characters(Some("boris"), None),
            |s| {
                (s.book.voices, s.book.second) = (2, Role::Women);
            },
            &["Anna"],
        ),
        (
            "app-wide settings and voice",
            characters(Some("boris"), None),
            |s| {
                (s.book.voices, s.book.second) = (2, Role::Women);
                s.shell.active_voice = Some("dora".into());
            },
            &["Dora"],
        ),
        ("one voice keeps the characters", both_roles(), |s| s.book.voices = 1, &[]),
        (
            "one voice, another narrator",
            both_roles(),
            |s| {
                s.book.voices = 1;
                set_role_voice(s, Role::Narrator, "dora");
            },
            &["Dora"],
        ),
        (
            "all three",
            both_roles(),
            |s| {
                cast(s, 3, Role::Men);
                set_role_voice(s, Role::Narrator, "clara");
                set_role_voice(s, Role::Men, "dora");
                set_role_voice(s, Role::Women, "boris");
            },
            &["Clara", "Dora", "Boris"],
        ),
        ("the first characters", None, |s| cast(s, 3, Role::Men), &["Boris", "Clara"]),
    ];
    for (name, voices, change, names) in cases {
        let mut s = paused_with(voices);
        change(&mut s);
        let (said, caption, _) = both(s, None);
        let wanted = (!names.is_empty()).then(|| says(names));
        let start = says(&["|"]).split('|').next().unwrap().to_owned();
        let starts = says(&["|", ""]).split('|').next().unwrap().to_owned();
        let notice = said.iter().find(|line| line.starts_with(&start) || line.starts_with(&starts));
        assert_eq!(notice, wanted.as_ref(), "{name}");
        assert_eq!(caption.contains(&start) || caption.contains(&starts), wanted.is_some(), "{name}: {caption}");
        assert!(wanted.is_none_or(|w| caption.contains(&w)), "{name}: {caption}");
    }
}

#[test]
fn a_book_stopped_while_its_m4b_is_made_is_finished_by_both_buttons() {
    for press in [Screen::Speak, Screen::Queue] {
        let mut s = paused_by_anna();
        for c in &mut s.book.project.as_mut().unwrap().chapter_list {
            c.status = "done".into();
        }
        s.shell.active_voice = Some("boris".into());
        let (said, _, s) = both(s, Some(press));
        assert!(!said.contains(&t("book.all_ticked_read")) && !said.contains(&says(&["Boris"])), "{said:?}");
        let sent = sent(&s, "book.resume");
        assert_eq!((&sent["id"], &sent["m4b"]), (&json!(BOOK), &json!(s.book.m4b)));
        assert!(sent.get("voice_id").is_none(), "nothing is read, so the book keeps its voice: {sent}");
    }
}

#[test]
fn resume_sends_no_voice_that_commercial_mode_does_not_allow() {
    for press in [Screen::Speak, Screen::Queue] {
        let mut s = paused_by_anna();
        crate::ui::licence::demo(&mut s, true, true);
        s.shell.voices.iter_mut().for_each(|v| v.not_commercial = v.id == "boris");
        s.book.project.as_mut().unwrap().licence = Some("MVX-0000001".into());
        s.shell.asked = Some(Vec::new());
        assert_eq!(read_blocker(&s), None);
        s.shell.active_voice = Some("boris".into());
        let (said, caption, s) = both(s, Some(press));
        assert!(said.contains(&t("licence.choose_voice")), "{said:?}");
        assert!(caption.contains(&t("licence.choose_voice")), "{caption}");
        assert_eq!((made_by_resume(&s), states(&s)), (vec![], vec![("Moby", Status::Paused)]));
    }
}

#[test]
fn a_paused_row_says_why_resume_is_off_and_can_leave() {
    type Off = fn(&mut AppState);
    let offs: [(Off, String, &str); 3] = [
        (
            |s| s.book.draft.as_mut().unwrap().chapters.iter_mut().for_each(|c| c.include = false),
            t("book.all_ticked_read"),
            "queue-book-cancel",
        ),
        (|s| s.book.link_req = Some(99), t("modules.busy_opening"), "queue-book-cancel"),
        (|s| s.shell.engine = EngineStatus::Starting { since: 0.0 }, t("book.wait_engine"), "queue-remove"),
    ];
    for (off, why, leave) in offs {
        let mut s = paused_by_anna();
        off(&mut s);
        let id = s.queue.items[0].id;
        s.screen = Screen::Queue;
        let (all, mut rt) = screen(s);
        let row = format!("queue-book-{id}");
        let caption = all.iter().find(|e| e.key.as_deref() == Some(&row)).and_then(|e| e.text.clone()).unwrap();
        assert!(caption.contains(&why), "{caption}");
        rt.click(&format!("{leave}-{id}"));
        rt.frame(0.1);
        assert!(!states(&rt.state).contains(&("Moby", Status::Paused)), "{why}: {:?}", states(&rt.state));
    }
}

#[test]
fn a_resume_keeps_the_character_voices_that_the_engine_keeps() {
    let mut s = paused_with(characters(Some("boris"), Some("clara")));
    s.book.voices = 1;
    read_book(&mut s);
    assert!(sent(&s, "book.resume").get("voices").is_none());
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
    assert_eq!(linked(&s).unwrap().voices, characters(Some("boris"), Some("clara")));

    let mut s = paused_with(characters(Some("boris"), None));
    (s.book.voices, s.book.second) = (2, Role::Women);
    set_role_voice(&mut s, Role::Women, "clara");
    read_book(&mut s);
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-9" })));
    assert_eq!(linked(&s).unwrap().voices, characters(None, Some("clara")));
}

#[test]
fn a_cancelled_book_with_chapters_read_names_another_voice_too() {
    let bar = |read: u32, active: &str| {
        let mut s = paused_by_anna();
        let b = s.book.project.as_mut().unwrap();
        b.chapters_done = read;
        b.chapter_list[0].status = if read > 0 { "done" } else { "partial" }.into();
        stop_book(&mut s, BOOK, "cancel");
        s.shell.active_voice = Some(active.into());
        s.screen = Screen::Speak;
        s.book.shown = true;
        let (all, _) = screen(s);
        assert!(all.iter().any(|e| e.key.as_deref() == Some("book-start")));
        all.iter().any(|e| e.text.as_deref() == Some(&says(&["Boris"])))
    };
    assert!(bar(1, "boris"));
    assert!(!bar(1, "anna"));
    assert!(!bar(0, "boris"), "it starts from nothing");
}

#[test]
fn a_book_started_with_character_voices_has_them_when_it_is_cancelled() {
    let mut s = app();
    read_book(&mut s);
    let id = s.queue.items[0].id;
    let item = s.queue.items.iter_mut().find(|i| i.id == id).unwrap();
    item.params["voices"] = json!({ "men": "boris" });
    begun(&mut s, BOOK);
    assert_eq!(linked(&s).unwrap().voices.as_ref().unwrap()["men"].as_deref(), Some("boris"));
}

#[test]
fn the_row_counts_the_computers_only_while_the_book_screen_does() {
    type Stage = fn(&mut BookState);
    let stages: [(Stage, bool); 5] = [
        (|_| {}, true),
        (|b| b.stopping = Some("pause"), false),
        (|b| b.memory_wait = Some(60.0), false),
        (|b| b.cast_stage = Some(5.0), false),
        (|b| b.m4b_making = true, false),
    ];
    for (n, (stage, counts)) in stages.into_iter().enumerate() {
        let mut s = AppState::default();
        receivers::scene_queue_books(&mut s);
        stage(&mut s.book);
        assert_eq!(computers(&s).is_some(), counts, "{n}");
        s.screen = Screen::Speak;
        let said = receivers::computers(&s).unwrap();
        let shown = screen(s).0.iter().any(|e| e.text.as_deref().is_some_and(|text| text.ends_with(&said)));
        assert_eq!(shown, counts, "{n}");
    }
}

/// Moby is read, but for its last two chapters, which are being read; it is open on the screen.
fn reads_moby() -> AppState {
    let mut s = paused();
    read_book(&mut s);
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-2" })));
    let rows = (0..4).map(|i| BookChapterRow {
        index: i,
        status: if i < 2 { "done" } else { "waiting" }.into(),
        audio_s: 60.0,
        ..Default::default()
    });
    s.book.project.as_mut().unwrap().chapter_list = rows.collect();
    assert_eq!(states(&s), [("Moby", Status::Running)]);
    s
}

fn again(s: &mut AppState, chapter: u32) {
    reread(s, None, Some(vec![chapter]));
}

fn done(s: &mut AppState) {
    event(s, "book.done", json!({ "id": BOOK, "audio_s": 60.0 }));
}

/// The engine takes a re-read and reads.
fn reread_begun(s: &mut AppState) {
    let mut b = summary_json(BOOK, "paused");
    b["chapter_list"] = json!([]);
    answer(s, "book.reread", Ok(b));
    answer(s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-3" })));
}

#[test]
fn a_chapter_is_read_again_after_the_reading_of_its_book_and_one_after_the_other() {
    let mut s = reads_moby();
    again(&mut s, 0);
    again(&mut s, 0);
    again(&mut s, 1);
    assert_eq!(states(&s)[1..], [("Moby", Status::Waiting), ("Moby", Status::Waiting)], "the same chapter once");
    assert!(!asked(&s).contains(&"book.reread"));
    done(&mut s);
    assert_eq!(
        states(&s).iter().map(|(_, status)| *status).collect::<Vec<_>>(),
        [Status::Done, Status::Running, Status::Waiting]
    );
    assert_eq!(sent(&s, "book.reread")["chapters"], json!([0]));
    reread_begun(&mut s);
    done(&mut s);
    assert_eq!(sent(&s, "book.reread")["chapters"], json!([1]));
    assert_eq!(asked(&s).iter().filter(|m| **m == "book.reread").count(), 2);
}

#[test]
fn all_chapters_read_again_cover_each_of_them() {
    let mut s = reads_moby();
    reread(&mut s, Some("pro".into()), None);
    again(&mut s, 1);
    reread(&mut s, Some("me".into()), None);
    assert_eq!(states(&s).len(), 2);
}

#[test]
fn a_reading_waits_for_the_chapter_that_is_read_again() {
    let mut s = reads_moby();
    done(&mut s);
    s.book.project.as_mut().unwrap().status = "done".into();
    again(&mut s, 0);
    reread_begun(&mut s);
    assert_eq!(states(&s).last(), Some(&("Moby", Status::Running)));
    let id = s.queue.running().unwrap();
    read_book(&mut s);
    assert_eq!((s.queue.running(), asked(&s).last()), (Some(id), Some(&"book.resume")), "nothing else is asked");
}

#[test]
fn a_pause_holds_the_chapters_to_read_again_until_the_book_goes_on() {
    let mut s = reads_moby();
    again(&mut s, 0);
    event(&mut s, "book.paused", summary_json(BOOK, "paused"));
    let of_book =
        |s: &AppState| s.queue.items.iter().filter(|i| i.book.is_some()).map(|i| i.status).collect::<Vec<_>>();
    assert_eq!(of_book(&s), [Status::Paused, Status::Paused]);
    let other = s.queue.add(text("b"), 9.0);
    assert_eq!(s.queue.first_waiting(), Some(other), "the queue goes on past both");
    s.queue.remove(other);
    read_book(&mut s);
    answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-3" })));
    assert_eq!(of_book(&s), [Status::Waiting, Status::Running], "the chapter comes after its book");
    assert!(!asked(&s).contains(&"book.reread"));
    done(&mut s);
    assert_eq!(sent(&s, "book.reread")["chapters"], json!([0]));
}

#[test]
fn cancel_ends_the_chapters_to_read_again_too() {
    let mut s = reads_moby();
    again(&mut s, 0);
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "x" }));
    assert!(states(&s).iter().all(|(_, status)| *status == Status::Stopped), "{:?}", states(&s));
    let mut s = reads_moby();
    again(&mut s, 0);
    event(&mut s, "book.paused", summary_json(BOOK, "paused"));
    stop(&mut s, "cancel");
    assert!(states(&s).iter().all(|(_, status)| *status == Status::Stopped), "{:?}", states(&s));
}

#[test]
fn a_restart_keeps_the_chapters_to_read_again_with_their_paused_book() {
    let folder = store::Folder::new("reread-back");
    let mut s = reads_moby();
    again(&mut s, 0);
    folder.write(&serde_json::to_string(&s.queue.file()).unwrap());
    let mut q = queue::QueueState::default();
    q.load(store::open(&folder.path(), "stopped").0.unwrap());
    let of =
        |q: &queue::QueueState| q.items.iter().map(|i| (i.status, i.book.as_ref().unwrap().step)).collect::<Vec<_>>();
    assert_eq!(of(&q), [(Status::Paused, Step::Resume), (Status::Paused, Step::Reread)]);
    let line: Value = serde_json::to_value(q.file()).unwrap();
    assert_eq!((&line["items"][1]["kind"], &line["items"][1]["method"]), (&json!("book_more"), &json!("book.reread")));
}

#[test]
fn a_chapter_shows_that_it_waits_and_the_screen_takes_it_back() {
    let mut s = reads_moby();
    let d = s.book.draft.as_ref().unwrap();
    s.book.book_texts = d.chapters.iter().map(|c| BookText { key: c.key(), text: c.text.clone() }).collect();
    let (seen, mut rt) = screen(s);
    let label = |all: &[rune::runtime::ElementInfo], key: &str| {
        let e = all.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key))?;
        e.label.clone().or(e.text.clone())
    };
    assert_eq!(label(&seen, "book-redo0"), Some(format!("{}\n{}", t("book.reread_chapter"), t("speak.add_to_queue"))));
    rt.click("book-redo0");
    let look = |rt: &mut rune::runtime::Runtime<AppState>| {
        rt.invalidate();
        rt.frame(0.1);
        rt.elements()
    };
    let seen = look(&mut rt);
    assert_eq!(label(&seen, "book-redo0"), None);
    assert_eq!(label(&seen, "book-again0"), Some(t("book.in_queue")));
    let id = rt.state.queue.items[1].id;
    let said = tf("queue.reread", &[("chapters", &1)]);
    assert_eq!(
        label(&seen, "book-again-line"),
        Some(format!("{said} · {}", queue::view::where_it_waits(&rt.state, id)))
    );
    rt.click("book-again-remove");
    assert_eq!(rt.state.queue.items.len(), 1);
    assert!(label(&look(&mut rt), "book-redo0").is_some());
}

#[test]
fn a_book_deleted_before_the_turn_of_its_chapter_fails_it() {
    let mut s = reads_moby();
    again(&mut s, 0);
    done(&mut s);
    answer(&mut s, "book.reread", Err(EngineError::new("not_found", "No such book.")));
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.is_some()), (Status::Failed, true));
}

#[test]
fn a_book_begun_in_one_mode_is_not_read_again_in_the_other() {
    let mut s = reads_moby();
    again(&mut s, 0);
    crate::ui::licence::demo(&mut s, true, true);
    done(&mut s);
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Status::Failed, Some(t("licence.why_made"))));
}

#[test]
fn a_paused_book_stays_paused_when_its_chapter_is_taken_back() {
    let mut s = paused();
    s.queue.set_paused(true);
    let rows = vec![BookChapterRow { status: "done".into(), audio_s: 60.0, ..Default::default() }];
    s.book.project.as_mut().unwrap().chapter_list = rows;
    again(&mut s, 0);
    assert_eq!(states(&s), [("Moby", Status::Paused), ("Moby", Status::Waiting)]);
    let id = s.queue.items[1].id;
    s.queue.set_paused(false);
    queue::pump(&mut s);
    reread_begun(&mut s);
    assert_eq!((states(&s), s.queue.running()), (vec![("Moby", Status::Running)], Some(id)), "it reads all the rest");
}

#[test]
fn a_book_that_fails_keeps_the_audio_of_the_chapter_to_read_again() {
    let mut s = reads_moby();
    again(&mut s, 0);
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "disk_full", "message": "x" }));
    assert_eq!(states(&s), [("Moby", Status::Failed), ("Moby", Status::Paused)]);
    assert!(!asked(&s).contains(&"book.reread"));
    let item = s.queue.items[1].clone();
    s.book.project.as_mut().unwrap().status = "error".into();
    resume(&mut s, &item);
    assert_eq!(sent(&s, "book.reread")["chapters"], json!([0]));
}

#[test]
fn a_book_that_was_read_elsewhere_lets_its_chapter_be_read_again() {
    for (status, after) in [("done", Status::Running), ("cancelled", Status::Stopped)] {
        let mut s = reads_moby();
        again(&mut s, 0);
        event(&mut s, "book.paused", summary_json(BOOK, "paused"));
        s.book.recent = vec![serde_json::from_value(summary_json(BOOK, status)).unwrap()];
        listed(&mut s);
        queue::pump(&mut s);
        assert_eq!(states(&s)[1].1, after, "{status}");
    }
}

#[test]
fn a_chapter_read_again_has_the_number_of_the_chapter_list() {
    use crate::ui::queue::books;
    let said = |s: &AppState| state(s, s.queue.items.last().unwrap()).0;
    let numbers = |n: &str| tf("queue.reread", &[("chapters", &n)]);
    let mut s = reads_moby();
    assert!(!s.book.draft.as_ref().unwrap().chapters[0].include, "the book has not the first of the list");
    again(&mut s, 1);
    assert_eq!(said(&s), numbers("3"));
    let folder = store::Folder::new("reread-numbers");
    books::tests::save(&mut s.queue, &folder);
    s.queue = books::tests::load(&folder);
    s.queue.set_paused(true);
    s.queue.release(BOOK);
    let open = s.book.draft.take();
    assert_eq!(said(&s), numbers("3"), "also with another book open");
    s.book.draft = open;
    s.book.draft.as_mut().unwrap().chapters.remove(0);
    assert_eq!(said(&s), numbers("2"), "as the list has it now");
}

#[test]
fn neighbouring_chapters_to_read_again_are_said_as_one() {
    let said = |list: &[u32]| again_said(Some(list), 9);
    for (list, wanted) in [(&[1, 2, 3, 4, 7, 9, 10][..], "1–4, 7, 9, 10"), (&[3], "3"), (&[3, 6, 9], "3, 6, 9")] {
        assert_eq!(said(list), tf("queue.reread", &[("chapters", &wanted)]));
    }
}

#[test]
fn many_chapters_to_read_again_take_little_room_and_leave_the_bar_in_a_small_window() {
    let mut s = AppState::default();
    super::super::scene_many_again(&mut s);
    let waits = s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
    assert_eq!(waits, 20);
    let (all, _) = screen_of(s, (1040.0, 700.0));
    let of = |key: &str| all.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
    let line = of("book-again-line").unwrap();
    let list: Vec<String> = (0..12).map(|n| (2 * n + 1).to_string()).chain(["…".into()]).collect();
    let said = tf("queue.reread", &[("chapters", &list.join(&t("common.list_separator")))]);
    assert!(line.text.as_ref().unwrap().starts_with(&said), "{:?}", line.text);
    assert!(line.rect[3] < 40.0, "{:?}", line.rect);
    let bar = of("book-bar").unwrap().rect;
    assert!(bar[1] + bar[3] <= 700.0, "{bar:?}");
    assert!(of("book-again-remove").is_none() && of("book-again-queue").is_some(), "which one, the Queue tab asks");
}

#[test]
fn a_book_waits_for_a_model_that_loads_unknown_to_the_app() {
    let mut s = app();
    read_book(&mut s);
    let e = EngineError { reason: Some("loading".into()), ..EngineError::new("not_ready", "Loading.") };
    answer(&mut s, "book.start", Err(e));
    assert_eq!((states(&s), toasts(&s).len()), (vec![("Moby", Status::Waiting)], 0));
}

/// The chapters to read again run, and new chapters of the book wait; `more` is asked for before the engine is.
fn again_and_new(more: impl FnOnce(&mut AppState)) -> AppState {
    let mut s = reads_moby();
    done(&mut s);
    s.book.project.as_mut().unwrap().status = "done".into();
    let d = s.book.draft.as_ref().unwrap();
    s.book.book_texts = d.chapters[1..].iter().map(|c| BookText { key: c.key(), text: c.text.clone() }).collect();
    wait_behind_a_text(&mut s);
    again(&mut s, 1);
    s.book.draft.as_mut().unwrap().chapters[0].include = true;
    read_book(&mut s);
    more(&mut s);
    text_ended(&mut s);
    reread_begun(&mut s);
    s
}

fn reads_step(s: &AppState, step: Step) -> queue::Item {
    let its = |i: &&queue::Item| i.book.as_ref().is_some_and(|b| b.step == step);
    s.queue.items.iter().find(its).unwrap().clone()
}

#[test]
fn every_row_of_a_book_has_the_buttons_of_what_it_reads() {
    use Status::*;
    let keys = ["queue-book-pause-", "queue-book-resume-", "queue-book-cancel-", "queue-retry-", "queue-remove-"];
    for step in [Step::Start, Step::Add, Step::Resume, Step::Reread] {
        for begun in [false, true] {
            for status in [Waiting, Paused, Running, Stopped, Failed, Done] {
                let mut s = paused();
                let item = &mut s.queue.items[0];
                item.status = status;
                let book = item.book.as_mut().unwrap();
                (book.step, book.begun) = (step, begun);
                s.screen = Screen::Queue;
                let all = screen(s).0;
                let has = |key: &str| all.iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with(key)));
                let more = !begun && matches!(step, Step::Add | Step::Reread);
                let wanted = match status {
                    Waiting | Done => [false, false, false, false, true],
                    Running => [true, false, true, false, false],
                    // Its Cancel would end the reading of the whole book.
                    Paused if more => [false, true, false, false, true],
                    Paused => [false, true, true, false, false],
                    Stopped | Failed => [false, false, false, true, true],
                };
                assert_eq!(keys.map(has), wanted, "{step:?}, begun: {begun}, {status:?}");
            }
        }
    }
}

#[test]
fn the_rows_of_a_book_say_what_each_one_reads() {
    let (again, new) = (tf("queue.reread", &[("chapters", &3)]), tf("queue.new_chapters", &[("chapters", &1)]));
    let said = |s: &AppState, step| state(s, &reads_step(s, step)).0;
    let mut s = again_and_new(|s| {
        assert_eq!((said(s, Step::Reread), said(s, Step::Add)), (again.clone(), new.clone()));
    });
    event(&mut s, "book.paused", summary_json(BOOK, "paused"));
    assert_eq!(said(&s, Step::Add), format!("{} · {new}", t("book.status_paused")));
    assert_ne!(said(&s, Step::Add), said(&s, Step::Reread));
    let id = reads_step(&s, Step::Add).id;
    s.queue.remove(id);
    assert_eq!(states(&s).last(), Some(&("Moby", Status::Paused)), "the chapter that is read again stays");
}

#[test]
fn cancel_names_what_else_it_stops_and_resume_leaves_that_in_the_queue() {
    let (chapter, new) = (tf("queue.reread", &[("chapters", &4)]), tf("queue.new_chapters", &[("chapters", &1)]));
    let named = format!("{chapter} · {new}");
    let stopped = |s: &AppState| -> Vec<String> {
        s.queue
            .items
            .iter()
            .filter(|i| i.status == Status::Stopped && i.book.is_some())
            .map(|i| state(s, i).0)
            .collect()
    };
    for paused_first in [false, true] {
        let mut s = again_and_new(|s| again(s, 2));
        if paused_first {
            event(&mut s, "book.paused", summary_json(BOOK, "paused"));
        }
        s.shell.toasts.clear();
        let help = format!("{}\n{}", t("book.cancel_help"), tf("book.cancel_also", &[("what", &named)]));
        assert_eq!(cancel_help(&s, BOOK), help);
        if paused_first {
            stop(&mut s, "cancel");
            answer(&mut s, "book.cancel", Ok(summary_json(BOOK, "cancelled")));
        } else {
            event(&mut s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "x" }));
        }
        assert_eq!(toasts(&s), [tf("book.cancelled_also", &[("what", &named)])], "paused: {paused_first}");
        let rows = [&new, &chapter].map(|what| format!("{} · {what}", t("book.status_cancelled")));
        assert_eq!(stopped(&s)[1..], rows);
        s.book.draft.as_mut().unwrap().chapters[0].include = false;
        s.book.project.as_mut().unwrap().status = "cancelled".into();
        add(&mut s, Step::Resume, json!({ "id": BOOK }), None, 60.0);
        assert_eq!((asked(&s).last(), stopped(&s)), (Some(&"book.resume"), rows.to_vec()));
        again(&mut s, 2);
        assert_eq!(stopped(&s), rows[..1], "the same chapter is not in the list twice");
    }
}

#[test]
fn a_cancel_that_stops_nothing_else_says_nothing_more() {
    let mut s = reads_moby();
    assert_eq!(cancel_help(&s, BOOK), t("book.cancel_help"));
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "x" }));
    assert!(toasts(&s).is_empty(), "{:?}", toasts(&s));
}

#[test]
fn a_chapter_to_read_again_has_its_number_before_the_engine_has_told_of_the_book() {
    let mut s = reads_moby();
    again(&mut s, 1);
    s.book.book_texts.clear();
    assert_eq!(state(&s, s.queue.items.last().unwrap()).0, tf("queue.reread", &[("chapters", &3)]));
}

#[test]
fn a_row_says_that_the_engine_loads_what_the_app_knows_nothing_of() {
    let mut s = app();
    read_book(&mut s);
    let e = EngineError { reason: Some("loading".into()), ..EngineError::new("not_ready", "Loading.") };
    answer(&mut s, "book.start", Err(e));
    let id = s.queue.items[0].id;
    let why = tf("queue.waits_for", &[("why", &t("engine.loading"))]);
    assert_eq!(queue::view::where_it_waits(&s, id), format!("{} · {why}", t("book.in_queue")));
    event(&mut s, "engine.status", json!({}));
    begun(&mut s, BOOK);
    assert!(!queue::view::where_it_waits(&s, id).contains(&why));
}
