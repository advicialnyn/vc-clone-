use super::*;
use crate::ui::queue::jobs::{self, Maker, NewJob, Question, Row};
use crate::ui::queue::{self, Kind, Status};
use crate::ui::speed::Rate;
use crate::ui::{book, design, history, receivers, setuprun, train};
use serde::{Deserialize, Serialize};

pub(in crate::ui) static MAKER: Maker = Maker {
    methods: &["redub.dub", "redub.render", "redub.transcribe", "redub.tracks", "redub.tracks_export"],
    label: || t("tab.redub"),
    begin,
    cancel,
    left,
    row,
    asks: |item| {
        let lost = if notes(item).lines.is_some() { t("queue.remove_lines") } else { t("queue.remove_tracks") };
        item.needed().then(|| Question::remove(lost))
    },
    pauses: None,
    not_again: |_, _| None,
};

/// What the tab notes on its item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Notes {
    mode: RedubMode,
    /// The language of a dub.
    to: Option<String>,
    audio_s: f32,
    /// The source was made in Personal mode.
    personal: bool,
    /// Made lines, as last edited, once the tab does not hold them.
    lines: Option<SavedText>,
    /// The item whose lines it is made of.
    lines_of: Option<u64>,
    /// Split tracks that were not opened yet. Their folder is `tracks/<id>` in the data folder.
    tracks: Option<editor::Project>,
    /// Size and time of change of the recording that was split.
    stamp: Option<(u64, u64)>,
}

fn notes(item: &queue::Item) -> Arc<Notes> {
    item.job.as_ref().map(|job| job.about.read()).unwrap_or_default()
}

fn source_of(item: &queue::Item) -> &Path {
    item.job.as_ref().and_then(|job| job.source.as_deref()).unwrap_or(Path::new(""))
}

fn makes(item: &queue::Item, method: &str) -> bool {
    item.job.as_ref().is_some_and(|job| job.method == method)
}

/// The engine makes a video with subtitles beside a book that it reads, so such a job does not wait for the book.
fn beside_a_book(s: &AppState) -> bool {
    s.redub.mode == RedubMode::Subtitles
        && s.redub.kept_segments().next().is_some()
        && s.book.running()
        && !(s.redub.busy()
            || train::is_training(s)
            || book::finding_speakers(s)
            || s.speak.is_generating()
            || design::generating(s)
            || setuprun::running(s))
}

/// A job added now waits its turn.
pub(in crate::ui) fn waits(s: &AppState) -> bool {
    queue::waits_turn(s) && !beside_a_book(s)
}

/// Makes the job of the open file now, or puts it in line. `to`: the language of a dub or a translation.
pub(super) fn add(s: &mut AppState, (method, params): protocol::Request, lang: String, to: Option<String>) {
    let Some(src) = s.redub.file.clone() else { return };
    let mode = s.redub.mode;
    let voice = params.get("voice_id").and(shell::active_voice(s)).cloned();
    let personal = if method == "redub.tracks_export" { editor::personal(s) } else { source_is_personal(s) };
    let kind = match method {
        "redub.transcribe" => "text",
        "redub.tracks" => "split",
        _ if params["review"] == true => "review",
        _ => "sound",
    };
    let lines_of = params.get("segments").and(s.redub.lines_item);
    let new = NewJob {
        kind: Kind::Dub,
        title: src.name,
        voice_id: voice.as_ref().map(|v| v.id.clone()).unwrap_or_default(),
        voice: voice.map(|v| v.name).unwrap_or_default(),
        lang,
        preset: format!("edit {} {kind}", mode_key(mode)),
        method,
        params,
        source: Some(src.path),
        about: json!(Notes { mode, to, audio_s: source_duration(s), personal, lines_of, ..Default::default() }),
        chapters: None,
    };
    keep_lines(s);
    s.redub.error = None;
    if beside_a_book(s) {
        let item = new.item(0, history::now_unix());
        let sent = send(s, &item, None);
        if let Some(run) = &mut s.redub.run {
            run.unlisted = Some(Arc::new(item));
        }
        if !sent {
            shell::toast(s, Tone::Danger, shell::engine_down(s, t("redub.no_engine")));
            return;
        }
    } else {
        let id = jobs::add(s, new);
        if s.queue.running() != Some(id) {
            return;
        }
    }
    s.redub.result = None;
    if matches!(method, "redub.transcribe" | "redub.dub") {
        s.redub.clear_text();
    }
    if method != "redub.tracks_export" {
        stop_play(s);
    }
}

fn left(s: &AppState, item: &queue::Item) -> (Option<Rate>, f32) {
    let (rate, audio_s) = (book::rate_of(s, &item.preset), notes(item).audio_s);
    let run = s.redub.run.as_ref().filter(|run| run.item == Some(item.id));
    let made = match (rate, run) {
        (Some(Rate::Measured(rate)), Some(run)) => (s.shell.now - run.started) as f32 / rate,
        _ => 0.0,
    };
    (rate, (audio_s - made).max(0.0))
}

fn begin(s: &mut AppState, item: &queue::Item) -> bool {
    if !item.voice_id.is_empty() && shell::voices_loading(s) {
        return false;
    }
    if let Some(why) = cannot_make(s, item) {
        jobs::fail(s, item.id, why.clone());
        show_error(s, source_of(item), why);
        return false;
    }
    send(s, item, Some(item.id))
}

fn send(s: &mut AppState, item: &queue::Item, listed: Option<u64>) -> bool {
    let Some(job) = &item.job else { return false };
    let mut params = item.params.clone();
    if job.method == "redub.tracks" {
        params["keep"] = json!(tracks_in_use(s));
    }
    let Some(req) = shell::request(s, job.method, params) else { return false };
    s.redub.run = Some(Run {
        req,
        started: shell::clock_now(s),
        item: listed,
        file: source_of(item).to_path_buf(),
        name: item.text.clone(),
        voice_id: item.voice_id.clone(),
        voice: item.voice.clone(),
        mode: notes(item).mode,
        transcribes: job.method == "redub.transcribe",
        ..Default::default()
    });
    if listed.is_some() {
        receivers::begin(s);
    }
    true
}

/// Why the item cannot be made now, in the words of the tab. What the engine alone knows it says itself.
fn cannot_make(s: &AppState, item: &queue::Item) -> Option<String> {
    let notes = notes(item);
    let voice = s.shell.voices.iter().find(|v| v.id == item.voice_id);
    let lacks = |id: &str| !setuprun::has(s, id);
    let missing = match notes.mode {
        _ if makes(item, "redub.transcribe") => None,
        RedubMode::Dub if makes(item, "redub.dub") && lacks("translation") => Some(t("redub.dub_needs_translation")),
        RedubMode::Convert => convert_lacks(s, voice),
        RedubMode::Tracks if lacks("tracks") => Some(t("redub.tracks_need_module")),
        _ => None,
    };
    let personal = notes.personal || file_is_personal(s, source_of(item));
    let model = item.params["model"].as_str();
    let refused = (!makes(item, "redub.transcribe"))
        .then(|| licence::personal_only(s, Item::Result { personal }))
        .flatten()
        .or_else(|| (notes.mode == RedubMode::Tracks).then(|| licence::personal_only(s, Item::Module("tracks")))?)
        .or_else(|| licence::personal_only(s, Item::Voice(voice?)).map(|_| t("licence.choose_voice")))
        .or_else(|| licence::personal_only(s, Item::Model(model?)));
    let deleted = !item.voice_id.is_empty() && voice.is_none();
    deleted
        .then(|| tf("redub.voice_gone", &[("voice", &item.voice)]))
        .or(missing)
        .or(refused)
        .or_else(|| (!s.shell.scripted()).then(|| gone(item))?)
}

/// The recording and the photos have to be where they were.
fn gone(item: &queue::Item) -> Option<String> {
    let images = item.params["images"].as_array().map(Vec::as_slice).unwrap_or_default();
    let images = images.iter().filter_map(|image| image["path"].as_str()).map(Path::new);
    let source = item.params.get("path").map(|_| source_of(item));
    let lost = |path: &&Path| !FullPath::full(path).is_ok_and(|path| path.is_file());
    let lost = source.into_iter().chain(images).find(lost)?;
    let name = lost.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Some(tf("redub.file_gone", &[("name", &name)]))
}

pub(in crate::ui) fn cancel(s: &mut AppState) {
    let Some(run) = &mut s.redub.run else { return };
    let (job, item) = (run.job.clone(), run.item);
    let Some(job) = job else {
        run.cancel = true;
        return;
    };
    shell::request(s, "redub.cancel", json!({ "job": job }));
    s.redub.run = None;
    if let Some(id) = item {
        jobs::end(s, id, |q| q.stopped(id));
    }
}

fn show_error(s: &mut AppState, file: &Path, why: String) {
    if s.redub.open_file() == Some(file) {
        s.redub.error = Some(why);
    }
}

fn fail(s: &mut AppState, run: &Run, why: String) {
    show_error(s, &run.file, why.clone());
    match run.item {
        Some(id) => jobs::fail(s, id, why),
        None => shell::toast(s, Tone::Danger, why),
    }
}

fn not_made(s: &mut AppState, run: &Run, e: &EngineError) {
    let why = friendly_error(e);
    if run.cancel || e.code == "cancelled" {
        if let Some(id) = run.item {
            jobs::end(s, id, |q| q.stopped(id));
        }
    } else if let Some(id) = run.item {
        if jobs::not_made(s, id, e, why.clone()) {
            show_error(s, &run.file, why);
        }
    } else {
        fail(s, run, why);
    }
}

pub(super) fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    let split = |ev: &protocol::Event| ev.event == "redub.done" && ev.data["project"].is_object();
    if !s.shell.scripted() && matches!(msg, EngineMsg::Event(ev) if split(ev)) {
        find_lost_tracks(s);
    }
    let Some(mut run) = s.redub.run.clone() else { return };
    match msg {
        EngineMsg::Response { id, result } if *id == run.req => match result {
            Ok(v) => {
                if let Ok(JobStarted { job }) = protocol::parse_result(v.clone()) {
                    run.job = Some(job);
                }
                let stop = run.cancel;
                let note = |k: &str| v.get(k).and_then(|n| n.as_str()).map(str::to_owned);
                run.warned = speak::job_notes(s, note("accent_note").as_deref(), note("reference_note").as_deref());
                s.redub.run = Some(run);
                if stop {
                    cancel(s);
                }
            }
            Err(e) => {
                s.redub.run = None;
                not_made(s, &run, e);
            }
        },
        EngineMsg::Event(ev) if run.job.is_some() && ev.job == run.job => match ev.parse() {
            EngineEvent::RedubProgress { progress, .. } => {
                if !progress.stage.is_empty() {
                    run.stage = progress.stage;
                }
                run.pct = progress.pct.clamp(0.0, 100.0);
                if let (Some(k), Some(n)) = (progress.segment, progress.segments) {
                    run.segment = Some((k, n));
                }
                s.redub.run = Some(run);
            }
            EngineEvent::RedubTranscript { transcript, .. } => on_transcript(s, run, transcript),
            EngineEvent::RedubReview { review, .. } if run.mode == RedubMode::Dub => on_review(s, run, review),
            EngineEvent::RedubDone { done, .. } => on_done(s, run, done),
            EngineEvent::RedubError { error, .. } | EngineEvent::JobError { error, .. } => {
                s.redub.run = None;
                not_made(s, &run, &error);
            }
            _ => {}
        },
        EngineMsg::Exited { .. } => {
            s.redub.run = None;
            match run.item {
                Some(id) if run.cancel => jobs::end(s, id, |q| q.stopped(id)),
                Some(id) => jobs::end(s, id, |q| q.interrupted(id, t("queue.engine_stopped"))),
                None => fail(s, &run, t("redub.err_engine_stopped")),
            }
        }
        _ => {}
    }
}

fn notes_of(s: &AppState, id: u64) -> Arc<Notes> {
    s.queue.get(id).map(notes).unwrap_or_default()
}

/// The engine keeps these beside the few that were used last.
fn tracks_in_use(s: &AppState) -> Vec<String> {
    let of_item = |item: &queue::Item| match item.params["project"].as_str() {
        Some(id) => Some(id.to_owned()),
        None => notes(item).tracks.as_ref().map(|tracks| tracks.id.clone()),
    };
    let queued = s.queue.items.iter().filter(|item| item.kind == Kind::Dub).filter_map(of_item);
    let mut ids: Vec<String> = editor::edits(s).map(str::to_owned).chain(queued).collect();
    ids.sort();
    ids.dedup();
    ids
}

fn tracks_folder(s: &AppState, id: &str) -> PathBuf {
    Path::new(&*s.shell.data_dir).join("tracks").join(id)
}

/// Another program can split files too, and the engine then keeps only the last few.
fn find_lost_tracks(s: &mut AppState) {
    let lost = |item: &&queue::Item| {
        let notes = notes(item);
        let there = |id: &str| FullPath::full(tracks_folder(s, id)).is_ok_and(|folder| folder.is_dir());
        item.needed() && notes.tracks.as_ref().is_some_and(|tracks| !there(&tracks.id))
    };
    let lost: Vec<u64> = s.queue.items.iter().filter(lost).map(|item| item.id).collect();
    for id in lost {
        let Some(path) = s.queue.get(id).map(|item| source_of(item).to_path_buf()) else { continue };
        note(s, id, |notes| notes.tracks = None);
        s.queue.job_lost(id, protocol::redub_tracks(&path).1, t("queue.tracks_gone"));
    }
}

fn on_transcript(s: &mut AppState, run: Run, tr: RedubTranscript) {
    // A dub with "Review text before dubbing" ends with its transcript (the engine sends no separate review event).
    let review = tr.review.unwrap_or(false) || run.mode == RedubMode::Dub;
    let asked = run.item.and_then(|id| notes_of(s, id).to.clone());
    let target = tr.target_language.clone().filter(|l| !l.is_empty()).or_else(|| asked.clone()).unwrap_or_default();
    let same = |l: &str| l.trim().eq_ignore_ascii_case(&target);
    // An engine that does not say whether it translated is taken at the request.
    let translated =
        tr.segments.iter().any(|g| g.translated) || tr.translated.unwrap_or(asked.is_some() && !same(&tr.language));
    let segments = tr
        .segments
        .into_iter()
        .map(|g| SavedSeg {
            start: g.start,
            end: g.end.max(g.start),
            source: g.source_text.unwrap_or_default().trim().to_owned(),
            text: g.text.trim().to_owned(),
            words: if g.translated { Vec::new() } else { g.words },
        })
        .collect();
    let (language, from) = if translated {
        let from = tr.source_language.filter(|l| !l.is_empty()).unwrap_or(tr.language);
        (Some(target.clone()), Some(from).filter(|l| !l.is_empty() && !same(l)))
    } else {
        (Some(tr.language).filter(|l| !l.is_empty()), None)
    };
    lines_made(s, run, SavedText { segments, reviewing: review, language, from, translated, item: None });
}

fn on_review(s: &mut AppState, run: Run, rv: RedubReview) {
    let segments = rv
        .segments
        .into_iter()
        .map(|g| SavedSeg {
            start: g.start,
            end: g.end.max(g.start),
            source: g.source_text.trim().to_owned(),
            text: g.text.trim().to_owned(),
            words: Vec::new(),
        })
        .collect();
    let asked = run.item.and_then(|id| notes_of(s, id).to.clone()).unwrap_or_default();
    let language = Some(rv.language).filter(|l| !l.trim().is_empty()).unwrap_or(asked);
    let from = Some(rv.source_language)
        .filter(|l| !l.trim().is_empty() && !l.eq_ignore_ascii_case("auto") && !l.eq_ignore_ascii_case(&language));
    let language = Some(language);
    lines_made(s, run, SavedText { segments, reviewing: true, language, from, translated: true, item: None });
}

/// The lines go to the tab when it has the file open and no other lines of it; their item keeps them for later.
fn lines_made(s: &mut AppState, run: Run, lines: SavedText) {
    s.redub.run = None;
    if lines.segments.is_empty() {
        return fail(s, &run, t("redub.no_speech"));
    }
    let lines = SavedText { item: run.item, ..lines };
    if let Some(id) = run.item {
        note(s, id, |notes| notes.lines = Some(lines.clone()));
        done(s, &run, jobs::Made { needed: true, ..Default::default() });
    }
    if s.redub.open_file() == Some(run.file.as_path()) && s.redub.lines_in(run.mode).is_none() {
        s.redub.put_lines(run.mode, lines);
    }
}

fn note(s: &mut AppState, id: u64, change: impl FnOnce(&mut Notes)) {
    let Some(mut notes) = s.queue.get(id).map(|item| Notes::clone(&notes(item))) else { return };
    change(&mut notes);
    s.queue.note_job(id, json!(notes));
}

/// Ends the item, and notes how fast such jobs are here.
fn done(s: &mut AppState, run: &Run, mut made: jobs::Made) {
    let Some(item) = run.item.and_then(|id| s.queue.get(id)).cloned() else { return };
    if made.elapsed_s <= 0.0 {
        made.elapsed_s = (s.shell.now - run.started) as f32;
    }
    let audio_s = notes(&item).audio_s;
    if audio_s > 0.0 {
        book::note_speed(s, item.preset.clone(), made.elapsed_s / audio_s);
    }
    jobs::end(s, item.id, |q| q.job_done(item.id, made));
}

impl RedubState {
    fn lines_in(&self, mode: RedubMode) -> Option<SavedText> {
        if self.mode != mode {
            return self.others.iter().find(|(m, _)| *m == mode).map(|(_, text)| SavedText::of(text));
        }
        (!self.segments.is_empty()).then(|| SavedText {
            segments: saved_segs(&self.segments),
            reviewing: self.reviewing,
            language: self.transcript_lang.clone(),
            from: self.transcript_from.clone(),
            translated: self.transcript_translated,
            item: self.lines_item,
        })
    }

    fn put_lines(&mut self, mode: RedubMode, lines: SavedText) {
        let text = lines.text(&mut self.next_seg);
        if self.mode == mode {
            self.put_text(text);
        } else {
            self.others.retain(|(m, _)| *m != mode);
            self.others.push((mode, text));
        }
    }

    fn drop_lines(&mut self, mode: RedubMode) {
        if self.mode == mode {
            self.clear_text();
        } else {
            self.others.retain(|(m, _)| *m != mode);
        }
    }
}

/// The lines in the tab, as edited, go back to the items they came from.
pub(in crate::ui) fn keep_lines(s: &mut AppState) {
    let Some(file) = s.redub.open_file().map(Path::to_path_buf) else { return };
    let modes = s.redub.others.iter().map(|(mode, _)| *mode).chain([s.redub.mode]);
    let shown: Vec<SavedText> = modes.filter_map(|mode| s.redub.lines_in(mode)).collect();
    for lines in shown {
        let of_file = |id: &u64| s.queue.get(*id).is_some_and(|item| source_of(item) == file);
        let changed = |id: &u64| notes_of(s, *id).lines.as_ref() != Some(&lines);
        if let Some(id) = lines.item.filter(of_file).filter(changed) {
            note(s, id, |notes| notes.lines = Some(lines));
            s.queue.need(id, true);
        }
    }
}

/// Tracks of the open file that were finished while another file was open.
pub(super) fn find_tracks(s: &mut AppState) {
    let Some(file) = s.redub.open_file().filter(|_| s.redub.editor.project.is_none()) else { return };
    let stamp = editor::stamp(file);
    let of_file = |item: &&queue::Item| {
        let notes = notes(item);
        item.needed() && source_of(item) == file && notes.tracks.is_some() && notes.stamp == stamp
    };
    if let Some(id) = s.queue.items.iter().rfind(of_file).map(|item| item.id) {
        open_tracks(s, id);
    }
}

fn open_tracks(s: &mut AppState, id: u64) {
    let Some(tracks) = notes_of(s, id).tracks.clone() else { return };
    let folder = tracks_folder(s, &tracks.id);
    if editor::open(s, tracks.in_folder(folder)) {
        note(s, id, |notes| notes.tracks = None);
        s.queue.need(id, false);
    }
}

/// The user does not want the lines in the tab.
pub(super) fn discard_review(s: &mut AppState) {
    if let Some(id) = s.redub.lines_item {
        s.queue.need(id, false);
    }
    s.redub.clear_text();
}

fn on_done(s: &mut AppState, run: Run, made: RedubDone) {
    s.redub.run = None;
    let item = run.item.and_then(|id| s.queue.get(id)).cloned().or_else(|| run.unlisted.as_deref().cloned());
    let notes = item.as_ref().map(notes).unwrap_or_default();
    let mode = run.mode;
    let to = (mode == RedubMode::Dub)
        .then(|| made.target_language.clone().filter(|l| !l.is_empty()).or_else(|| notes.to.clone()))
        .flatten();
    if let Some(spoken) = to.clone().or_else(|| made.language.clone()).filter(|l| !l.is_empty()) {
        speak::note_reference(s, &run.voice_id, &spoken, &made.reference);
    }
    if !run.warned
        && let Some(n) = made.reference.reference_note.clone().filter(|n| !n.is_empty())
    {
        shell::toast(s, Tone::Warning, n);
    }
    let source_personal = notes.personal || file_is_personal(s, &run.file);
    if let Some(project) = made.project {
        let project = editor::project(*project, source_personal);
        let here = s.redub.open_file() == Some(run.file.as_path());
        let needed = !(here && editor::open(s, project.clone()));
        if let Some(id) = run.item.filter(|_| needed) {
            let tracks = project.in_folder(PathBuf::new());
            let stamp = editor::stamp(&run.file);
            note(s, id, |notes| (notes.tracks, notes.stamp) = (Some(tracks), stamp));
        }
        return done(s, &run, jobs::Made { elapsed_s: made.elapsed_s, needed, ..Default::default() });
    }
    for n in [&made.background_note, &made.subtitle_note].into_iter().flatten().filter(|n| !n.is_empty()) {
        shell::toast(s, Tone::Warning, n.clone());
    }
    let here = s.redub.open_file() == Some(run.file.as_path());
    if let Some(item) = &item {
        let shown = s.redub.lines_in(mode).filter(|_| here);
        let own = shown.clone().filter(|lines| lines.item.is_some() && lines.item == notes.lines_of);
        let own = own.or_else(|| notes_of(s, notes.lines_of?).lines.clone());
        if let Some(id) = notes.lines_of.filter(|_| own.is_some_and(|lines| says_the_same(&lines, item))) {
            s.queue.need(id, false);
        }
        if mode == RedubMode::Dub && shown.is_some_and(|lines| says_the_same(&lines, item)) {
            s.redub.drop_lines(mode);
        }
    }
    let video = made.video_path.clone().filter(|v| !v.as_os_str().is_empty());
    let (path, play) = (made.path.clone(), made.play_path());
    let preview = s.redub.file.as_ref().filter(|_| here).and_then(Source::preview);
    let elapsed = if made.elapsed_s > 0.0 { made.elapsed_s } else { (s.shell.now - run.started) as f32 };
    // Subtitles change no sound: their result is what its source was.
    let personal = match mode {
        RedubMode::Subtitles | RedubMode::Tracks => source_personal,
        _ => licence::makes_personal(s),
    };
    let result = jobs::Made {
        path: Some(path.clone()),
        video: video.clone(),
        duration_s: made.duration_s,
        elapsed_s: elapsed,
        personal,
        needed: false,
    };
    done(s, &run, result);
    let id = s.redub.new_id();
    s.redub.history.insert(
        0,
        Redub {
            id,
            name: run.name,
            voice: run.voice,
            mode: Some(mode),
            path,
            play,
            preview,
            duration_s: made.duration_s,
            elapsed_s: Some(elapsed),
            drift_s: made.drift_s.filter(|d| d.abs() >= 0.5),
            to,
            video,
            created: history::now_unix(),
            personal,
        },
    );
    if here {
        s.redub.result = Some(id);
    }
}

/// The lines are still those that the item was added with.
fn says_the_same(lines: &SavedText, item: &queue::Item) -> bool {
    let sent = item.params["segments"].as_array().map(Vec::as_slice).unwrap_or_default();
    let shown = lines.segments.iter().map(|g| g.text.trim()).filter(|said| !said.is_empty());
    shown.eq(sent.iter().map(|g| g["text"].as_str().unwrap_or_default()))
}

/// The item's file in the Edit tab, in its mode, with the lines that are its own.
fn open(s: &mut AppState, id: u64) {
    s.queue.stop_asking();
    let Some(item) = s.queue.get(id).cloned() else { return };
    let notes = notes(&item);
    if !s.shell.scripted() {
        find_lost_tracks(s);
        if s.queue.get(id).is_some_and(|item| item.status == Status::Failed) && item.needed() {
            return;
        }
    }
    if s.redub.open_file() != Some(source_of(&item)) {
        let Some(path) = shell::checked(s, source_of(&item)) else { return };
        set_file(s, path);
        if s.redub.open_file() != Some(source_of(&item)) {
            return;
        }
    }
    shell::set_screen(s, Screen::Redub);
    set_mode(s, notes.mode);
    if notes.tracks.is_some() {
        open_tracks(s, id);
        return;
    }
    let shown = s.redub.lines_in(notes.mode);
    if shown.as_ref().is_some_and(|lines| lines.item == Some(id)) {
        return;
    }
    if let Some(lines) = notes.lines.clone() {
        keep_lines(s);
        s.redub.put_lines(notes.mode, SavedText { item: Some(id), ..lines });
    } else if let Some(lines) = sent_lines(&item, notes.mode).filter(|_| shown.is_none()) {
        s.redub.put_lines(notes.mode, lines);
    }
}

/// The lines of a job that is not made yet, as they were when it was added.
fn sent_lines(item: &queue::Item, mode: RedubMode) -> Option<SavedText> {
    let sent: Vec<RedubSegmentIn> = serde_json::from_value(item.params.get("segments")?.clone()).ok()?;
    let line = |g: RedubSegmentIn| SavedSeg {
        start: g.start,
        end: g.end,
        source: String::new(),
        text: g.text,
        words: g.words,
    };
    Some(SavedText {
        segments: sent.into_iter().map(line).collect(),
        reviewing: mode == RedubMode::Dub,
        language: item.params["language"].as_str().map(str::to_owned),
        from: None,
        translated: item.params["translated"] == true,
        item: None,
    })
}

/// What is made of the file, in the tab's words.
fn what(item: &queue::Item) -> String {
    let mode = match notes(item).mode {
        RedubMode::Dub => t("redub.mode_dub"),
        RedubMode::Convert => t("redub.mode_convert"),
        RedubMode::Respeak => t("redub.mode_respeak"),
        RedubMode::Subtitles => t("redub.mode_subtitles"),
        RedubMode::Tracks => t("redub.mode_tracks"),
    };
    let step = match item.job.as_ref().map(|job| job.method) {
        Some("redub.transcribe") => t("redub.transcribe"),
        Some("redub.tracks") => t("redub.go_tracks"),
        Some("redub.tracks_export") => t("editor.export"),
        _ if item.params["review"] == true => t("redub.review_first"),
        _ => return mode,
    };
    format!("{mode} · {step}")
}

fn row(s: &AppState, p: Palette, item: &queue::Item) -> Row {
    let id = item.id;
    let notes = notes(item);
    let run = s.redub.run.as_ref().filter(|run| run.item == Some(id));
    let (stage, part) = run.map(stage_label).unzip();
    let lang = Some(item.lang.as_str()).filter(|l| !l.is_empty()).map(from_label);
    let ready = match item.status {
        Status::Done if item.needed() && notes.lines.is_some() => Some(t("queue.lines_ready")),
        Status::Done if item.needed() => Some(t("queue.tracks_ready")),
        _ => None,
    };
    let mut parts = match item.status {
        Status::Failed => item.error.clone().into_iter().collect(),
        Status::Done => match &ready {
            Some(ready) => vec![ready.clone(), what(item)],
            None if item.path.is_none() => vec![what(item)],
            None => {
                let made = mode_past_first(Some(notes.mode), notes.to.as_deref());
                let took = item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &book::fmt_len(e))]));
                [made, fmt_time(item.duration_s)].into_iter().chain(took).chain([item.voice.clone()]).collect()
            }
        },
        Status::Stopped => vec![t("queue.stopped"), what(item)],
        _ => {
            let made = [stage.unwrap_or_default(), what(item)].into_iter();
            let others = run.and_then(|_| receivers::computers(s));
            made.chain(lang).chain([item.voice.clone()]).chain(others).collect()
        }
    };
    parts.retain(|part| !part.is_empty());
    let made = (item.status == Status::Done && item.path.is_some()).then_some(item);
    Row {
        said: parts.join(" · "),
        part: part.flatten(),
        play: made.and_then(|item| play_button(s, p, item)),
        buttons: made
            .map(|item| reveal_button(p, item))
            .into_iter()
            .chain([open_button(p, item, ready.is_some())])
            .collect(),
    }
}

fn open_button(p: Palette, item: &queue::Item, ready: bool) -> El {
    let (id, key) = (item.id, format!("queue-edit-open-{}", item.id));
    if ready {
        let label = if notes(item).lines.is_some() { t("queue.review_lines") } else { t("queue.open_in_edit") };
        return Button::new(label).small().key(key).on_press(move |s| open(s, id)).build(p);
    }
    icon_button(p, &key, &icons::OPEN, &t("queue.open_in_edit"), move |s| open(s, id))
}

fn reveal_button(p: Palette, item: &queue::Item) -> El {
    let made = item.job.as_ref().and_then(|job| job.video.clone()).or_else(|| item.path.clone()).unwrap_or_default();
    icon_button(p, &format!("queue-reveal-{}", item.id), &icons::FOLDER, &t("redub.show_in_folder"), move |s| {
        if let Err(e) = speak::reveal_file(&made) {
            shell::toast(s, Tone::Danger, e);
        }
    })
}

/// Plays the result as its card in the tab does; an old one that the tab has not listed cannot play.
fn play_button(s: &AppState, p: Palette, item: &queue::Item) -> Option<El> {
    let result = s.redub.history.iter().find(|r| Some(&r.path) == item.path.as_ref())?;
    let (id, on) = (result.id, playbar::playing(s, &result.play));
    let label = if on { t("speak.pause") } else { t("speak.play") };
    let key = format!("queue-play-{}", item.id);
    Some(crate::ui::components::play_button(p, key, label, on, move |s| play_result(s, id)))
}

/// The open file's job of `method`, being made.
pub(super) fn demo(s: &mut AppState, method: &'static str, (stage, pct): (&str, f32), started: f64) {
    let id = demo_item(s, method);
    s.queue.started(id);
    let item = s.queue.get(id).cloned().expect("the item");
    s.redub.run = Some(Run {
        req: 1,
        job: Some("job1".into()),
        started,
        stage: stage.into(),
        pct,
        item: Some(id),
        file: source_of(&item).to_path_buf(),
        name: item.text.clone(),
        voice_id: item.voice_id.clone(),
        voice: item.voice.clone(),
        mode: s.redub.mode,
        transcribes: method == "redub.transcribe",
        ..Default::default()
    });
}

/// An Edit job in every state, among a text and a book.
pub(in crate::ui) fn scene_queue(s: &mut AppState) {
    demo_dub_file(s);
    s.redub.to = "de".into();
    let dubbed = demo_item(s, "redub.dub");
    s.queue.started(dubbed);
    let path = PathBuf::from("/tmp/redub2.wav");
    let made = jobs::Made { path: Some(path), duration_s: 161.0, elapsed_s: 94.0, ..Default::default() };
    s.queue.job_done(dubbed, made);
    demo_history(s);
    demo_video(s);
    let failed = demo_item(s, "redub.dub");
    s.queue.started(failed);
    let why = "game-tour.mp4 is not where it was. Put it back and press Try again, or add it again in Edit.";
    s.queue.failed(failed, why.into());
    demo_file(s);
    s.redub.review_first = true;
    demo(s, "redub.dub", ("translate", 34.0), -21.0);
    let review = s.queue.running().expect("the job");
    s.redub.run = None;
    demo_segments(s);
    let lines = s.redub.lines_in(RedubMode::Dub);
    note(s, review, |notes| notes.lines = lines);
    s.queue.job_done(review, jobs::Made { needed: true, ..Default::default() });
    s.redub.clear_text();
    s.redub.review_first = false;
    demo_video(s);
    demo(s, "redub.dub", ("separate", 36.0), -18.0);
    s.redub.mode = RedubMode::Subtitles;
    s.redub.transcript_lang = Some("en".into());
    demo_item(s, "redub.render");
    s.screen = Screen::Queue;
}

fn demo_item(s: &mut AppState, method: &'static str) -> u64 {
    let src = s.redub.file.clone().expect("a file");
    let mode = s.redub.mode;
    let voiced = !matches!(mode, RedubMode::Subtitles | RedubMode::Tracks) && method != "redub.transcribe";
    let voice = shell::active_voice(s).filter(|_| voiced);
    let to = (mode == RedubMode::Dub).then(|| s.redub.to.clone());
    let lang = to.clone().or_else(|| s.redub.transcript_lang.clone()).unwrap_or_default();
    let notes = Notes { mode, to, audio_s: source_duration(s), ..Default::default() };
    let new = NewJob {
        kind: Kind::Dub,
        title: src.name,
        voice_id: voice.map(|v| v.id.clone()).unwrap_or_default(),
        voice: voice.map(|v| v.name.clone()).unwrap_or_default(),
        lang,
        preset: String::new(),
        method,
        params: json!({ "path": src.path, "review": method == "redub.dub" && s.redub.review_first }),
        source: Some(src.path),
        about: json!(notes),
        chapters: None,
    };
    s.queue.add_job(new, 0.0)
}

#[cfg(test)]
pub(super) fn demo_asked(s: &mut AppState, req: u64) {
    s.redub.run = Some(Run { req, ..Default::default() });
}

#[cfg(test)]
mod tests;
