use super::*;
use crate::engine::protocol::EngineError;
use crate::ui::book::turn::tests::{answer, app, asked, draft, event, sent, states, toasts, voice};
use crate::ui::queue::{books, store, tests::new as text};
use Status::*;

fn text_waits(s: &mut AppState) -> u64 {
    let id = s.queue.add(text("a"), 1.0);
    s.queue.started(id);
    id
}

fn frees(s: &mut AppState, id: u64) {
    s.queue.stopped(id);
    queue::pump(s);
}

fn take() -> Value {
    json!({ "id": "t1", "clear": true, "path": "/d/t1/speech.wav", "reference": "/d/t1/voice.wav", "language": "en",
        "duration_s": 4.0 })
}

fn info(id: &str, role: &str) -> Value {
    json!({ "voice": { "id": id, "name": "N", "language": "en", "book": "Moby", "book_role": role } })
}

fn three(s: &mut AppState) {
    s.shell.components = None;
    (s.book.voices, s.book.second) = (3, Role::Men);
}

fn searched_with(s: &mut AppState, women: &str) {
    let voices = CastVoices { narrator: "male, elderly".into(), men: "male, child".into(), women: women.into() };
    let d = s.book.draft.as_ref().unwrap();
    s.book.cast.searched = d.chapters.iter().map(chapter_fingerprint).collect();
    s.book.cast.found = Some(BookCast { voices: Some(voices), ..Default::default() });
}

#[test]
fn a_sample_starts_at_once_or_waits_and_the_same_one_is_added_once() {
    let mut s = app();
    add(&mut s, Role::Narrator);
    assert_eq!((asked(&s), states(&s)), (vec![MAKE], vec![("Moby", Running)]));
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
        three(&mut s);
        searched_with(&mut s, "female, teenager");
        for role in [Role::Narrator, Role::Women, Role::Women] {
            add(&mut s, role);
        }
        let waits = s.queue.items.iter().filter(|i| (i.kind, i.status) == (Kind::Role, Waiting)).count();
        assert_eq!((asked(&s), waits), (vec![], 2), "{n}: two roles wait, and the same one once");
    }
}

#[test]
fn a_sample_becomes_the_voice_of_its_role() {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    add(&mut s, Role::Women);
    s.book.cast.genders = vec![(Role::Women, "male".into())];
    assert_eq!(sent(&s, MAKE)["description"], "female, teenager");
    answer(&mut s, MAKE, Ok(take()));
    assert_eq!((states(&s)[0].1, making(&s, Role::Women)), (Done, true));
    let import = sent(&s, "voices.import");
    assert_eq!((&import["book"], &import["book_role"]), (&json!("Moby"), &json!("women")));
    answer(&mut s, "voices.import", Ok(info("moby-women", "women")));
    assert_eq!((s.book.cast.women.as_deref(), s.book.cast.samples.len()), (Some("moby-women"), 0));
}

#[test]
fn a_sample_made_while_another_book_is_open_is_the_voice_of_its_own_book() {
    let _slots = Slots::new("sample-slot");
    let mut s = app();
    add(&mut s, Role::Narrator);
    stash_current(&mut s);
    draft(&mut s, "/b/Dick.epub");
    s.book.cast = Cast::default();
    voice(&mut s, "old", "Moby · narrator");
    let old = s.shell.voices.last_mut().unwrap();
    (old.book, old.book_role) = (Some("Moby".into()), Some("narrator".into()));
    answer(&mut s, MAKE, Ok(take()));
    assert_eq!(sent(&s, "voices.import")["into"], "old");
    answer(&mut s, "voices.import", Ok(info("old", "narrator")));
    assert_eq!(s.book.cast.narrator, None, "Dick keeps its own");
    stash_current(&mut s);
    open_entry(&mut s, Some("/b/Moby.epub".into()), None);
    assert_eq!(s.book.cast.narrator.as_deref(), Some("old"));
}

#[test]
fn noise_is_made_again_and_given_up_after_three_tries() {
    let mut s = app();
    add(&mut s, Role::Narrator);
    for tries in 1..=UNCLEAR_TRIES {
        assert_eq!((asked(&s).len(), states(&s)[0].1), (tries.into(), Running));
        answer(&mut s, MAKE, Ok(json!({ "clear": false, "path": "/t/a.wav", "reference": "/t/v.wav" })));
    }
    assert_eq!((states(&s)[0].1, s.queue.items[0].error.clone()), (Failed, Some(t("book.noise"))));
    assert!(s.book.cast.samples.is_empty());
    add(&mut s, Role::Narrator);
    assert_eq!(states(&s), [("Moby", Running)], "in place of the failed one");
}

#[test]
fn a_voice_asked_for_before_the_speakers_are_known_is_described_by_the_search() {
    let mut s = app();
    three(&mut s);
    assert_eq!(generate_blocker(&s), Some(t("book.find_first")));
    let id = text_waits(&mut s);
    search::add(&mut s, false);
    assert_eq!(generate_blocker(&s), None, "the search comes first");
    s.book.cast.genders = vec![(Role::Women, "male".into())];
    add(&mut s, Role::Women);
    let sample = of_draft(&s, Role::Women).unwrap().id;
    s.queue.make_next(sample);
    frees(&mut s, id);
    answer(&mut s, "book.cast", Ok(json!({ "job": "j", "key": "k" })));
    let voices = json!({ "narrator": "male, elderly", "men": "male, child", "women": "female, teenager" });
    event(&mut s, "book.cast_done", json!({ "key": "k", "voices": voices }));
    assert_eq!(sent(&s, MAKE)["description"], "male, teenager");
}

#[test]
fn a_book_added_behind_its_new_voices_is_read_with_them() {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    s.book.cast.men = Some("me".into());
    let id = text_waits(&mut s);
    assert_eq!(start_blocker(&s), Some(t("book.need_women")));
    add(&mut s, Role::Women);
    assert_eq!(start_blocker(&s), None);
    read_book(&mut s);
    assert_eq!(states(&s)[1..], [("Moby", Waiting), ("Moby", Waiting)]);
    frees(&mut s, id);
    answer(&mut s, MAKE, Ok(take()));
    assert!(!asked(&s).contains(&"book.start"), "not before the voice is saved");
    answer(&mut s, "voices.import", Ok(info("moby-women", "women")));
    let params = sent(&s, "book.start");
    assert_eq!(params["voices"], json!({ "men": "me", "women": "moby-women" }));
    assert!(params.get(turn::AWAITS).is_none(), "the engine does not see the note");
}

#[test]
fn a_book_whose_voice_was_not_made_says_which_one_it_lacks() {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    s.book.cast.men = Some("me".into());
    let id = text_waits(&mut s);
    add(&mut s, Role::Women);
    read_book(&mut s);
    frees(&mut s, id);
    answer(&mut s, MAKE, Err(EngineError::new("internal", "No.")));
    assert_eq!(book_of(&s), (Failed, Some(women_not_made())));
}

fn book_of(s: &AppState) -> (Status, Option<String>) {
    let book = s.queue.items.iter().find(|i| i.book.is_some()).unwrap();
    (book.status, book.error.clone())
}

fn women_not_made() -> String {
    tf("queue.voice_not_made", &[("role", &Role::Women.name())])
}

/// Women have an older voice; a new one for them waits, and the book behind it. Gives the ids of both.
fn book_waits() -> (AppState, u64, u64) {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    (s.book.cast.men, s.book.cast.women) = (Some("me".into()), Some("pro".into()));
    text_waits(&mut s);
    add(&mut s, Role::Women);
    read_book(&mut s);
    let id = |s: &AppState, kind| s.queue.items.iter().find(|i| i.kind == kind).unwrap().id;
    let (sample, book) = (id(&s, Kind::Role), id(&s, Kind::Book));
    (s, sample, book)
}

fn text_ends(s: &mut AppState) {
    let id = s.queue.running().unwrap();
    frees(s, id);
}

fn made(s: &mut AppState, id: &str) {
    answer(s, MAKE, Ok(take()));
    answer(s, "voices.import", Ok(info(id, "women")));
}

#[test]
fn a_book_is_not_read_with_the_older_voice_when_the_new_one_was_not_made() {
    let (mut s, _, _) = book_waits();
    text_ends(&mut s);
    answer(&mut s, MAKE, Err(EngineError::new("internal", "No.")));
    assert_eq!(book_of(&s), (Failed, Some(women_not_made())));
    let (mut s, sample, _) = book_waits();
    s.queue.remove(sample);
    text_ends(&mut s);
    assert_eq!(book_of(&s), (Failed, Some(women_not_made())));
    let (mut s, _, _) = book_waits();
    text_ends(&mut s);
    answer(&mut s, MAKE, Ok(take()));
    answer(&mut s, "voices.import", Err(EngineError::new("internal", "No.")));
    assert_eq!(book_of(&s), (Failed, Some(women_not_made())));
    assert!(!asked(&s).contains(&"book.start"));
}

#[test]
fn a_book_put_before_its_new_voice_lets_it_be_made_first() {
    let (mut s, _, book) = book_waits();
    s.queue.make_next(book);
    text_ends(&mut s);
    assert_eq!((asked(&s), book_of(&s).0), (vec![MAKE], Waiting));
    made(&mut s, "new");
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "new");
}

#[test]
fn a_book_is_read_with_the_voice_it_waited_for_or_with_the_users_later_pick() {
    type Change = fn(&mut AppState, u64);
    let changes: [(Change, &str); 3] = [
        (|_, _| (), "new"),
        // Another job of the app changed it, not the user.
        (|s, _| set_role_voice(s, Role::Women, "pro"), "new"),
        (|s, _| pick_role_voice(s, Role::Women, "pro"), "pro"),
    ];
    for (n, (change, voice)) in changes.into_iter().enumerate() {
        let (mut s, sample, book) = book_waits();
        let last = s.queue.add(text("b"), 5.0);
        s.queue.make_next(last);
        s.queue.make_next(sample);
        text_ends(&mut s);
        made(&mut s, "new");
        change(&mut s, sample);
        s.queue.remove(sample);
        s.queue.make_next(book);
        text_ends(&mut s);
        assert_eq!(s.queue.running(), None, "{n}: the player's text is still being made");
        s.speak = Default::default();
        queue::pump(&mut s);
        assert_eq!(sent(&s, "book.start")["voices"]["women"], voice, "{n}");
    }
}

#[test]
fn the_users_pick_stands_in_for_a_voice_that_was_not_made() {
    let (mut s, sample, book) = book_waits();
    pick_role_voice(&mut s, Role::Women, "pro");
    s.queue.remove(sample);
    text_ends(&mut s);
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "pro", "the same voice, but chosen");
    let (mut s, sample, _) = book_waits();
    s.queue.remove(sample);
    text_ends(&mut s);
    assert_eq!(book_of(&s).0, Failed);
    pick_role_voice(&mut s, Role::Women, "pro");
    queue::retry(&mut s, book);
    queue::pump(&mut s);
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "pro");
}

#[test]
fn a_voice_asked_for_again_is_the_one_the_book_waits_for() {
    let (mut s, sample, _) = book_waits();
    s.queue.remove(sample);
    add(&mut s, Role::Women);
    text_ends(&mut s);
    made(&mut s, "new");
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "new");
}

#[test]
fn a_book_that_waits_for_a_voice_is_an_item_the_released_version_leaves_alone() {
    let folder = store::Folder::new("book-voices");
    let (mut s, sample, book) = book_waits();
    let line = |saved: &Value| saved["items"].as_array().unwrap().iter().find(|i| i["id"] == book).unwrap().clone();
    let saved = line(&books::tests::save(&mut s.queue, &folder));
    assert_eq!((&saved["kind"], &saved["method"]), (&json!("book_voices"), &json!("book.start")));
    assert_eq!(saved["awaits"], json!({ "women": { "item": sample, "voice": null } }));
    assert!(saved["params"].get(turn::AWAITS).is_none());
    s.queue = books::tests::load(&folder);
    s.shell.asked = Some(Vec::new());
    let first = s.queue.first_waiting().unwrap();
    s.queue.remove(first);
    queue::pump(&mut s);
    made(&mut s, "new");
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "new");
    let kind = |s: &mut AppState| line(&books::tests::save(&mut s.queue, &folder))["kind"].clone();
    assert_eq!(kind(&mut s), "book_voices", "the engine has not taken it yet");
    turn::tests::begun(&mut s, "moby-1");
    assert_eq!(kind(&mut s), "book");
}

#[test]
fn a_book_finds_its_voice_when_two_queues_are_joined() {
    let folder = store::Folder::new("book-voices-join");
    let (mut s, ..) = book_waits();
    books::tests::save(&mut s.queue, &folder);
    let mut q = queue::QueueState::default();
    for n in 0..5 {
        q.add(text("early"), n.into());
    }
    q.follow(&folder.dir(), || Some(folder.path()));
    let find = |kind| q.items.iter().find(|i| i.kind == kind).unwrap();
    let awaited = find(Kind::Book).book.as_ref().unwrap().awaits["women"].item;
    assert_eq!(awaited, find(Kind::Role).id);
}

#[test]
fn a_sample_is_made_with_a_model_of_the_mode_or_fails_with_the_reason() {
    let commercial = |models: &[&str]| {
        let mut s = app();
        let id = text_waits(&mut s);
        add(&mut s, Role::Narrator);
        s.queue.add(text("b"), 2.0);
        design::models(&mut s, models);
        licence::demo(&mut s, true, true);
        s.queue.stopped(id);
        queue::pump(&mut s);
        s
    };
    let s = commercial(&["voxcpm"]);
    assert_eq!((states(&s)[1].1, &sent(&s, MAKE)["model"]), (Running, &json!("voxcpm")));
    let s = commercial(&[]);
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Failed, Some(t("book.gen_no_designer"))));
    assert_eq!(states(&s)[2].1, Running, "the queue goes on");
}

#[test]
fn a_sample_of_a_deleted_book_fails_and_a_busy_engine_is_asked_again() {
    let mut s = app();
    let id = text_waits(&mut s);
    add(&mut s, Role::Narrator);
    remove_entry(&mut s, Some("/b/Moby.epub".into()), None);
    frees(&mut s, id);
    assert_eq!((states(&s)[1].1, s.queue.items[1].error.clone()), (Failed, Some(t("queue.book_text_gone"))));
    let mut s = app();
    add(&mut s, Role::Narrator);
    answer(&mut s, MAKE, Err(EngineError::new("busy", "x")));
    assert_eq!((states(&s)[0].1, toasts(&s).len()), (Waiting, 0));
    event(&mut s, "models", json!({}));
    assert_eq!((states(&s)[0].1, asked(&s).len()), (Running, 2));
}

#[test]
fn stop_ends_a_sample_and_only_a_stopped_engine_makes_it_again() {
    let mut s = app();
    add(&mut s, Role::Narrator);
    cancel(&mut s);
    assert_eq!(asked(&s), [MAKE, "voices.design_cancel"]);
    answer(&mut s, MAKE, Err(EngineError::new("cancelled", "x")));
    assert_eq!((states(&s)[0].1, making_voice(&s)), (Stopped, false));
    let folder = store::Folder::new("sample-back");
    let mut s = app();
    add(&mut s, Role::Narrator);
    let saved = books::tests::save(&mut s.queue, &folder);
    let line = &saved["items"][0];
    assert_eq!((&line["kind"], &line["about"]["role"]), (&json!("role"), &json!("narrator")));
    store::by_the_released_version(&folder, |_| ());
    let back = books::tests::load(&folder);
    assert_eq!((back.items[0].status, &back.items[0].params), (Paused, &s.queue.items[0].params));
    on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
    assert_eq!((states(&s)[0].1, making_voice(&s)), (Waiting, false));
}

#[test]
fn a_book_whose_voice_was_interrupted_is_read_after_both_are_tried_again() {
    let folder = store::Folder::new("sample-awaited");
    let mut s = app();
    add(&mut s, Role::Narrator);
    crate::ui::book::read_book(&mut s);
    let voices = s.shell.voices.clone();
    books::tests::save(&mut s.queue, &folder);
    let mut s = app();
    (s.queue, s.shell.voices) = (books::tests::load(&folder), voices);
    queue::pump(&mut s);
    let why = tf("queue.voice_not_made", &[("role", &Role::Narrator.name())]);
    assert_eq!((states(&s), asked(&s)), (vec![("Moby", Paused), ("Moby", Failed)], vec![]));
    assert_eq!(s.queue.items[1].error, Some(why));
    queue::retry(&mut s, 1);
    queue::pump(&mut s);
    answer(&mut s, MAKE, Ok(take()));
    answer(&mut s, "voices.import", Ok(info("new", "narrator")));
    queue::retry(&mut s, 2);
    queue::pump(&mut s);
    let start = sent(&s, "book.start");
    assert_eq!(start["voice_id"], "new");
    let chapters = s.book.draft.as_ref().unwrap().chapters.len();
    assert_eq!((&start["chapters"][1]["number"], &start["total"]), (&json!(3), &json!(chapters)));
}

#[test]
fn the_row_of_a_role_says_that_its_voice_waits_and_takes_it_back() {
    use rune::runtime::{Env, Runtime};
    let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
    crate::i18n::set_for_thread(crate::i18n::Lang::En);
    let fonts = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
    let mut rt = Runtime::with_text(app(), crate::ui::view, (1320.0, 1300.0), Env::new(true, 1.0), fonts);
    let element = |rt: &mut Runtime<AppState>, key: &str| {
        rt.invalidate();
        rt.frame(0.1);
        let e = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key))?;
        e.text.or(e.label)
    };
    assert_eq!(element(&mut rt, "book-role-gen-narrator"), Some(t("book.generate")));
    let id = text_waits(&mut rt.state);
    assert_eq!(element(&mut rt, "book-role-gen-narrator"), Some(t("speak.add_to_queue")));
    rt.click("book-role-gen-narrator");
    element(&mut rt, "book-gender-auto");
    rt.click("book-gender-auto");
    let waits = format!("{}: {}", t("book.role_narrator"), where_it_waits(&rt.state, 2));
    assert_eq!(element(&mut rt, "book-role-waits-narrator"), Some(waits));
    rt.click("book-role-unqueue-narrator");
    assert_eq!(element(&mut rt, "book-role-gen-narrator"), Some(t("speak.add_to_queue")));
    rt.click("book-role-gen-narrator");
    element(&mut rt, "book-gender-auto");
    rt.click("book-gender-auto");
    frees(&mut rt.state, id);
    assert_eq!(element(&mut rt, "book-role-gen-narrator"), Some(t("book.generating")));
    rt.state.screen = Screen::Queue;
    let _ = element(&mut rt, "queue-stop");
    rt.click("queue-stop");
    assert!(rt.state.shell.asked.as_ref().unwrap().iter().any(|(m, _)| m == "voices.design_cancel"));
}

#[test]
fn a_voice_of_a_book_that_is_read_stays_until_it_is_paused() {
    let mut s = app();
    read_book(&mut s);
    assert!(reading_locked(&s));
    add(&mut s, Role::Narrator);
    assert_eq!(states(&s).len(), 1);
}

#[test]
fn a_book_with_a_new_voice_is_not_read_before_the_voices_are_known() {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    s.book.cast.men = Some("me".into());
    let id = text_waits(&mut s);
    add(&mut s, Role::Women);
    read_book(&mut s);
    let sample = of_draft(&s, Role::Women).unwrap().id;
    s.queue.remove(sample);
    pick_role_voice(&mut s, Role::Women, "moby-women");
    s.shell.voices.clear();
    shell::refresh_voices(&mut s);
    frees(&mut s, id);
    assert_eq!(states(&s).last(), Some(&("Moby", Waiting)));
    assert!(where_it_waits(&s, 3).ends_with(&tf("queue.waits_for", &[("why", &t("train.voices_not_listed"))])));
    let voice = |id: &str| json!({ "id": id, "name": id, "language": "en" });
    let list = json!({ "voices": [voice("me"), voice("pro"), voice("moby-women")] });
    let at = asked(&s).iter().rposition(|method| *method == "voices.list").unwrap();
    shell::engine_says(&mut s, &EngineMsg::Response { id: at as u64 + 1, result: Ok(list) });
    queue::settle(&mut s);
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "moby-women");
}

/// Women have an older voice of the book, a sample for them waits, and then `pick` is their voice.
fn picked_after(pick: Option<&str>) -> AppState {
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    voice(&mut s, "old", "Moby · women");
    let old = s.shell.voices.last_mut().unwrap();
    (old.book, old.book_role) = (Some("Moby".into()), Some("women".into()));
    (s.book.cast.men, s.book.cast.women) = (Some("me".into()), Some("old".into()));
    let id = text_waits(&mut s);
    add(&mut s, Role::Women);
    if let Some(pick) = pick {
        pick_role_voice(&mut s, Role::Women, pick);
    }
    frees(&mut s, id);
    s
}

#[test]
fn a_voice_picked_while_the_sample_waits_stays_and_the_sample_is_one_more_voice() {
    let _slots = Slots::new("sample-picked");
    for (pick, into) in [("pro", json!("old")), ("old", Value::Null)] {
        for closed in [false, true] {
            let mut s = picked_after(Some(pick));
            if closed {
                stash_current(&mut s);
                let voices = s.shell.voices.clone();
                draft(&mut s, "/b/Dick.epub");
                (s.book.cast, s.shell.voices) = (Cast::default(), voices);
            }
            answer(&mut s, MAKE, Ok(take()));
            assert_eq!(sent(&s, "voices.import")["into"], into, "{pick}: the picked voice keeps its sound");
            answer(&mut s, "voices.import", Ok(info("made", "women")));
            assert!(s.shell.voices.iter().any(|v| v.id == "made"), "the user can still choose it");
            if closed {
                stash_current(&mut s);
                open_entry(&mut s, Some("/b/Moby.epub".into()), None);
            }
            assert_eq!(s.book.cast.women.as_deref(), Some(pick), "closed: {closed}");
            assert!(sample(&s, Role::Women).is_none());
        }
    }
}

#[test]
fn a_voice_picked_while_the_sample_is_saved_stays() {
    let mut s = picked_after(None);
    answer(&mut s, MAKE, Ok(take()));
    pick_role_voice(&mut s, Role::Women, "pro");
    answer(&mut s, "voices.import", Ok(info("old", "women")));
    assert_eq!(s.book.cast.women.as_deref(), Some("pro"));
}

#[test]
fn a_sample_asked_for_after_the_pick_becomes_the_voice() {
    let mut s = picked_after(Some("pro"));
    let first = s.queue.running().unwrap();
    s.queue.stopped(first);
    s.book.sampling = None;
    add(&mut s, Role::Women);
    answer(&mut s, MAKE, Ok(take()));
    answer(&mut s, "voices.import", Ok(info("old", "women")));
    assert_eq!(s.book.cast.women.as_deref(), Some("old"));
}

#[test]
fn the_speed_is_noted_for_the_model_that_made_the_sample() {
    let mut s = app();
    let id = text_waits(&mut s);
    add(&mut s, Role::Narrator);
    let asked_for = s.queue.items[1].preset.clone();
    design::models(&mut s, &["voxcpm"]);
    licence::demo(&mut s, true, true);
    frees(&mut s, id);
    s.shell.now += 10.0;
    answer(&mut s, MAKE, Ok(take()));
    let noted: Vec<&String> = s.book.rates.keys().filter(|preset| preset.starts_with("design")).collect();
    assert_eq!(noted, ["design voxcpm en"], "not {asked_for}");
    assert!(sent(&s, "voices.design_takes").is_object(), "an older take of Design may be gone for it");
}

#[test]
fn a_book_with_the_note_of_a_trial_build_is_not_read_in_the_voices_it_has() {
    let folder = store::Folder::new("book-note");
    let (mut s, _, book) = book_waits();
    let mut saved = books::tests::save(&mut s.queue, &folder);
    let items = saved["items"].as_array_mut().unwrap();
    items.retain(|i| i["id"] == book);
    items[0].as_object_mut().unwrap().remove("awaits");
    (items[0]["kind"], items[0]["params"][turn::AWAITS]) = (json!("book"), json!(["women"]));
    folder.write(&saved.to_string());
    s.queue = books::tests::load(&folder);
    s.shell.asked = Some(Vec::new());
    queue::pump(&mut s);
    assert_eq!((book_of(&s), asked(&s)), ((Failed, Some(women_not_made())), vec![]));
    pick_role_voice(&mut s, Role::Women, "pro");
    queue::retry(&mut s, book);
    queue::pump(&mut s);
    let sent = sent(&s, "book.start");
    assert_eq!((&sent["voices"]["women"], sent.get(turn::AWAITS)), (&json!("pro"), None));
}

#[test]
fn a_picked_voice_that_was_deleted_leaves_the_book_the_one_that_was_made() {
    let (mut s, _, _) = book_waits();
    pick_role_voice(&mut s, Role::Women, "pro");
    let last = s.queue.add(text("b"), 5.0);
    let book = s.queue.items.iter().find(|i| i.kind == Kind::Book).unwrap().id;
    s.queue.make_next(last);
    let sample = s.queue.items.iter().find(|i| i.kind == Kind::Role).unwrap().id;
    s.queue.make_next(sample);
    text_ends(&mut s);
    made(&mut s, "new");
    s.shell.voices.retain(|v| v.id != "pro");
    s.queue.make_next(book);
    text_ends(&mut s);
    s.speak = Default::default();
    queue::pump(&mut s);
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "new");
}

#[test]
fn a_picked_voice_that_was_deleted_lets_the_new_one_be_made_first() {
    let (mut s, _, book) = book_waits();
    pick_role_voice(&mut s, Role::Women, "pro");
    s.shell.voices.retain(|v| v.id != "pro");
    s.queue.make_next(book);
    text_ends(&mut s);
    assert_eq!((asked(&s), book_of(&s).0), (vec![MAKE], Waiting));
}

#[test]
fn a_sample_tried_again_becomes_the_voice() {
    let mut s = picked_after(None);
    let id = s.queue.running().unwrap();
    answer(&mut s, MAKE, Err(EngineError::new("internal", "No.")));
    pick_role_voice(&mut s, Role::Women, "pro");
    queue::retry(&mut s, id);
    queue::pump(&mut s);
    answer(&mut s, MAKE, Ok(take()));
    answer(&mut s, "voices.import", Ok(info("old", "women")));
    assert_eq!(s.book.cast.women.as_deref(), Some("old"));
}

#[test]
fn the_row_of_a_book_says_which_voice_it_waits_for() {
    let (mut s, sample, book) = book_waits();
    let said = |s: &AppState| turn::waits_for(s.queue.get(book).unwrap());
    let why = tf("book.play_new_voice", &[("role", &Role::Women.name())]);
    assert_eq!(said(&s), Some(tf("queue.waits_for", &[("why", &why)])));
    s.queue.voice_made(sample, "new");
    assert_eq!(said(&s), None);
    let narrator = |voice| [("narrator".to_owned(), books::Awaited { item: 99, voice })].into();
    for (voice, shown) in [(None, false), (Some("new".to_owned()), true)] {
        let item = s.queue.items.iter_mut().find(|i| i.id == book).unwrap();
        item.voice = "Sage".into();
        item.book.as_mut().unwrap().awaits = narrator(voice);
        let said = queue::view::book_meta(&s, s.queue.get(book).unwrap());
        assert_eq!(said.contains("Sage"), shown, "{said}");
    }
}

#[test]
fn a_voice_picked_after_the_engine_refused_the_book_is_the_one_it_is_read_with() {
    let (mut s, _, _) = book_waits();
    text_ends(&mut s);
    made(&mut s, "new");
    answer(&mut s, "book.start", Err(EngineError::new("busy", "Busy.")));
    pick_role_voice(&mut s, Role::Women, "pro");
    event(&mut s, "engine.status", json!({}));
    assert_eq!(asked(&s).iter().filter(|m| **m == "book.start").count(), 2);
    assert_eq!(sent(&s, "book.start")["voices"]["women"], "pro");
}

#[test]
fn a_sample_that_could_not_be_saved_can_be_made_again_for_its_book() {
    for engine_stops in [false, true] {
        let (mut s, sample, book) = book_waits();
        text_ends(&mut s);
        let wanted = sent(&s, MAKE);
        answer(&mut s, MAKE, Ok(take()));
        if engine_stops {
            engine_gone(&mut s);
            queue::pump(&mut s);
        } else {
            answer(&mut s, "voices.import", Err(EngineError::new("internal", "No.")));
        }
        assert_eq!((s.queue.get(sample).unwrap().status, book_of(&s).0), (Failed, Failed), "{engine_stops}");
        queue::retry(&mut s, sample);
        queue::retry(&mut s, book);
        queue::pump(&mut s);
        assert_eq!(sent(&s, MAKE), wanted);
        made(&mut s, "new");
        assert_eq!(sent(&s, "book.start")["voices"]["women"], "new");
    }
}

#[test]
fn a_voice_waits_with_the_gender_of_the_menu_and_the_row_warns_of_an_odd_one() {
    let _alone = crate::ui::CPU_HEAVY.write().unwrap_or_else(|e| e.into_inner());
    let mut s = app();
    three(&mut s);
    searched_with(&mut s, "female, teenager");
    let id = text_waits(&mut s);
    let (_, mut rt) = turn::tests::screen(s);
    rt.click("book-role-gen-men");
    rt.invalidate();
    rt.frame(0.1);
    assert!(rt.state.queue.items.iter().all(|i| i.kind != Kind::Role), "the menu asks first");
    rt.click("book-gender-female");
    rt.invalidate();
    rt.frame(0.1);
    let has = |rt: &rune::runtime::Runtime<AppState>, key: &str| {
        rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
    };
    assert_eq!(rt.state.queue.items.last().map(|i| (i.kind, i.status)), Some((Kind::Role, Waiting)));
    assert!(has(&rt, "book-role-odd-men") && has(&rt, "book-role-unqueue-men") && has(&rt, "book-role-waits-men"));
    assert!(!has(&rt, "book-role-gen-men"));
    rt.state.book.cast.genders.clear();
    frees(&mut rt.state, id);
    assert_eq!(sent(&rt.state, MAKE)["description"], "female, child", "as it was chosen in the menu");
}

#[test]
fn a_sample_cancelled_before_the_engine_refused_it_is_not_made_later() {
    let not_ready =
        |reason: &str| EngineError { reason: Some(reason.into()), ..EngineError::new("not_ready", "Later.") };
    for e in [EngineError::new("busy", "x"), not_ready("loading"), not_ready("paused")] {
        let mut s = app();
        add(&mut s, Role::Narrator);
        cancel(&mut s);
        answer(&mut s, MAKE, Err(e.clone()));
        event(&mut s, "models", json!({}));
        assert_eq!((states(&s)[0].1, making_voice(&s)), (Stopped, false), "{e:?}");
        assert_eq!(asked(&s), [MAKE, "voices.design_cancel"], "{e:?}");
    }
}

#[test]
fn a_take_that_cannot_be_saved_says_so_and_can_be_made_again() {
    let no_reference = json!({ "id": "t1", "clear": true, "path": "/d/t1/speech.wav", "duration_s": 4.0 });
    for (take, connected) in [(no_reference, true), (take(), false)] {
        let mut s = app();
        add(&mut s, Role::Narrator);
        let params = s.queue.items[0].params.clone();
        if connected {
            answer(&mut s, MAKE, Ok(take));
        } else {
            s.shell.asked = None;
            answered(&mut s, &Ok(take));
        }
        let item = &s.queue.items[0];
        assert_eq!((item.status, item.error.clone()), (Failed, Some(t("book.no_new_voice"))), "{connected}");
        assert_eq!((&item.params, toasts(&s)), (&params, vec![t("book.no_new_voice").as_str()]), "{connected}");
    }
}
