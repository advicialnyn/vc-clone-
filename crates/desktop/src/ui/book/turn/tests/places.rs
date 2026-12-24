use super::*;
use crate::ui::queue::books;

type Press = fn(&mut AppState);

/// The app is closed and started again, and the text before the book is taken off the list. Gives the last row's kind
/// in the file.
fn after_a_restart(s: &mut AppState, name: &str) -> Value {
    let folder = store::Folder::new(name);
    let saved = books::tests::save(&mut s.queue, &folder);
    s.queue = books::tests::load(&folder);
    let text = s.queue.items.iter().find(|i| i.book.is_none()).unwrap().id;
    s.queue.remove(text);
    queue::pump(s);
    saved["items"].as_array().unwrap().last().unwrap()["kind"].clone()
}

fn tick(s: &mut AppState, chapters: &[usize]) {
    d(s).chapters.iter_mut().enumerate().for_each(|(i, c)| c.include = chapters.contains(&i));
}

/// Moby with chapters 3 and 5 read, begun before the engine kept places.
fn read_in_the_middle() -> AppState {
    let mut s = app();
    d(&mut s).book_id = Some(BOOK.into());
    link_book(&mut s);
    let row = |(at, text): (usize, &str)| json!({ "index": at, "title": "A", "status": "done", "text": text });
    let rows: Vec<Value> = TEXTS[..2].iter().copied().enumerate().map(row).collect();
    answer(&mut s, "book.get", Ok(json!({ "id": BOOK, "status": "paused", "chapter_list": rows })));
    s
}

/// The request of a press with nothing in the way, and the one the queue sends at the turn of its row: after a
/// restart, with the list edited or the document closed since the press.
fn same_from_the_queue(app: fn() -> AppState, press: Press, kind: &str, method: &str) -> Value {
    let plain = |s: &AppState| {
        let mut params = sent(s, method);
        params.as_object_mut().unwrap().remove("ref");
        params
    };
    let mut s = app();
    press(&mut s);
    let at_once = plain(&s);
    let edits: [Press; 3] = [|_| {}, |s| (split(s, 0), remove_chapter(s, 5)).1, close];
    for (n, edit) in edits.into_iter().enumerate() {
        let mut s = app();
        wait_behind_a_text(&mut s);
        s.shell.asked = Some(Vec::new());
        press(&mut s);
        assert!(!asked(&s).contains(&method), "{method} waits");
        edit(&mut s);
        assert_eq!(after_a_restart(&mut s, &format!("places-{method}-{n}")), kind);
        assert_eq!(plain(&s), at_once, "{method}, edit {n}");
    }
    at_once
}

#[test]
fn a_book_begun_in_the_middle_from_the_queue_tells_the_places_of_its_chapters() {
    let press: Press = |s| (tick(s, &[2, 4]), read_book(s)).1;
    let start = same_from_the_queue(app, press, "book", "book.start");
    assert_eq!((places(&start), &start["total"]), (vec![3, 5], &json!(CHAPTERS.len())));
}

#[test]
fn chapters_added_from_the_queue_tell_their_places_and_those_the_book_has() {
    let press: Press = |s| (tick(s, &[0, 1, 2, 3]), read_book(s)).1;
    let add = same_from_the_queue(read_in_the_middle, press, "book_more", "book.add");
    assert_eq!((places(&add), &add["numbers"], &add["total"]), (vec![1, 2, 4], &json!([3, 5]), &json!(CHAPTERS.len())));
}

#[test]
fn a_chapter_read_again_from_the_queue_tells_the_places_the_book_has() {
    let press: Press = |s| again(s, 1);
    let reread = same_from_the_queue(read_in_the_middle, press, "book_more", "book.reread");
    assert_eq!((&reread["numbers"], &reread["total"]), (&json!([3, 5]), &json!(CHAPTERS.len())));
}

#[test]
fn resume_on_a_row_tells_the_places_as_the_book_screen_does() {
    let press: Press = |s| {
        let row = of_draft(s).unwrap().clone();
        resume(s, &row);
    };
    let from_row = same_from_the_queue(paused, press, "book", "book.resume");
    let mut s = paused();
    crate::ui::book::resume(&mut s);
    assert_eq!(from_row, sent(&s, "book.resume"));
    assert_eq!((&from_row["numbers"], &from_row["total"]), (&json!([2, 3, 4, 5, 6, 7, 8, 9]), &json!(CHAPTERS.len())));
}

#[test]
fn a_book_tried_again_tells_the_places_it_was_added_with() {
    let mut s = app();
    tick(&mut s, &[2, 4]);
    read_book(&mut s);
    let first = sent(&s, "book.start");
    answer(&mut s, "book.start", Err(EngineError::new("internal", "No.")));
    split(&mut s, 0);
    queue::retry(&mut s, 1);
    queue::pump(&mut s);
    assert_eq!((sent(&s, "book.start"), asked(&s).len()), (first, 2));
}
