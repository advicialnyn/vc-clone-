use super::*;
use crate::ui::queue::{self, books::NewBook};
use crate::ui::{history, receivers, speak};

/// The key of `params` that brings [`Book::awaits`](queue::books::Book::awaits) to [`add`].
pub(super) const AWAITS: &str = "await_voices";

/// The voices that were made for the item's book are looked up in the engine's list.
pub(in crate::ui) fn needs_voices(item: &queue::Item) -> bool {
    item.book.as_ref().is_some_and(|b| !b.begun && !b.awaits.is_empty())
}

/// The voices that are still to be made for the item's book.
pub(in crate::ui) fn waits_for(item: &queue::Item) -> Option<String> {
    let book = item.book.as_ref()?;
    let missing = book.awaits.iter().filter(|(_, awaited)| awaited.voice.is_none());
    let roles: Vec<String> = missing.filter_map(|(id, _)| Role::from_id(id)).map(Role::name).collect();
    let why = tf("book.play_new_voice", &[("role", &roles.join(&t("common.list_separator")))]);
    (!roles.is_empty()).then(|| tf("queue.waits_for", &[("why", &why)]))
}

/// What Cancel does to the book, and to what waits for it.
pub(in crate::ui) fn cancel_help(s: &AppState, book: &str) -> String {
    let also = stops_too(s, book).map(|what| tf("book.cancel_also", &[("what", &what)]));
    std::iter::once(t("book.cancel_help")).chain(also).collect::<Vec<_>>().join("\n")
}

/// The chapters that wait for a turn of their own, and that Cancel of the book stops with it.
fn stops_too(s: &AppState, book: &str) -> Option<String> {
    let new = s.queue.more(book).filter(|i| !i.reads_again()).flat_map(|i| i.book.iter().flat_map(|b| &b.numbers));
    let new: BTreeSet<u32> = new.copied().collect();
    let again: Vec<&queue::Item> = s.queue.again(book).collect();
    let again = (!again.is_empty()).then(|| again_said(all_numbers(s, &again).as_deref(), usize::MAX));
    let new = (!new.is_empty()).then(|| new_said(&new.into_iter().collect::<Vec<_>>()));
    let said: Vec<String> = again.into_iter().chain(new).collect();
    (!said.is_empty()).then(|| said.join(" · "))
}

/// The draft's item, whatever became of it.
pub(super) fn of_draft(s: &AppState) -> Option<&queue::Item> {
    let d = s.book.draft.as_ref()?;
    s.queue.of_book(d.book_id.as_deref(), Some(&d.file.path))
}

pub(super) fn waits(s: &AppState) -> bool {
    of_draft(s).is_some_and(|i| i.status == Status::Waiting)
}

pub(super) fn starting(s: &AppState) -> bool {
    of_draft(s).is_some_and(|i| i.status == Status::Running)
}

/// The draft's book waits, or chapters of it wait to be read again.
pub(super) fn in_line(s: &AppState) -> bool {
    waits(s) || !starting(s) && again(s).any(|i| i.status == Status::Waiting)
}

/// The items that read chapters of the draft's book again.
fn again(s: &AppState) -> impl Iterator<Item = &queue::Item> {
    let id = s.book.draft.as_ref().and_then(|d| d.book_id.as_deref());
    id.into_iter().flat_map(|id| s.queue.again(id))
}

/// `only`: the chapters, all of them when `None`.
fn covers(item: &queue::Item, only: Option<&[u32]>) -> bool {
    let of_item = item.params["chapters"].as_array();
    let has = |c: &u32| of_item.is_none_or(|own| own.contains(&json!(c)));
    only.map_or(of_item.is_none(), |only| only.iter().all(has))
}

/// The chapter waits to be read again.
fn again_waits(s: &AppState, chapter: u32) -> Option<&queue::Item> {
    again(s).find(|i| i.status == Status::Waiting && covers(i, Some(&[chapter])))
}

/// The numbers that the chapter list of the draft gives to the chapters of `params`; `known` are the last ones, for a
/// draft that is not linked to its book yet.
fn numbers_now(s: &AppState, params: &Value, known: &[u32]) -> Vec<u32> {
    let chapters = params["chapters"].as_array().map(Vec::as_slice).unwrap_or_default();
    let drafted = s.book.draft.as_ref().map(|d| d.chapters.as_slice()).unwrap_or_default();
    let number = |(n, chapter): (usize, u64)| {
        let key = s.book.book_texts.get(chapter as usize).map(|b| &b.key);
        let place = key.and_then(|key| drafted.iter().position(|c| c.key() == *key));
        place.map(|at| at as u32 + 1).or(known.get(n).copied()).unwrap_or(chapter as u32 + 1)
    };
    chapters.iter().filter_map(Value::as_u64).enumerate().map(number).collect()
}

/// `None` stands for all chapters.
fn numbers(s: &AppState, item: &queue::Item) -> Option<Vec<u32>> {
    item.params["chapters"].as_array()?;
    let book = item.book.as_ref()?;
    let open = s.book.draft.as_ref().is_some_and(|d| d.book_id.is_some() && d.book_id == book.id);
    Some(if open || book.numbers.is_empty() {
        numbers_now(s, &item.params, &book.numbers)
    } else {
        book.numbers.clone()
    })
}

fn all_numbers(s: &AppState, items: &[&queue::Item]) -> Option<Vec<u32>> {
    let each: Option<Vec<Vec<u32>>> = items.iter().map(|i| numbers(s, i)).collect();
    let all: BTreeSet<u32> = each?.into_iter().flatten().collect();
    Some(all.into_iter().collect())
}

/// "Read again, chapters: 1, 4–9"; from `most` on, the list ends with "…".
fn again_said(numbers: Option<&[u32]>, most: usize) -> String {
    let list = numbers.map(|numbers| list_said(numbers, most));
    list.map_or_else(|| t("queue.reread_all"), |list| tf("queue.reread", &[("chapters", &list)]))
}

fn new_said(numbers: &[u32]) -> String {
    tf("queue.new_chapters", &[("chapters", &list_said(numbers, usize::MAX))])
}

fn list_said(numbers: &[u32], most: usize) -> String {
    let runs: Vec<&[u32]> = numbers.chunk_by(|a, b| a + 1 == *b).collect();
    let said = |run: &[u32]| match run {
        [first, _, .., last] => vec![format!("{first}–{last}")],
        few => few.iter().map(u32::to_string).collect(),
    };
    let mut list: Vec<String> = runs.into_iter().flat_map(said).collect();
    if list.len() > most {
        list.truncate(most);
        list.push("…".into());
    }
    list.join(&t("common.list_separator"))
}

/// Read again, or the mark of a chapter that waits for it.
pub(super) fn again_button(s: &AppState, p: Palette, chapter: u32) -> El {
    if let Some(item) = again_waits(s, chapter) {
        let mark = el().key(format!("book-again{chapter}")).size(28.0, 28.0).center();
        let said = format!("{}. {}", t("book.reread_chapter"), queue::view::where_it_waits(s, item.id));
        return mark.label(t("book.in_queue")).help(said).child(status_dot(p, Tone::Accent, false));
    }
    let mut help = t("book.reread_chapter");
    if queue::waits_turn(s) {
        help = format!("{help}\n{}", t("speak.add_to_queue"));
    }
    let read = move |s: &mut AppState| reread(s, None, Some(vec![chapter]));
    small_icon(p, format!("book-redo{chapter}"), &icons::REFRESH, &help, read)
}

/// The chapters that wait to be read again: one line, however many they are.
pub(super) fn again_line(s: &AppState, p: Palette) -> Option<El> {
    let items: Vec<&queue::Item> = again(s).collect();
    let first = items.iter().find(|i| i.status == Status::Waiting);
    let place = first.map_or_else(|| t("book.status_paused"), |i| queue::view::where_it_waits(s, i.id));
    let chapters = all_numbers(s, &items);
    let said = |most| format!("{} · {place}", again_said(chapters.as_deref(), most));
    let line = text(said(12)).key("book-again-line").help(said(usize::MAX)).font(ty::CAPTION).color(p.text_dim).wrap();
    let end = match items.as_slice() {
        [] => return None,
        [only] => {
            let id = only.id;
            let remove = Button::new(t("queue.remove")).key("book-again-remove").help(t("queue.remove_again_help"));
            remove.on_press(move |s: &mut AppState| s.queue.remove(id))
        }
        _ => Button::new(t("train.open_queue"))
            .key("book-again-queue")
            .on_press(|s: &mut AppState| shell::set_screen(s, Screen::Queue)),
    };
    let end = end.ghost().small().build(p);
    Some(row().w_full().gap(8.0).center_y().child(line.grow(1.0).min_w(0.0)).child(end))
}

/// The book as last heard of; `chapter_list` is empty for one that is not loaded.
pub(super) fn summary<'a>(s: &'a AppState, id: &str) -> Option<&'a BookSummary> {
    s.book.project.iter().chain(&s.book.aside).chain(&s.book.recent).find(|b| b.id == id)
}

fn summary_of<'a>(s: &'a AppState, item: &queue::Item) -> Option<&'a BookSummary> {
    summary(s, item.book.as_ref()?.id.as_deref()?)
}

/// `b` becomes the book on show; the one there stays loaded while the draft is linked to it.
pub(super) fn show(book: &mut BookState, b: BookSummary) {
    let of_draft = book.draft.as_ref().and_then(|d| d.book_id.as_deref());
    let old = book.project.take().filter(|old| old.id != b.id && of_draft == Some(old.id.as_str()));
    if old.is_some() || book.aside.as_ref().is_some_and(|a| a.id == b.id) {
        book.aside = old;
    }
    book.project = Some(b);
}

/// As [`show`], but never in place of a book that is being read.
pub(super) fn load(book: &mut BookState, b: BookSummary) {
    if book.project.as_ref().is_some_and(|p| p.status == "running" && p.id != b.id) {
        book.aside = Some(b);
    } else {
        show(book, b);
    }
}

/// Puts the draft's book in line; it starts at once when nothing is made and nothing waits.
pub(super) fn add(s: &mut AppState, step: Step, mut params: Value, chapters: Option<Value>, audio_s: f32) {
    if step == Step::Reread {
        let only: Option<Vec<u32>> = serde_json::from_value(params["chapters"].clone()).ok();
        if again(s).any(|i| i.status == Status::Waiting && covers(i, only.as_deref())) {
            return;
        }
        let new = |i: &&queue::Item| i.params["chapters"] == params["chapters"];
        let held: Vec<u64> = again(s).filter(new).map(|i| i.id).collect();
        held.into_iter().for_each(|id| s.queue.remove(id));
    } else if waits(s) || starting(s) {
        return;
    }
    let Some(d) = s.book.draft.as_ref() else { return };
    let voice = role_voice(s, Role::Narrator);
    let numbers = match (step, &chapters) {
        (Step::Reread, _) => numbers_now(s, &params, &[]),
        (Step::Add, Some(Value::Array(new))) => {
            new.iter().filter_map(|c| c["number"].as_u64()).map(|n| n as u32).collect()
        }
        _ => Vec::new(),
    };
    let awaits = params.as_object_mut().and_then(|p| p.remove(AWAITS));
    let new = NewBook {
        step,
        id: d.book_id.clone().filter(|_| step != Step::Start),
        source: Some(d.file.path.clone()),
        title: book_title(d),
        voice_id: voice.map(|v| v.id.clone()).unwrap_or_default(),
        voice: voice.map(|v| v.name.clone()).unwrap_or_default(),
        lang: book_language(s),
        preset: preset(s, Job::Book),
        params,
        chapters,
        audio_s: audio_s / s.speak.speed.max(0.5),
        awaits: awaits.and_then(|awaits| serde_json::from_value(awaits).ok()).unwrap_or_default(),
        numbers,
    };
    let id = s.queue.put_book(new, history::now_unix());
    queue::pump(s);
    if s.queue.running() == Some(id) {
        if step == Step::Start {
            shell::stop_audio(s);
        }
    } else if s.queue.get(id).is_some_and(|i| i.status == Status::Waiting) {
        queue::say_added(s);
    }
}

/// The draft's book, as far as it is loaded: Resume follows what the Book screen shows for it.
fn is_open(s: &AppState, item: &queue::Item) -> bool {
    let id = item.book.as_ref().and_then(|b| b.id.as_deref());
    id.is_some() && linked(s).map(|b| b.id.as_str()) == id
}

pub(in crate::ui) fn resume(s: &mut AppState, item: &queue::Item) {
    if is_open(s, item) && !item.reads_more() {
        return read_book(s);
    }
    s.queue.go_on(item.id);
    queue::pump(s);
    if s.queue.get(item.id).is_some_and(|i| i.status == Status::Waiting) {
        queue::say_added(s);
    }
}

/// Why the row's Resume is off.
pub(in crate::ui) fn cannot_resume(s: &AppState, item: &queue::Item) -> Option<String> {
    if item.reads_more() {
        return cannot_go_on(s, item);
    }
    let id = item.book.as_ref()?.id.as_deref();
    let of_draft = id.is_some() && s.book.draft.as_ref().and_then(|d| d.book_id.as_deref()) == id;
    let ready = matches!(s.shell.engine, EngineStatus::Ready { .. });
    let opening = s.book.link_req.is_some() || s.book.relink;
    cannot_go_on(s, item)
        .or_else(|| (of_draft && !ready).then(|| start_blocker(s)).flatten())
        .or_else(|| (of_draft && opening).then(|| t("modules.busy_opening")))
        .or_else(|| is_open(s, item).then(|| read_blocker(s)).flatten())
}

/// What Resume changes for the item's book.
pub(in crate::ui) fn notice(s: &AppState, item: &queue::Item) -> Option<String> {
    let resumes =
        item.status == Status::Paused && !item.reads_more() && is_open(s, item) && cannot_resume(s, item).is_none();
    other_voice(s).filter(|_| resumes)
}

/// Asks the engine for what the item's turn needs. False when the item did not start.
pub(in crate::ui) fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    let Some(book) = &item.book else { return false };
    if let Some(why) = cannot_go_on(s, item) {
        fail(s, item.id, why);
        return false;
    }
    let step = if book.begun { Step::Resume } else { book.step };
    let mut params = item.params.clone();
    if needs_voices(item) {
        if !shell::voices_listed(s) {
            if !shell::voices_loading(s) {
                fail(s, item.id, t("train.voices_failed"));
            }
            return false;
        }
        if let Some(sample) = samples::first_awaited(s, book) {
            s.queue.make_next(sample);
            return false;
        }
        if let Err(why) = fill_voices(s, book, &mut params) {
            fail(s, item.id, why);
            return false;
        }
        let narrator = params["voice_id"].as_str().and_then(|id| s.shell.voices.iter().find(|v| v.id == id));
        let narrator = narrator.map(|v| (v.id.clone(), v.name.clone()));
        s.queue.voices_made(item.id, params.clone(), narrator);
    }
    if book.begun {
        params = json!({ "id": book.id });
    } else if matches!(step, Step::Start | Step::Add) {
        let Some(chapters) = s.queue.chapters(item) else {
            fail(s, item.id, t("queue.book_text_gone"));
            return false;
        };
        params["chapters"] = (*chapters).clone();
        if step == Step::Start {
            // A start the engine took before the app could note it goes on with the same book.
            params["ref"] = json!(book.text.as_deref().and_then(Path::file_stem).map(|name| name.to_string_lossy()));
        }
        s.queue.keep_chapters(item.id, chapters);
    }
    let Some(req) = shell::request(s, step.method(), params) else { return false };
    let b = &mut s.book;
    b.run_preset = Some(item.preset.clone());
    (b.m4b_making, b.memory_wait, b.cast_stage, b.stopping) = (false, None, None, None);
    match step {
        Step::Start => b.start_req = Some(req),
        Step::Add => b.add_req = Some(req),
        Step::Resume => b.resume_req = Some(req),
        Step::Reread => b.reread_req = Some(req),
    }
    receivers::begin(s);
    true
}

/// Puts in the voices that the book waited for. One that was not made is replaced only by the user's own pick.
fn fill_voices(s: &AppState, book: &queue::books::Book, params: &mut Value) -> Result<(), String> {
    for (id, awaited) in &book.awaits {
        let Some(role) = Role::from_id(id) else { continue };
        let picked = book.source.as_deref().and_then(|path| samples::picked(s, path, role));
        let made = awaited.voice.clone().filter(|id| s.shell.voices.iter().any(|v| v.id == *id));
        let voice = picked.or(made);
        let Some(voice) = voice else { return Err(tf("queue.voice_not_made", &[("role", &role.name())])) };
        match role {
            Role::Narrator => params["voice_id"] = json!(voice),
            _ => params["voices"][role.id()] = json!(voice),
        }
    }
    Ok(())
}

/// Why the item's book cannot be read now: it goes on only in the mode it was started in.
pub(in crate::ui) fn cannot_go_on(s: &AppState, item: &queue::Item) -> Option<String> {
    let b = summary_of(s, item)?;
    let commercial = licence::made_commercially(s, b).then(|| t("licence.commercial_book"));
    commercial.or_else(|| licence::personal_only(s, Item::Book(b)))
}

fn fail(s: &mut AppState, id: u64, why: String) {
    s.queue.failed(id, why.clone());
    shell::toast(s, Tone::Danger, why);
}

fn running(s: &AppState) -> Option<queue::Item> {
    s.queue.running().and_then(|id| s.queue.get(id)).filter(|i| i.book.is_some()).cloned()
}

pub(super) fn started(s: &mut AppState, result: &Result<Value, protocol::EngineError>) {
    let st = match result.clone().and_then(protocol::parse_result::<BookStarted>) {
        Ok(st) => st,
        Err(e) => return refused(s, &e),
    };
    let Some(item) = running(s) else { return };
    let Some(job) = st.job else { return already_read(s, &item, &st.id) };
    let chapters = s.queue.chapters(&item);
    let chapters = chapters.as_ref().and_then(|c| c.as_array()).map(Vec::as_slice).unwrap_or_default();
    let said = |c: &Value, key: &str| c[key].as_str().unwrap_or_default().to_owned();
    let rows: Vec<BookChapterRow> = chapters
        .iter()
        .enumerate()
        .map(|(i, c)| BookChapterRow {
            index: i as u32,
            title: said(c, "title"),
            words: said(c, "text").split_whitespace().count() as u32,
            status: "waiting".into(),
            ..Default::default()
        })
        .collect();
    let source = item.book.as_ref().and_then(|b| b.source.clone());
    if let Some(d) = s.book.draft.as_mut().filter(|d| Some(&d.file.path) == source.as_ref()) {
        d.book_id = Some(st.id.clone());
        s.book.book_texts = book_texts(&json!(chapters));
    }
    let book = BookSummary {
        id: st.id.clone(),
        title: item.text.clone(),
        language: Some(item.lang.clone()),
        voice_id: Some(item.voice_id.clone()),
        voices: serde_json::from_value(item.params["voices"].clone()).unwrap_or_default(),
        status: "running".into(),
        job: Some(job),
        chapters: rows.len() as u32,
        words: rows.iter().map(|r| r.words).sum(),
        folder: st.folder,
        source: source.and_then(|path| path.to_str().map(str::to_owned)),
        licence: licence::label(s),
        chapter_list: rows,
        ..Default::default()
    };
    show(&mut s.book, book);
    s.queue.book_begun(item.id, &st.id);
    if s.book.draft.as_ref().is_some_and(|d| d.book_id.as_ref() == Some(&st.id)) {
        link_book(s);
    } else if result.as_ref().is_ok_and(|v| v["existing"] == true) {
        ask_book(s, &st.id);
    }
    speak::job_notes(s, st.accent_note.as_deref(), st.reference_note.as_deref());
    request_list(s);
}

/// The engine took an earlier `book.start` of the item and finished the book, but the app never got the answer.
fn already_read(s: &mut AppState, item: &queue::Item, id: &str) {
    s.queue.book_begun(item.id, id);
    let source = item.book.as_ref().and_then(|b| b.source.as_ref());
    if let Some(d) = s.book.draft.as_mut().filter(|d| Some(&d.file.path) == source) {
        d.book_id = Some(id.to_owned());
    }
    let failed = protocol::EngineError::new("internal", t("book.stopped_error"));
    match shell::request(s, "book.get", json!({ "id": id, "text": true })) {
        Some(req) => s.book.check_req = Some((req, failed)),
        None => refused(s, &failed),
    }
}

pub(super) fn resumed(s: &mut AppState, result: &Result<Value, protocol::EngineError>) {
    let st = match result.clone().and_then(protocol::parse_result::<BookStarted>) {
        Ok(st) => st,
        Err(e) => return refused_or_check(s, e),
    };
    if s.book.project.as_ref().is_none_or(|p| p.id != st.id) {
        let book = summary(s, &st.id).cloned().unwrap_or_else(|| BookSummary {
            id: st.id.clone(),
            title: running(s).map(|i| i.text).unwrap_or_default(),
            folder: st.folder.clone(),
            ..Default::default()
        });
        let known = !book.chapter_list.is_empty();
        show(&mut s.book, book);
        if !known {
            ask_book(s, &st.id);
        }
    }
    let item = running(s);
    if let Some(p) = s.book.project.as_mut() {
        (p.status, p.job, p.error, p.interrupted) = ("running".into(), st.job, None, false);
        if let Some(item) = item.as_ref().filter(|i| i.book.as_ref().is_some_and(|b| !b.begun)) {
            let after = Readers::of(p).after(&item.params);
            (p.voice_id, p.voices) = (after.narrator, after.voices);
        }
    }
    if let Some(item) = item {
        s.queue.book_begun(item.id, &st.id);
    }
    speak::job_notes(s, st.accent_note.as_deref(), st.reference_note.as_deref());
}

/// The book has its new chapters, or old ones are to be read again: it reads on.
pub(super) fn changed(s: &mut AppState, result: &Result<Value, protocol::EngineError>) {
    match result.clone().and_then(protocol::parse_result::<BookSummary>) {
        Ok(b) => {
            let id = b.id.clone();
            show(&mut s.book, b);
            request_list(s);
            read_on(s, id);
        }
        Err(e) => refused_or_check(s, e),
    }
}

fn read_on(s: &mut AppState, id: String) {
    let Some(item) = running(s) else { return };
    s.queue.book_begun(item.id, &id);
    if s.book.draft.as_ref().is_some_and(|d| d.book_id.as_deref() == Some(id.as_str())) {
        link_book(s);
    }
    s.book.resume_req = shell::request(s, "book.resume", json!({ "id": id }));
}

/// The engine gives no reason when the book is finished already, or has the chapters since a try whose answer never
/// came: the book itself tells.
fn refused_or_check(s: &mut AppState, e: protocol::EngineError) {
    let asks = |i: &queue::Item| {
        let book = i.book.as_ref()?;
        let unheard = book.begun || book.step == Step::Resume || book.step == Step::Add && i.starts > 1;
        book.id.clone().filter(|_| unheard)
    };
    let id = running(s).filter(|_| e.code == "bad_request" && e.reason.is_none()).and_then(|i| asks(&i));
    match id.and_then(|id| shell::request(s, "book.get", json!({ "id": id, "text": true }))) {
        Some(req) => s.book.check_req = Some((req, e)),
        None => refused(s, &e),
    }
}

pub(super) fn checked(s: &mut AppState, result: &Result<Value, protocol::EngineError>, e: &protocol::EngineError) {
    let Some(item) = running(s) else { return };
    let (Ok(v), Ok(b)) = (result, result.clone().and_then(protocol::parse_result::<BookSummary>)) else {
        return refused(s, e);
    };
    let Some(book) = &item.book else { return };
    if book.begun || book.step == Step::Resume {
        if b.status != "done" {
            return refused(s, e);
        }
        s.queue.book_done(item.id, b.totals.audio_s, b.totals.elapsed_s);
        if s.book.draft.as_ref().is_some_and(|d| d.book_id.as_ref() == Some(&b.id)) {
            s.book.book_texts = book_texts(&v["chapter_list"]);
        }
        return load(&mut s.book, b);
    }
    let keys = |list: &Value| -> HashSet<u64> {
        let rows = list.as_array().map(Vec::as_slice).unwrap_or_default();
        rows.iter().map(|c| text_key(c["text"].as_str().unwrap_or_default())).collect()
    };
    let wanted = s.queue.chapters(&item).map(|c| keys(&c)).unwrap_or_default();
    if wanted.is_empty() || !wanted.is_subset(&keys(&v["chapter_list"])) {
        return refused(s, e);
    }
    let id = b.id.clone();
    show(&mut s.book, b);
    read_on(s, id);
}

fn refused(s: &mut AppState, e: &protocol::EngineError) {
    match running(s) {
        Some(item) if speak::engine_not_free(s, item.id, e) => s.queue.refuse(item.id),
        Some(item) => fail(s, item.id, friendly(e)),
        None => shell::toast(s, Tone::Danger, friendly(e)),
    }
}

pub(super) enum End<'a> {
    Done(&'a protocol::BookTotals),
    Paused,
    Cancelled,
    Failed(String),
}

pub(super) fn ended(s: &mut AppState, book: &str, end: End) {
    let its = |i: &&queue::Item| i.status == Status::Running;
    let Some(id) = s.queue.of_book(Some(book), None).filter(its).map(|i| i.id) else { return };
    match end {
        End::Done(totals) => s.queue.book_done(id, totals.audio_s, totals.elapsed_s),
        End::Paused => s.queue.book_paused(id, false),
        End::Cancelled => {
            s.queue.stopped(id);
            cancelled(s, book);
        }
        End::Failed(why) => {
            s.queue.failed(id, why);
            s.queue.hold_again(book);
        }
    }
}

/// All that waits for the book is cancelled with it.
pub(super) fn cancelled(s: &mut AppState, book: &str) {
    let also = stops_too(s, book);
    s.queue.stop_book(book);
    if let Some(what) = also {
        shell::toast(s, Tone::Neutral, tf("book.cancelled_also", &[("what", &what)]));
    }
}

pub(super) fn engine_gone(s: &mut AppState) {
    if let Some(item) = running(s) {
        s.queue.cut_off(item.id, t("queue.engine_stopped"));
    }
}

/// The engine reads this book, whoever asked for it.
pub(super) fn heard(s: &mut AppState, id: &str) {
    let unsent = |i: &queue::Item| i.book.as_ref().is_some_and(|b| !b.begun && b.step != Step::Resume);
    if s.queue.running().is_some() || s.queue.of_book(Some(id), None).is_some_and(unsent) {
        return;
    }
    let Some(mut b) = summary(s, id).cloned() else {
        if s.book.list_req.is_none() {
            request_list(s);
        }
        return;
    };
    match s.queue.of_book(Some(id), None).map(|i| i.id) {
        Some(item) => s.queue.goes_on(item, id),
        None => {
            let voice_id = b.voice_id.clone().unwrap_or_default();
            let voice = s.shell.voices.iter().find(|v| v.id == voice_id).map(|v| v.name.clone()).unwrap_or_default();
            let new = NewBook {
                step: Step::Resume,
                id: None,
                source: b.source.as_ref().map(PathBuf::from).filter(|path| path.is_absolute()),
                title: b.title.clone(),
                voice_id,
                voice,
                lang: b.language.clone().unwrap_or_default(),
                preset: String::new(),
                params: json!({ "id": id }),
                chapters: None,
                audio_s: b.totals.est_audio_s.unwrap_or_default(),
                awaits: Default::default(),
                numbers: Vec::new(),
            };
            s.queue.adopt(id, new, history::now_unix());
        }
    }
    (b.status, b.interrupted, b.error) = ("running".into(), false, None);
    let known = !b.chapter_list.is_empty();
    show(&mut s.book, b);
    if !known {
        ask_book(s, id);
    }
}

/// What became of the paused books while the app did not hear of them.
pub(super) fn listed(s: &mut AppState) {
    let its = |i: &queue::Item| {
        let book = i.book.as_ref().filter(|_| i.status == Status::Paused)?;
        let b = s.book.recent.iter().find(|b| Some(&b.id) == book.id.as_ref())?;
        Some((i.id, book.interrupted, i.reads_more(), b.clone()))
    };
    let paused: Vec<_> = s.queue.items.iter().filter_map(its).collect();
    for (id, interrupted, more, b) in paused {
        match b.status.as_str() {
            "done" if more => s.queue.release(&b.id),
            "cancelled" => s.queue.stop_book(&b.id),
            _ if more => {}
            "done" => s.queue.book_done(id, b.totals.audio_s, b.totals.elapsed_s),
            "error" => s.queue.failed(id, b.error.as_ref().map_or_else(|| t("book.stopped_error"), friendly)),
            "paused" if b.interrupted != interrupted => s.queue.book_paused(id, b.interrupted),
            _ => {}
        }
    }
    if let Some(id) = s.book.recent.iter().find(|b| b.status == "running").map(|b| b.id.clone()) {
        heard(s, &id);
    }
}

/// The seconds of speech an item has still to make.
pub(in crate::ui) fn left_s(s: &AppState, item: &queue::Item) -> f32 {
    let begun = item.book.as_ref().is_some_and(|b| b.begun);
    let totals = summary_of(s, item).filter(|b| begun && b.totals.audio_s > 0.0).map(|b| &b.totals);
    let left = totals.and_then(|tot| Some((tot.est_audio_s? - tot.audio_s).max(0.0)));
    left.or_else(|| item.book.as_ref().map(|b| b.audio_s)).unwrap_or_default()
}

pub(in crate::ui) fn open(s: &mut AppState, item: &queue::Item) {
    let Some(book) = &item.book else { return };
    let id = book.id.clone().filter(|id| summary(s, id).is_some());
    shell::set_screen(s, Screen::Speak);
    open_entry(s, book.source.clone(), id);
}

/// The chapters that only this item of the book brings.
fn own_chapters(s: &AppState, item: &queue::Item) -> Option<String> {
    let book = item.book.as_ref().filter(|b| !b.begun)?;
    match book.step {
        Step::Reread => Some(again_said(numbers(s, item).as_deref(), usize::MAX)),
        Step::Add if !book.numbers.is_empty() => Some(new_said(&book.numbers)),
        _ => None,
    }
}

/// The item's state as the Book screen says it, and the time left where it shows one.
pub(in crate::ui) fn state(s: &AppState, item: &queue::Item) -> (String, Option<String>) {
    if let Some(what) = own_chapters(s, item).filter(|_| item.status != Status::Running) {
        let word = match item.status {
            Status::Paused => Some(t("book.status_paused")),
            Status::Stopped => Some(t("book.status_cancelled")),
            _ => None,
        };
        return (word.into_iter().chain([what]).collect::<Vec<_>>().join(" · "), None);
    }
    let b = summary_of(s, item);
    match (item.status, b) {
        (Status::Running, Some(b)) if b.status == "running" => match s.book.stopping {
            Some("pause") => (t("book.pausing"), None),
            Some(_) => (t("book.cancelling"), None),
            None if s.book.memory_wait.is_some() => (t("book.memory_wait"), None),
            None => (progress_label(s, b), time_left(s, b)),
        },
        (Status::Running, _) => (t("book.starting"), None),
        (Status::Paused, _) => {
            let interrupted = item.book.as_ref().is_some_and(|b| b.interrupted);
            let word = if interrupted { t("book.status_interrupted") } else { t("book.status_paused") };
            let read = b.filter(|b| b.chapters > 0).map(|b| progress_label(s, b));
            (std::iter::once(word).chain(read).collect::<Vec<_>>().join(" · "), None)
        }
        (Status::Stopped, _) => (t("book.status_cancelled"), None),
        (Status::Waiting | Status::Done | Status::Failed, _) => (String::new(), None),
    }
}

/// "3 computers", while the Book screen says it.
pub(in crate::ui) fn computers(s: &AppState) -> Option<String> {
    let b = &s.book;
    let reads = b.stopping.is_none() && b.memory_wait.is_none() && b.cast_stage.is_none() && !b.m4b_making;
    receivers::computers(s).filter(|_| reads)
}

/// How much of the book being read is made: 0 to 1.
pub(in crate::ui) fn fraction(s: &AppState, item: &queue::Item) -> Option<f32> {
    summary_of(s, item).filter(|b| b.status == "running").map(|b| read_part(s, b))
}

/// Pause and Cancel work: the engine has the book and is not stopping it already.
pub(in crate::ui) fn can_stop(s: &AppState, item: &queue::Item) -> bool {
    let read = s.book.resume_req.is_none() && s.book.stopping.is_none();
    read && summary_of(s, item).is_some_and(|b| b.status == "running")
}

/// The book of the scene is the running item.
pub(super) fn demo_running(s: &mut AppState) {
    let status = s.book.project.as_mut().map(|b| std::mem::replace(&mut b.status, "paused".into()));
    add(s, Step::Resume, json!({}), None, 60.0);
    if let (Some(book), Some(status)) = (s.book.project.as_mut(), status) {
        book.status = status;
        let (id, item) = (book.id.clone(), of_draft(s).map(|i| i.id));
        item.into_iter().for_each(|item| s.queue.goes_on(item, &id));
    }
}

#[cfg(test)]
pub(super) mod tests;
