use super::*;
use crate::ui::queue::{Kind, store};

/// What can stand in the queue for one book.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    NewBook,
    MoreChapters,
    GoOn,
    ReadAgain,
    Search,
    Sample,
}

use Press::*;

/// Every pair that the screen lets the user add for a new book, a finished one and a paused one.
const PAIRS: [(Press, Press); 10] = [
    (NewBook, Search),
    (NewBook, Sample),
    (MoreChapters, ReadAgain),
    (MoreChapters, Search),
    (MoreChapters, Sample),
    (GoOn, ReadAgain),
    (GoOn, Search),
    (GoOn, Sample),
    (ReadAgain, Search),
    (ReadAgain, Sample),
];

const SAME: [(Press, Press); 2] = [(ReadAgain, ReadAgain), (Search, Sample)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Done,
    Failed,
    Cancelled,
    Paused,
}

fn press(s: &mut AppState, job: Press, chapter: u32) {
    let waits = |s: &AppState| s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
    let before = waits(s);
    match job {
        NewBook | GoOn => read_book(s),
        MoreChapters => {
            s.book.draft.as_mut().unwrap().chapters[0].include = true;
            read_book(s);
        }
        ReadAgain => again(s, chapter),
        Search => search::add(s, false),
        Sample => samples::add(s, Role::Men),
    }
    assert!(waits(s) == before + 1, "{job:?}: {:?}", toasts(s));
}

/// Moby as the jobs need it, behind a text that is being made.
fn book_for(jobs: (Press, Press)) -> AppState {
    let has = |job| jobs.0 == job || jobs.1 == job;
    let mut s = if has(NewBook) { app() } else { paused() };
    s.shell.components = None;
    (s.book.voices, s.book.second) = (3, Role::Men);
    (s.book.cast.men, s.book.cast.women) = (Some("me".into()), Some("pro".into()));
    s.book.cast.found = Some(BookCast::default());
    let d = s.book.draft.as_ref().unwrap();
    s.book.book_texts = d.chapters[1..].iter().map(|c| BookText { key: c.key(), text: c.text.clone() }).collect();
    if let Some(b) = s.book.project.as_mut().filter(|_| !has(NewBook)) {
        let status = |i| if i < 2 || !has(GoOn) { "done" } else { "waiting" };
        let row = |i| BookChapterRow { index: i, status: status(i).into(), audio_s: 60.0, ..Default::default() };
        b.chapter_list = (0..b.chapters).map(row).collect();
        if !has(GoOn) {
            b.status = "done".into();
            let id = s.queue.items[0].id;
            s.queue.book_done(id, 700.0, 90.0);
        }
    }
    s.shell.asked = Some(Vec::new());
    wait_behind_a_text(&mut s);
    s
}

/// An app that knows only the kind `book` expects one item for each book.
fn one_item_reads_the_book(s: &AppState) {
    let saved = json!(s.queue.file());
    let read = saved["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "book" && i["book"] == BOOK).count();
    assert!(read < 2, "{:?}", of(s));
}

/// Plays the engine until it is asked for nothing more; the first book, search or sample ends as `first` says.
fn engine(s: &mut AppState, answered: &mut usize, first: &mut Option<End>) {
    while let Some((method, params)) = s.shell.asked.as_ref().unwrap().get(*answered).cloned() {
        *answered += 1;
        one_item_reads_the_book(s);
        let answer = |s: &mut AppState, result| {
            on_engine(s, &EngineMsg::Response { id: *answered as u64, result });
            queue::pump(s);
        };
        let refused = |code: &str| Err(EngineError::new(code, "No."));
        match method.as_str() {
            "book.start" | "book.resume" => {
                answer(s, Ok(json!({ "id": BOOK, "job": format!("job-{answered}"), "folder": "/o" })));
                match first.take() {
                    Some(End::Failed) => {
                        event(s, "book.error", json!({ "id": BOOK, "code": "internal", "message": "No." }));
                    }
                    Some(End::Cancelled) => {
                        event(s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "x" }));
                    }
                    Some(End::Paused) => event(s, "book.paused", summary_json(BOOK, "paused")),
                    Some(End::Done) | None => done(s),
                }
            }
            "book.add" | "book.reread" => {
                let mut b = summary_json(BOOK, "paused");
                b["chapter_list"] = json!([]);
                answer(s, Ok(b));
            }
            "book.cast" => match first.take() {
                Some(End::Failed) => answer(s, refused("internal")),
                Some(End::Cancelled) => answer(s, refused("cancelled")),
                _ => answer(s, Ok(json!({ "key": "k", "characters": [] }))),
            },
            "voices.design" => match first.take() {
                Some(End::Failed) => answer(s, refused("internal")),
                Some(End::Cancelled) => answer(s, refused("cancelled")),
                _ => {
                    let (path, reference) = ("/d/t/speech.wav", "/d/t/voice.wav");
                    answer(s, Ok(json!({ "id": "t", "clear": true, "path": path, "reference": reference })));
                }
            },
            "voices.import" => {
                let role = params["book_role"].clone();
                answer(s, Ok(json!({ "voice": { "id": "new", "name": "N", "language": "en", "book_role": role } })));
            }
            "book.get" => {
                let status = s.book.project.as_ref().map_or("paused", |b| b.status.as_str());
                let mut b = summary_json(BOOK, status);
                b["chapter_list"] = json!([]);
                answer(s, Ok(b));
            }
            "tts.generate" => {
                speak::on_engine(s, &EngineMsg::Response { id: *answered as u64, result: refused("cancelled") });
                queue::pump(s);
            }
            _ => {}
        }
    }
}

fn finished(item: &queue::Item) -> bool {
    matches!(item.status, Status::Done | Status::Failed | Status::Stopped)
}

fn of(s: &AppState) -> Vec<(Kind, Status, Option<Step>)> {
    let of_book = s.queue.items.iter().filter(|i| i.kind != Kind::Speak);
    of_book.map(|i| (i.kind, i.status, i.book.as_ref().map(|b| b.step))).collect()
}

fn queue_goes_on(s: &mut AppState, first: Option<End>, said: &str) {
    let last = s.queue.add(text("last"), 99.0);
    let (mut answered, mut first) = (0, first);
    queue::pump(s);
    engine(s, &mut answered, &mut first);
    let open = |s: &AppState| (s.queue.running(), s.queue.first_waiting());
    assert_eq!((open(s), s.queue.get(last).is_some_and(finished)), ((None, None), true), "{said}: {:?}", of(s));
    // What a pause or a failure of the book holds goes on with a press.
    for _ in 0..3 {
        let Some(item) = s.queue.items.iter().find(|i| i.status == Status::Paused).cloned() else { break };
        assert_eq!(cannot_resume(s, &item), None, "{said}");
        resume(s, &item);
        engine(s, &mut answered, &mut first);
        assert_eq!(open(s), (None, None), "{said}: {:?}", of(s));
    }
    assert!(s.queue.items.iter().all(finished), "{said}: {:?}", of(s));
}

fn waiting(jobs: (Press, Press), other_order: bool) -> AppState {
    let mut s = book_for(jobs);
    press(&mut s, jobs.0, 0);
    press(&mut s, jobs.1, 1);
    let last = s.queue.items.last().unwrap().id;
    if other_order {
        s.queue.make_next(last);
    }
    let waits = s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
    assert_eq!(waits, 2, "{jobs:?}: {:?}", of(&s));
    s
}

fn restarted(s: &mut AppState, folder: &store::Folder) {
    s.queue.set_paused(!s.queue.paused);
    s.queue.set_paused(!s.queue.paused);
    crate::ui::queue::books::tests::save(&mut s.queue, folder);
    on_engine(s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    s.queue = crate::ui::queue::books::tests::load(folder);
    s.shell.asked = Some(Vec::new());
    settle(s);
}

fn pairs() -> impl Iterator<Item = ((Press, Press), bool)> {
    PAIRS.into_iter().chain(SAME).flat_map(|jobs| [(jobs, false), (jobs, true)])
}

#[test]
fn the_queue_goes_on_after_any_two_jobs_of_one_book() {
    for (jobs, other_order) in pairs() {
        for end in [End::Done, End::Failed, End::Cancelled, End::Paused] {
            let mut s = waiting(jobs, other_order);
            let id = s.queue.running().unwrap();
            s.queue.stopped(id);
            queue_goes_on(&mut s, Some(end), &format!("{jobs:?} {other_order} {end:?}"));
        }
    }
}

#[test]
fn the_queue_goes_on_after_a_restart_with_two_jobs_of_one_book() {
    for (n, (jobs, other_order)) in pairs().enumerate() {
        for runs in [false, true] {
            let folder = store::Folder::new(&format!("pairs-{n}-{runs}"));
            let mut s = waiting(jobs, other_order);
            let id = s.queue.running().unwrap();
            s.queue.stopped(id);
            if runs {
                queue::pump(&mut s);
                let begins = s.queue.running().and_then(|id| s.queue.get(id)).is_some_and(|i| i.book.is_some());
                let first = s.shell.asked.as_ref().unwrap().last().unwrap().0.clone();
                match first.as_str() {
                    "book.start" => begun(&mut s, BOOK),
                    "book.add" => {
                        answer(&mut s, "book.add", Ok(summary_json(BOOK, "paused")));
                        answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-3" })));
                    }
                    "book.reread" => reread_begun(&mut s),
                    "book.resume" => answer(&mut s, "book.resume", Ok(json!({ "id": BOOK, "job": "job-3" }))),
                    _ => assert!(!begins, "{first}"),
                }
            }
            restarted(&mut s, &folder);
            queue_goes_on(&mut s, None, &format!("{jobs:?} {other_order} running: {runs}"));
        }
    }
}

/// The first of the two runs, as the engine took it.
fn first_runs(jobs: (Press, Press)) -> AppState {
    let mut s = waiting(jobs, false);
    text_ended(&mut s);
    reread_begun(&mut s);
    s
}

#[test]
fn a_chapter_read_again_ends_while_more_chapters_of_the_book_wait() {
    let mut s = first_runs((ReadAgain, MoreChapters));
    assert!(starting(&s) && !waits(&s));
    done(&mut s);
    let steps = |s: &AppState| of(s).into_iter().map(|(_, status, step)| (status, step.unwrap())).collect::<Vec<_>>();
    assert_eq!(steps(&s), [(Status::Done, Step::Reread), (Status::Running, Step::Add)], "the queue goes on");
}

#[test]
fn a_pause_holds_all_that_waits_for_the_book_and_nothing_is_lost() {
    let mut s = first_runs((ReadAgain, MoreChapters));
    event(&mut s, "book.paused", summary_json(BOOK, "paused"));
    assert_eq!((s.queue.running(), s.queue.first_waiting()), (None, None), "{:?}", of(&s));
    let again = s.queue.items.iter().find(|i| i.book.as_ref().is_some_and(|b| b.step == Step::Reread)).cloned();
    resume(&mut s, &again.unwrap());
    assert!(of(&s).iter().any(|i| i.2 == Some(Step::Add)), "the new chapters are still to be read: {:?}", of(&s));
}

#[test]
fn a_cancelled_book_ends_all_that_waits_for_it() {
    let mut s = first_runs((ReadAgain, MoreChapters));
    event(&mut s, "book.error", json!({ "id": BOOK, "code": "cancelled", "message": "x" }));
    assert!(s.queue.items.iter().all(finished), "{:?}", of(&s));
}

#[test]
fn new_chapters_of_a_paused_book_wait_until_they_are_read() {
    let mut s = first_runs((ReadAgain, MoreChapters));
    event(&mut s, "book.paused", summary_json(BOOK, "paused"));
    s.book.recent = vec![serde_json::from_value(summary_json(BOOK, "done")).unwrap()];
    listed(&mut s);
    let add = of(&s).into_iter().find(|i| i.2 == Some(Step::Add)).unwrap();
    assert_eq!(add.1, Status::Waiting, "the book is read elsewhere, without them");
}
