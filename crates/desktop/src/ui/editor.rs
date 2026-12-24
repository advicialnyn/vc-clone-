use super::components::{Button, Tone, accent_glass, icon_button_if, icon_el, icons, popover, status_dot};
use super::formats;
use super::licence::{self, Item};
use super::playbar;
use super::redub;
use super::shell;
use super::speak;
use super::theme::{Palette, motion, radius, ty};
use crate::engine::EngineMsg;
use crate::engine::path::FullPath;
use crate::engine::protocol::{self, EngineError, TrackClip, TrackEdit, TrackFile, TrackKind, TracksPreview};
use crate::i18n::{Said, t, tf};
use crate::state::AppState;
use rune::{Align, Color, Cx, Drag, El, Key, KeyEvent, Phase, PointerEvent, Shape, TextStyle, Tx, col, el, row, text};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

const PEAKS_PER_S: f64 = 50.0;
/// Of the names with their buttons in one line.
const LINE_HEAD_W: f32 = 200.0;
/// A lane this high has its name over its buttons, and one of the other height has them in one line; between the two
/// it stays as it is.
const STACK_H: f32 = 66.0;
const LINE_H: f32 = 60.0;
const LANE_MIN_H: f32 = 44.0;
const LANE_GAP: f32 = 6.0;
const RULER_H: f32 = 28.0;
/// Of the ruler, for its numbers; the playhead starts under them.
const NUMBERS_H: f32 = 17.0;
/// The engine keeps the files of as many projects.
const KEPT: usize = 5;
/// A press that travels less is a click.
const CLICK_PT: f32 = 4.0;
const SHORTEST_VIEW_S: f64 = 1.0;
const UNDO_STEPS: usize = 100;

/// A piece of a sound file of the project on a track, in seconds.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Clip {
    file: String,
    /// The user's own audio, by the name of its file; `None` for sound of the recording.
    own: Option<String>,
    start: f64,
    offset: f64,
    length: f64,
}

impl Clip {
    fn end(&self) -> f64 {
        self.start + self.length
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Track {
    kind: TrackKind,
    number: Option<u32>,
    muted: bool,
    clips: Vec<Clip>,
}

type TrackId = (TrackKind, Option<u32>);

impl Track {
    fn id(&self) -> TrackId {
        (self.kind, self.number)
    }

    fn key(&self) -> String {
        format!("{:?}{}", self.kind, self.number.unwrap_or(0)).to_lowercase()
    }

    fn name(&self) -> String {
        match self.kind {
            TrackKind::Speaker => tf("editor.speaker", &[("n", &self.number.unwrap_or(1))]),
            TrackKind::Music => t("redub.track_music"),
            TrackKind::Effects => t("redub.track_effects"),
        }
    }

    fn ink(&self, p: Palette) -> Color {
        match self.kind {
            TrackKind::Speaker => p.accent,
            TrackKind::Music => p.ok,
            TrackKind::Effects => p.warn,
        }
    }

    /// Grey while muted.
    fn shown_ink(&self, p: Palette) -> Color {
        if self.muted { p.text_faint } else { self.ink(p) }
    }

    fn cut(&mut self, from: f64, to: f64) {
        let mut left = Vec::with_capacity(self.clips.len() + 1);
        for c in self.clips.drain(..) {
            if c.end() <= from || c.start >= to {
                left.push(c);
                continue;
            }
            if c.start < from {
                left.push(Clip { length: from - c.start, ..c.clone() });
            }
            if c.end() > to {
                left.push(Clip { start: to, offset: c.offset + to - c.start, length: c.end() - to, ..c });
            }
        }
        self.clips = left;
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Project {
    pub id: String,
    folder: PathBuf,
    /// Of the recording.
    duration: f64,
    has_video: bool,
    /// Holds something made in Personal mode.
    personal: bool,
    tracks: Vec<Track>,
}

impl Project {
    pub fn in_folder(self, folder: PathBuf) -> Self {
        Self { folder, ..self }
    }

    /// Sound added past the end makes a recording longer, not a video.
    fn total(&self) -> f64 {
        let ends = self.tracks.iter().flat_map(|t| &t.clips).map(Clip::end);
        if self.has_video { self.duration } else { ends.fold(self.duration, f64::max) }
    }

    fn edit(&self) -> Vec<TrackEdit> {
        let clip =
            |c: &Clip| TrackClip { file: c.file.clone(), start_s: c.start, offset_s: c.offset, length_s: c.length };
        self.tracks.iter().map(|t| TrackEdit { muted: t.muted, clips: t.clips.iter().map(clip).collect() }).collect()
    }
}

/// An edit whose recording made way for another file; it opens again with that recording.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    file: PathBuf,
    /// Size and time of change of the recording.
    stamp: Option<(u64, u64)>,
    project: Project,
}

pub(super) fn stamp(file: &Path) -> Option<(u64, u64)> {
    let about = FullPath::full(file).ok()?.metadata().ok()?;
    let changed = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((about.len(), changed.as_secs()))
}

/// Another file takes the place of `from`, whose edit is put away. The edit of `to` when there is one.
pub(super) fn swap(kept: &mut Vec<Kept>, left: Editor, from: Option<&Path>, to: &Path) -> Editor {
    if let (Some(project), Some(from)) = (left.project, from) {
        kept.insert(0, Kept { file: from.to_path_buf(), stamp: stamp(from), project });
    }
    let back = kept.iter().position(|k| k.file == to && k.stamp == stamp(to)).map(|i| kept.remove(i).project);
    kept.retain(|k| k.file != to);
    kept.truncate(KEPT);
    let mut e = Editor::default();
    e.restore(back);
    e
}

pub(super) fn hash_kept(kept: &[Kept], h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    for k in kept {
        (&k.file, &k.project.id).hash(h);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Picked {
    Part { track: usize, from: f64, to: f64 },
    Own { track: usize, clip: usize },
}

#[derive(Clone, Copy, Debug)]
enum Grab {
    Part { track: usize, from: f64, to: f64 },
    Own { track: usize, clip: usize, by: f64 },
}

#[derive(Default)]
struct Peaks {
    loud: Vec<u8>,
    top: u8,
}

impl Peaks {
    /// What peaks at 1 % of full scale or less is drawn as the near silence it is.
    const QUIET: u8 = 26;

    fn new(loud: Vec<u8>) -> Arc<Self> {
        let top = loud.iter().copied().max().unwrap_or(0);
        Arc::new(Self { loud, top })
    }

    /// Heights, 0 to 1, of the loudest and of the usual sound from one peak to another, next to the loudest of the file.
    fn heights(&self, from: f64, to: f64) -> (f32, f32) {
        let at = |i: usize| f32::from(self.loud.get(i).copied().unwrap_or(0));
        let (from, to) = (from.max(0.0), to.max(0.0));
        let i = from as usize;
        let most = if to - from >= 1.0 {
            (i..to.ceil() as usize).map(at).fold(0.0, f32::max)
        } else {
            at(i) + (at(i + 1) - at(i)) * (from - from.floor()) as f32
        };
        let around = i.saturating_sub(4)..to.ceil() as usize + 4;
        let usual = around.clone().map(at).sum::<f32>() / around.len() as f32;
        let top = f32::from(self.top.max(Self::QUIET));
        (most / top, usual.min(most) / top * 0.6)
    }
}

struct Asked {
    req: u64,
    edit: Vec<TrackEdit>,
    play: bool,
}

struct Adding {
    req: u64,
    track: TrackId,
    at: f64,
    name: String,
    personal: bool,
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) project: Option<Project>,
    undo: Vec<Vec<Track>>,
    picked: Option<Picked>,
    grab: Option<Grab>,
    head: f64,
    /// Start and length of the part shown; `None` for all of it.
    view: Option<(f64, f64)>,
    peaks: HashMap<String, Arc<Peaks>>,
    preview: Option<(Vec<TrackEdit>, PathBuf)>,
    asked: Option<Asked>,
    adding: Option<Adding>,
    picking: bool,
    /// A file is dragged over this track; let go, it starts at this time.
    over: Option<(TrackId, Option<f64>)>,
    /// The names are over their buttons.
    stacked: Cell<bool>,
    pub(super) results: bool,
    pub(super) export_menu: bool,
}

impl Editor {
    pub(super) fn waiting(&self) -> bool {
        self.asked.is_some() || self.adding.is_some()
    }

    fn window(&self) -> (f64, f64) {
        let total = self.project.as_ref().map_or(1.0, Project::total).max(0.1);
        let (from, len) = self.view.unwrap_or((0.0, total));
        let len = len.min(total);
        (from.clamp(0.0, total - len), len)
    }

    fn read_peaks(&mut self) {
        let Some(p) = &self.project else { return };
        for c in p.tracks.iter().chain(self.undo.iter().flatten()).flat_map(|t| &t.clips) {
            if self.peaks.contains_key(&c.file) {
                continue;
            }
            let path = FullPath::full(p.folder.join(&c.file).with_extension("peaks"));
            let peaks = path.ok().and_then(|path| path.read().ok()).unwrap_or_default();
            self.peaks.insert(c.file.clone(), Peaks::new(peaks));
        }
    }

    pub(super) fn hash(&self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        let Some(p) = &self.project else { return };
        (&p.id, p.personal).hash(h);
        for t in &p.tracks {
            (t.kind, t.number, t.muted, t.clips.len()).hash(h);
            for c in &t.clips {
                (&c.file, c.start.to_bits(), c.offset.to_bits(), c.length.to_bits()).hash(h);
            }
        }
    }

    /// A project saved before a restart; dropped when the engine has removed its files since.
    pub(super) fn restore(&mut self, saved: Option<Project>) {
        self.project = saved.filter(|p| FullPath::full(&p.folder).is_ok_and(|f| f.is_dir()));
        self.read_peaks();
    }
}

fn editor(s: &mut AppState) -> &mut Editor {
    &mut s.redub.editor
}

pub(super) fn project(made: protocol::TracksProject, personal: bool) -> Project {
    let whole =
        |sound: TrackFile| Clip { file: sound.file, own: None, start: 0.0, offset: 0.0, length: sound.duration_s };
    let tracks = made
        .tracks
        .into_iter()
        .map(|t| Track { kind: t.track, number: t.number, muted: false, clips: vec![whole(t.sound)] })
        .collect();
    Project { id: made.id, folder: made.folder, duration: made.duration_s, has_video: made.has_video, personal, tracks }
}

/// Opens new tracks of the open file. False when an edit of it is there already, which stays.
pub(super) fn open(s: &mut AppState, project: Project) -> bool {
    if editor(s).project.is_some() {
        return false;
    }
    *editor(s) = Editor { project: Some(project), ..Default::default() };
    editor(s).read_peaks();
    true
}

/// The projects of the edits that can be opened again.
pub(super) fn edits(s: &AppState) -> impl Iterator<Item = &str> {
    let kept = s.redub.kept.iter().map(|kept| &kept.project);
    s.redub.editor.project.iter().chain(kept).map(|project| project.id.as_str())
}

fn preview_path(s: &AppState) -> Option<&PathBuf> {
    s.redub.editor.preview.as_ref().map(|(_, path)| path)
}

fn playing(s: &AppState) -> bool {
    preview_path(s).is_some_and(|path| playbar::playing(s, path))
}

/// The original or a result, by its short name, while the player holds it and not the edit.
fn other(s: &AppState) -> Option<String> {
    let now = s.playbar.now.as_ref().filter(|n| n.source == playbar::Source::Redub)?;
    if Some(&now.path) == preview_path(s) {
        return None;
    }
    Some(if redub::is_original(s, &now.path) { t("redub.ab_original") } else { t("redub.ab_result") })
}

fn stop(s: &mut AppState) {
    if let Some(path) = preview_path(s).cloned() {
        playbar::stop_path(s, &[&path]);
    }
}

fn change(s: &mut AppState, f: impl FnOnce(&mut Vec<Track>)) {
    let e = editor(s);
    let Some(p) = &mut e.project else { return };
    let before = p.tracks.clone();
    f(&mut p.tracks);
    if p.tracks == before {
        return;
    }
    e.undo.push(before);
    if e.undo.len() > UNDO_STEPS {
        e.undo.remove(0);
    }
    changed(s);
}

/// What plays goes on with the change in it; a paused mix is stale.
fn changed(s: &mut AppState) {
    editor(s).picked = None;
    if playing(s) { ask_preview(s, true) } else { stop(s) }
}

fn undo(s: &mut AppState) {
    let e = editor(s);
    if let (Some(tracks), Some(p)) = (e.undo.pop(), &mut e.project) {
        p.tracks = tracks;
        changed(s);
    }
}

fn delete_picked(s: &mut AppState) {
    match editor(s).picked {
        Some(Picked::Part { track, from, to }) => change(s, |tracks| {
            if let Some(t) = tracks.get_mut(track) {
                t.cut(from, to);
            }
        }),
        Some(Picked::Own { track, clip }) => change(s, |tracks| {
            if let Some(t) = tracks.get_mut(track).filter(|t| clip < t.clips.len()) {
                t.clips.remove(clip);
            }
        }),
        None => {}
    }
}

fn ask_preview(s: &mut AppState, play: bool) {
    let Some((id, edit)) = s.redub.editor.project.as_ref().map(|p| (p.id.clone(), p.edit())) else { return };
    let (method, params) = protocol::redub_tracks_preview(&id, &edit);
    match shell::request(s, method, params) {
        Some(req) => editor(s).asked = Some(Asked { req, edit, play }),
        None => shell::toast(s, Tone::Danger, shell::engine_down(s, t("redub.no_engine"))),
    }
}

/// The user pressed play and the mix is on its way.
pub(super) fn fetching_mix(s: &AppState) -> bool {
    s.redub.editor.asked.as_ref().is_some_and(|a| a.play)
}

/// As in the bar: after a pause the queue plays nothing by itself until the user presses play.
fn toggle_play(s: &mut AppState) {
    if playing(s) {
        playbar::toggle_pause(s);
        return;
    }
    let e = &s.redub.editor;
    let Some(p) = &e.project else { return };
    if fetching_mix(s) {
        s.playbar.listening = false;
        editor(s).asked = None;
        return;
    }
    s.playbar.listening = true;
    let e = &s.redub.editor;
    if e.head >= p.total() - 0.05 {
        editor(s).head = 0.0;
    }
    let e = &s.redub.editor;
    let fresh = e.project.as_ref().zip(e.preview.as_ref()).is_some_and(|(p, (edit, _))| *edit == p.edit());
    if fresh { play_from_head(s) } else { ask_preview(s, true) }
}

fn play_from_head(s: &mut AppState) {
    let Some(path) = preview_path(s).cloned() else { return };
    let (at, video) = {
        let e = &s.redub.editor;
        (e.head as f32, e.project.as_ref().is_some_and(|p| p.has_video))
    };
    let (source, name) = redub::source(s);
    if s.playbar.now.as_ref().is_some_and(|n| n.path == path) {
        playbar::seek(s, at);
        playbar::resume(s);
        return;
    }
    if let Err(e) = playbar::play(s, &path, name, Said::key("redub.what_mix"), playbar::Source::Redub) {
        shell::toast(s, Tone::Danger, e);
        return;
    }
    playbar::set_video(s, &path, source.filter(|_| video));
    playbar::seek(s, at);
}

fn seek(s: &mut AppState, at: f64) {
    let total = s.redub.editor.project.as_ref().map_or(0.0, Project::total);
    editor(s).head = at.clamp(0.0, total);
    if let Some(path) = preview_path(s).cloned()
        && s.playbar.now.as_ref().is_some_and(|n| n.path == path)
    {
        let head = s.redub.editor.head as f32;
        playbar::seek(s, head);
    }
}

fn choose_audio(s: &mut AppState, track: TrackId) {
    if s.redub.editor.picking || s.redub.editor.adding.is_some() || s.shell.scripted() {
        return;
    }
    editor(s).picking = true;
    let exts = formats::import_extensions(s);
    let (title, filter) = (t("editor.pick_title"), t("redub.pick_filter"));
    std::thread::spawn(move || {
        let choice = rfd::FileDialog::new().set_title(title).add_filter(filter, &exts).pick_file();
        super::events::post(move |s| chosen(s, track, choice));
    });
}

/// What the file dialog answered.
fn chosen(s: &mut AppState, track: TrackId, choice: Option<PathBuf>) {
    editor(s).picking = false;
    if let Some(path) = choice {
        super::handoff::bring_in(s, vec![path], move |s, files| add(s, track, files, None));
    }
}

/// `at`: where it starts, else at the playhead.
fn add(s: &mut AppState, track: TrackId, files: Vec<FullPath>, at: Option<f64>) {
    let Some(path) = files.into_iter().next() else { return };
    if s.redub.editor.adding.is_some() {
        return;
    }
    let personal = redub::file_is_personal(s, &path);
    if let Some(why) = licence::personal_only(s, Item::Result { personal }) {
        shell::toast(s, Tone::Warning, why);
        return;
    }
    let Some(p) = &s.redub.editor.project else { return };
    let head = s.redub.editor.head;
    let at = at.unwrap_or(if p.has_video && head >= p.duration - 0.05 { 0.0 } else { head });
    let (method, params) = protocol::redub_tracks_add(&p.id, &path);
    match shell::request(s, method, params) {
        Some(req) => {
            editor(s).adding = Some(Adding { req, track, at, name: formats::file_name(&path), personal });
        }
        None => shell::toast(s, Tone::Danger, shell::engine_down(s, t("redub.no_engine"))),
    }
}

fn on_added(s: &mut AppState, got: TrackFile, asked: Adding) {
    let clip = Clip {
        file: got.file,
        own: Some(got.name.unwrap_or(asked.name)),
        start: asked.at,
        offset: 0.0,
        length: got.duration_s,
    };
    change(s, |tracks| {
        if let Some(t) = tracks.iter_mut().find(|t| t.id() == asked.track) {
            t.clips.push(clip);
        }
    });
    let e = editor(s);
    if let Some(p) = &mut e.project {
        p.personal |= asked.personal;
    }
    e.read_peaks();
}

fn on_preview(s: &mut AppState, got: TracksPreview, asked: Asked) {
    let now = s.redub.editor.project.as_ref().map(Project::edit);
    if now.as_ref() != Some(&asked.edit) {
        if asked.play {
            ask_preview(s, true);
        }
        return;
    }
    stop(s);
    editor(s).preview = Some((asked.edit, got.path));
    if asked.play {
        play_from_head(s);
    }
}

fn failed(s: &mut AppState, e: &EngineError) {
    if e.reason_is("tracks_gone") {
        stop(s);
        *editor(s) = Editor::default();
    }
    let why = redub::friendly_error(e);
    shell::toast(s, Tone::Danger, why);
}

pub(super) fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } => {
            if s.redub.editor.asked.as_ref().is_some_and(|a| a.req == *id)
                && let Some(asked) = editor(s).asked.take()
            {
                match result.clone().and_then(protocol::parse_result) {
                    Ok(got) => on_preview(s, got, asked),
                    Err(e) => failed(s, &e),
                }
            } else if s.redub.editor.adding.as_ref().is_some_and(|a| a.req == *id)
                && let Some(asked) = editor(s).adding.take()
            {
                match result.clone().and_then(protocol::parse_result) {
                    Ok(got) => on_added(s, got, asked),
                    Err(e) => failed(s, &e),
                }
            }
        }
        EngineMsg::Exited { .. } => {
            editor(s).asked = None;
            editor(s).adding = None;
        }
        _ => {}
    }
}

pub(super) fn export_request(s: &AppState, video: bool) -> Option<protocol::Request> {
    let p = s.redub.editor.project.as_ref()?;
    Some(protocol::redub_tracks_export(&p.id, &p.edit(), video, &formats::output_format(s)))
}

pub(super) fn has_video(s: &AppState) -> bool {
    s.redub.editor.project.as_ref().is_some_and(|p| p.has_video)
}

/// The video and the playhead, for its picture while the player holds nothing of it.
pub(super) fn still(s: &AppState) -> Option<(PathBuf, f32)> {
    (shown(s) && has_video(s)).then(|| redub::source(s).0.map(|path| (path, s.redub.editor.head as f32)))?
}

pub(super) fn personal(s: &AppState) -> bool {
    s.redub.editor.project.as_ref().is_some_and(|p| p.personal)
}

pub(super) fn shown(s: &AppState) -> bool {
    s.screen == crate::state::Screen::Redub && redub::splitting(s) && s.redub.editor.project.is_some()
}

/// The playhead follows what plays; true when the part shown moved with it.
pub(super) fn settle(s: &mut AppState, tx: &mut Tx) -> bool {
    if !shown(s) {
        return false;
    }
    let at = preview_path(s).and_then(|path| playbar::heard_at(s, path));
    let mut moved = false;
    if let Some(at) = at {
        let e = editor(s);
        moved = at.floor() != e.head.floor();
        e.head = at;
        let (from, len) = e.window();
        if playing(s) {
            let e = editor(s);
            if e.view.is_some() && !(from..=from + len).contains(&at) {
                e.view = Some((at, len));
                moved = true;
            }
            tx.wake_at(((tx.clock() * 30.0).floor() + 1.0) / 30.0);
        }
    }
    place_head(&s.redub.editor);
    moved
}

pub(super) fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &Tx) -> bool {
    if !shown(s) {
        return false;
    }
    match &ev.key {
        Key::Delete | Key::Backspace => delete_picked(s),
        Key::Command('z') if !ev.mods.shift => undo(s),
        Key::Text(t) if t == " " && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt) => {
            if !tx.key_repeat() {
                if other(s).is_some() { playbar::toggle_pause(s) } else { toggle_play(s) }
            }
        }
        _ => return false,
    }
    true
}

static LANE_W: AtomicU32 = AtomicU32::new(0);

fn head_at() -> &'static rune::Live<[f32; 2]> {
    static L: OnceLock<rune::Live<[f32; 2]>> = OnceLock::new();
    L.get_or_init(|| rune::Live::new([-10.0, 0.0]))
}

fn place_head(e: &Editor) {
    let (from, len) = e.window();
    let w = f32::from_bits(LANE_W.load(Relaxed));
    let x = ((e.head - from) / len) as f32 * w;
    head_at().set([if (0.0..=w).contains(&x) { x } else { -10.0 }, 0.0]);
}

fn time_at(e: &Editor, d: &Drag) -> f64 {
    let (from, len) = e.window();
    from + f64::from((d.x / d.w.max(1.0)).clamp(0.0, 1.0)) * len
}

/// Where on the scale, `w` points wide, a file at `at` of a track's row starts when it is let go.
fn landing(e: &Editor, at: PointerEvent, w: f32) -> Option<f64> {
    let p = e.project.as_ref()?;
    let w = w.max(1.0);
    let (from, len) = e.window();
    let time = from + f64::from(((at.x - (at.w - w)) / w).clamp(0.0, 1.0)) * len;
    Some(if p.has_video { time.min((p.duration - 0.1).max(0.0)) } else { time })
}

fn drag_lane(s: &mut AppState, track: usize, d: &Drag) {
    let e = editor(s);
    let at = time_at(e, d);
    let Some(p) = &e.project else { return };
    if d.phase == Phase::Down {
        let own = p
            .tracks
            .get(track)
            .and_then(|t| t.clips.iter().rposition(|c| c.own.is_some() && c.start <= at && at < c.end()));
        e.grab = Some(match own {
            Some(clip) => Grab::Own { track, clip, by: 0.0 },
            None => Grab::Part { track, from: at, to: at },
        });
        return;
    }
    let per_pt = e.window().1 / f64::from(d.w.max(1.0));
    let far = d.dx.abs() >= CLICK_PT;
    let grab = match e.grab {
        Some(Grab::Own { track, clip, .. }) => {
            let start = p.tracks.get(track).and_then(|t| t.clips.get(clip)).map_or(0.0, |c| c.start);
            let last = if p.has_video { (p.duration - 0.1).max(0.0) } else { p.total() };
            let to = (start + f64::from(d.dx) * per_pt).clamp(0.0, last.max(start));
            Grab::Own { track, clip, by: if far { to - start } else { 0.0 } }
        }
        Some(Grab::Part { track, from, .. }) => Grab::Part { track, from, to: if far { at } else { from } },
        _ => return,
    };
    if d.phase == Phase::Move {
        e.grab = Some(grab);
        return;
    }
    e.grab = None;
    if d.cancelled() {
        return;
    }
    match grab {
        Grab::Own { track, clip, by } if by != 0.0 => {
            change(s, |tracks| tracks[track].clips[clip].start += by);
            editor(s).picked = Some(Picked::Own { track, clip });
        }
        Grab::Own { track, clip, .. } => e.picked = Some(Picked::Own { track, clip }),
        Grab::Part { track, from, to } if from != to => {
            e.picked = Some(Picked::Part { track, from: from.min(to), to: from.max(to) });
        }
        _ => {
            e.picked = None;
            seek(s, at);
        }
    }
}

fn drag_head(s: &mut AppState, d: &Drag) {
    let at = time_at(editor(s), d) as f32;
    scrub(s, (!d.cancelled()).then_some(at), d.cancelled() || d.phase == Phase::Up);
}

/// [`playbar::scrub`] of the edit, also before the player holds it.
fn scrub(s: &mut AppState, at: Option<f32>, done: bool) {
    let held = preview_path(s).cloned().is_some_and(|path| playbar::heard_at(s, &path).is_some());
    if held {
        playbar::scrub(s, at, done);
    }
    if let Some(at) = at {
        let e = editor(s);
        e.head = f64::from(at).clamp(0.0, e.project.as_ref().map_or(0.0, Project::total));
        place_head(e);
    }
}

fn zoom(s: &mut AppState, by: f64) {
    let e = editor(s);
    let Some(total) = e.project.as_ref().map(Project::total) else { return };
    let (from, len) = e.window();
    let new = (len * by).clamp(SHORTEST_VIEW_S.min(total), total);
    let middle = if (from..=from + len).contains(&e.head) { e.head } else { from + len / 2.0 };
    e.view = (new < total).then(|| ((middle - new / 2.0).clamp(0.0, total - new), new));
}

struct Bar {
    peaks: Arc<Peaks>,
    start: f64,
    offset: f64,
    length: f64,
    ink: Color,
    back: Color,
    /// Hides the sound under an added clip.
    cover: Option<Color>,
}

struct Lane {
    from: f64,
    len: f64,
    bars: Vec<Bar>,
    part: Option<(f64, f64)>,
    part_ink: Color,
}

fn draw(l: &Lane, [w, h]: [f32; 2]) -> Shape {
    let x = |t: f64| ((t - l.from) / l.len * f64::from(w)) as f32;
    let per_pt = l.len / f64::from(w);
    let mut shape = Shape::new();
    for b in &l.bars {
        let (a, z) = (x(b.start).max(0.0), x(b.start + b.length).min(w));
        if z <= a {
            continue;
        }
        let back = [a, 0.0, z - a, h];
        for fill in b.cover.into_iter().chain([b.back]) {
            shape = shape.rounded_rect(back, radius::SMALL, fill);
        }
        for i in a.ceil() as u32..z.floor() as u32 {
            let at = (l.from + f64::from(i) * per_pt - b.start + b.offset) * PEAKS_PER_S;
            let (most, usual) = b.peaks.heights(at, at + per_pt * PEAKS_PER_S);
            for (height, ink) in [(most, b.ink.alpha(0.5)), (usual, b.ink)] {
                let tall = (height * (h - 10.0)).max(1.0);
                shape = shape.rect([i as f32, (h - tall) / 2.0, 1.0, tall], ink);
            }
        }
    }
    if let Some((from, to)) = l.part {
        let (a, z) = (x(from).max(0.0), x(to).min(w));
        if z > a {
            shape = shape
                .rect([a, 0.0, z - a, h], l.part_ink.alpha(0.22))
                .rect([a, 0.0, 1.5, h], l.part_ink)
                .rect([z - 1.5, 0.0, 1.5, h], l.part_ink);
        }
    }
    shape
}

fn lane(s: &AppState, p: Palette, i: usize, track: &Track, w: f32) -> El {
    let e = &s.redub.editor;
    let (from, len) = e.window();
    let ink = track.shown_ink(p);
    let by = |clip: usize| match e.grab {
        Some(Grab::Own { track, clip: c, by }) if (track, c) == (i, clip) => by,
        _ => 0.0,
    };
    let bars = track
        .clips
        .iter()
        .enumerate()
        .map(|(k, c)| {
            let back = match c.own {
                Some(_) if e.picked == Some(Picked::Own { track: i, clip: k }) => ink.alpha(0.42),
                Some(_) => ink.alpha(0.24),
                None => ink.alpha(0.08),
            };
            Bar {
                peaks: e.peaks.get(&c.file).cloned().unwrap_or_default(),
                start: c.start + by(k),
                offset: c.offset,
                length: c.length,
                ink,
                back,
                cover: c.own.is_some().then(cover),
            }
        })
        .collect();
    let part = match (e.grab, e.picked) {
        (Some(Grab::Part { track, from, to }), _) if track == i => Some((from.min(to), from.max(to))),
        (None, Some(Picked::Part { track, from, to })) if track == i => Some((from, to)),
        _ => None,
    };
    let drawn = Lane { from, len, bars, part, part_ink: p.text };
    let names = track.clips.iter().enumerate().filter_map(|(k, c)| {
        let x = ((c.start + by(k) - from) / len) as f32 * w;
        let end = ((c.end() + by(k) - from) / len) as f32 * w;
        let left = x.max(0.0) + 4.0;
        let room = end.min(w) - left - 16.0;
        (room > 24.0).then_some(())?;
        let name = text(c.own.clone()?).key("ed-own-name").font(ty::CAPTION).color(p.text).truncate().max_w(room);
        let chip = el().max_w(room + 12.0).px(6.0).radius(5.0).fill(cover().alpha(0.78)).child(name);
        Some(chip.key(format!("ed-own-{i}-{k}")).pin(Some(left), Some(4.0), None, None))
    });
    el().key(format!("ed-lane-{}", track.key()))
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .on_drag(move |s: &mut AppState, d: &mut Drag, _| drag_lane(s, i, d))
        .child(
            rune::canvas_with(move |size, _| draw(&drawn, size))
                .w_full()
                .h_full()
                .a11y_hidden()
                .opacity(if track.muted { 0.4 } else { 1.0 }),
        )
        .children(names)
}

/// Over a track that takes the file held over it: a line where the file will start, with the time.
fn drop_here(e: &Editor, p: Palette, head_w: f32, w: f32, at: Option<f64>) -> El {
    // Of the words, about, in every language.
    const WORDS_W: f32 = 180.0;
    let all = Some(0.0);
    let area = el()
        .key("ed-drop")
        .pin(all, all, all, all)
        .radius(radius::CONTROL)
        .fill(p.accent.alpha(0.13))
        .border(2.0, p.accent);
    let chip = |words: String| {
        let words = text(words).key("ed-drop-words").font(ty::LABEL).color(p.text);
        el().px(12.0).py(6.0).radius(14.0).fill(cover()).border(1.0, p.accent).child(words)
    };
    let Some(at) = at else {
        return area.child(row().pin(Some(head_w + 16.0), all, None, all).center_y().child(chip(t("editor.add"))));
    };
    let (from, len) = e.window();
    let place = |time: f64| ((time - from) / len) as f32 * w;
    let (x, head) = (place(at), place(e.head));
    let clear = |a: f32| a >= 0.0 && a + WORDS_W <= w && !(a..=a + WORDS_W).contains(&head);
    let right = clear(x) || (!clear(x - WORDS_W) && x < w / 2.0);
    let words = chip(format!("{} · {}", t("editor.add_here"), playbar::clock(at as f32)));
    let words = if right {
        row().pin(Some(head_w + x + 10.0), all, None, all)
    } else {
        row().pin(None, all, Some(w - x + 10.0), all)
    }
    .center_y()
    .child(words);
    let line = el().key("ed-drop-line").pin(Some(head_w + x - 1.0), all, None, all).w(2.0).fill(p.accent);
    area.child(line).child(words)
}

/// Under an added clip and its name.
fn cover() -> Color {
    rune::oklcha(0.2, 0.03, 255.0, 1.0)
}

/// How the lanes share the height of their list.
#[derive(Clone, Copy)]
struct Size {
    lane: f32,
    stacked: bool,
}

impl Size {
    /// Lanes that do not all fit are as high as leaves one cut in half at the end of the list.
    fn of(count: usize, list: f32, was_stacked: bool) -> Self {
        let share = (list + LANE_GAP) / count.max(1) as f32 - LANE_GAP;
        let lane = if share >= LANE_MIN_H {
            share
        } else {
            let whole = ((list - LANE_MIN_H / 2.0) / (LANE_MIN_H + LANE_GAP)).floor().max(1.0);
            ((list - whole * LANE_GAP) / (whole + 0.5)).max(LANE_MIN_H)
        };
        Size { lane, stacked: lane >= if was_stacked { LINE_H } else { STACK_H } }
    }

    fn button(self) -> f32 {
        if self.stacked { (26.0 + (self.lane - STACK_H) * 0.07).clamp(26.0, 40.0) } else { 26.0 }
    }

    fn name(self) -> TextStyle {
        if !self.stacked {
            return ty::LABEL;
        }
        let size = (14.0 + (self.lane - STACK_H) * 0.035).clamp(14.0, 20.0);
        TextStyle::new(size, 700.0).lh((size * 1.35).round())
    }

    /// Stacked, as wide as the buttons with their margins.
    fn head_w(self) -> f32 {
        if self.stacked { STRIP_W + 2.0 * HEAD_PAD + 3.0 * self.button() + 2.0 * BUTTON_GAP } else { LINE_HEAD_W }
    }
}

const STRIP_W: f32 = 4.0;
const HEAD_PAD: f32 = 12.0;
const BUTTON_GAP: f32 = 6.0;

fn head(s: &AppState, p: Palette, i: usize, track: &Track, size: Size) -> El {
    let key = track.key();
    let id = track.id();
    let ink = track.shown_ink(p);
    let picked = matches!(s.redub.editor.picked,
        Some(Picked::Part { track, .. } | Picked::Own { track, .. }) if track == i);
    let free = s.redub.editor.adding.is_none();
    let b = size.button();
    let sized = |button: El| button.size(b, b).radius(b / 2.0);
    let mute = |s: &mut AppState, i: usize| change(s, |tracks| tracks[i].muted = !tracks[i].muted);
    let mute = if track.muted {
        playbar::round_button(p, &format!("ed-mute-{key}"), &MUTED, &t("editor.unmute"), true, move |s| mute(s, i))
            .checked(true)
    } else {
        icon_button_if(p, &format!("ed-mute-{key}"), &icons::VOLUME, &t("editor.mute"), true, move |s| mute(s, i))
    };
    let add = icon_button_if(p, &format!("ed-add-{key}"), &icons::PLUS, &t("editor.add"), free, move |s| {
        choose_audio(s, id);
    });
    let remove = icon_button_if(p, &format!("ed-remove-{key}"), &icons::TRASH, &t("editor.remove"), true, move |s| {
        change(s, |tracks| drop(tracks.remove(i)));
    });
    let name = text(track.name())
        .key("ed-track-name")
        .font(size.name())
        .color(if track.muted { p.text_faint } else { p.text })
        .help(track.name())
        .truncate()
        .min_w(0.0);
    let buttons = row().gap(BUTTON_GAP).center_y().children([mute, add, remove].map(sized));
    let body = if size.stacked {
        col().w_full().gap(8.0).child(name.w_full()).child(buttons)
    } else {
        row().w_full().gap(BUTTON_GAP).center_y().child(name.grow(1.0)).child(buttons)
    };
    let tint = |a: f32| ink.alpha(if track.muted { a * 0.6 } else { a });
    row()
        .key(format!("ed-head-{key}"))
        .w(size.head_w())
        .h_full()
        .center_y()
        .pl(STRIP_W + HEAD_PAD)
        .pr(HEAD_PAD)
        .fill(tint(if picked { 0.22 } else { 0.12 }))
        .group_fill(tint(0.22))
        .child(el().pin(Some(0.0), Some(0.0), None, Some(0.0)).w(STRIP_W).fill(ink))
        .child(el().pin(None, Some(0.0), Some(0.0), Some(0.0)).w(1.0).fill(p.well_rim))
        .child(body)
}

/// Seconds between the marks of the scale, at least 70 pt apart.
fn mark_step(len: f64, w: f32) -> f64 {
    let least = len * 70.0 / f64::from(w.max(70.0));
    let steps = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0];
    steps.into_iter().find(|step| *step >= least).unwrap_or(7200.0)
}

fn ruler(s: &AppState, p: Palette, w: f32) -> El {
    let (from, len) = s.redub.editor.window();
    let step = mark_step(len, w);
    let first = (from / step).ceil() as u64;
    let marks = (first..).map(|k| k as f64 * step).take_while(|at| *at < from + len - step * 0.02).flat_map(|at| {
        let x = ((at - from) / len) as f32 * w;
        let line = el().pin(Some(x), None, None, Some(0.0)).size(1.0, 6.0).fill(p.text_faint);
        let fits = x + 40.0 < w;
        let label =
            text(playbar::clock(at as f32)).font(ty::CAPTION).color(p.text_faint).pin(Some(x), Some(0.0), None, None);
        [Some(line), fits.then_some(label)].into_iter().flatten()
    });
    el().key(RULER)
        .role("slider")
        .label(t("editor.scale"))
        .help(t("editor.hint"))
        .grow(1.0)
        .min_w(0.0)
        .h(RULER_H)
        .cursor(rune::Cursor::Pointer)
        .on_drag(|s: &mut AppState, d: &mut Drag, _| drag_head(s, d))
        .children(marks)
}

fn scrollbar(s: &AppState, p: Palette, w: f32, head_w: f32) -> Option<El> {
    let e = &s.redub.editor;
    let total = e.project.as_ref()?.total();
    let (from, len) = e.window();
    e.view?;
    let thumb = el()
        .pin(Some((from / total) as f32 * w), Some(3.0), None, None)
        .size(((len / total) as f32 * w).max(16.0), 6.0)
        .radius(3.0)
        .fill(p.text_faint);
    let bar = el()
        .key("ed-scroll")
        .role("scrollbar")
        .label(t("editor.scroll"))
        .grow(1.0)
        .min_w(0.0)
        .h(12.0)
        .on_drag(move |s: &mut AppState, d: &mut Drag, _| {
            let at = f64::from((d.x / d.w.max(1.0)).clamp(0.0, 1.0)) * total;
            editor(s).view = Some(((at - len / 2.0).clamp(0.0, total - len), len));
        })
        .child(thumb);
    Some(row().w_full().child(el().w(head_w)).child(bar))
}

const RULER: &str = "ed-ruler";
const LANES: &str = "ed-lanes";
const EXPORT_H: f32 = 34.0;
const TOOLS: &str = "ed-tools";
pub(super) const TOOLBAR: &str = "ed-toolbar";

/// What the last layout came to; `None` before the first one.
#[derive(Default)]
pub(super) struct Laid {
    player: playbar::Place,
    /// Of the scale.
    lane_w: Option<f32>,
    lanes_h: Option<f32>,
    toolbar_w: Option<f32>,
    /// Of the window.
    pub(super) window_h: f32,
}

impl Laid {
    pub(super) fn read(s: &AppState, p: Palette, cx: &mut Cx<AppState>) -> Self {
        let rail = cx.layout_with(playbar::RAIL, |r| r);
        // Only the native strip of Windows has to know.
        let covered = cfg!(windows) && !shell::overlays(s, p).is_empty();
        Laid {
            player: playbar::Place { rail, scale: cx.env().scale, covered },
            lane_w: cx.layout_with(RULER, |r| r[2]),
            lanes_h: cx.layout_with(LANES, |r| r[3]),
            toolbar_w: cx.layout_with(TOOLBAR, |r| r[2]),
            window_h: cx.layout_with("root", |r| r[3]).unwrap_or(0.0),
        }
    }
}

/// What the engine does for the editor now.
pub(super) fn doing(s: &AppState) -> Option<String> {
    let e = &s.redub.editor;
    match (&e.adding, &e.asked) {
        (Some(a), _) => Some(tf("editor.adding", &[("name", &a.name)])),
        (None, Some(a)) if a.play => Some(t("editor.preparing")),
        _ => None,
    }
}

/// What goes on, in the free corner over the names; else how the tracks are used.
fn corner(s: &AppState, p: Palette, head_w: f32) -> El {
    let area = |h: f32| row().key("ed-corner").w(head_w).h(h).pr(12.0).gap(7.0).center_y();
    let busy = |words: El, help: String| {
        let words =
            words.font(ty::CAPTION.lh(RULER_H / 2.0)).color(p.text_dim).help(help).grow(1.0).min_w(0.0).max_lines(2);
        area(RULER_H).child(status_dot(p, Tone::Accent, true)).child(words)
    };
    if let Some(doing) = doing(s) {
        return busy(text(doing.clone()).key("ed-doing-name"), doing);
    }
    if let Some(run) = redub::rendering(s) {
        return busy(text(run.stage).key("ed-stage"), run.about);
    }
    if let Some((why, _)) = redub::render_blocker(s).filter(|_| redub::soon(s)) {
        return busy(text(why.clone()).key("ed-stage"), why);
    }
    area(NUMBERS_H).child(
        el().key("ed-help")
            .role("img")
            .label(t("editor.hint"))
            .help(t("editor.hint"))
            .size(NUMBERS_H, NUMBERS_H)
            .center()
            .child(icon_el(&icons::HELP, 14.0, p.text_faint)),
    )
}

fn export_label(s: &AppState) -> String {
    if redub::turn::waits(s) { t("speak.add_to_queue") } else { t("editor.export") }
}

/// As wide while it shows the progress, so that nothing moves.
fn export_w(s: &AppState) -> f32 {
    let menu = if has_video(s) { 20.0 } else { 0.0 };
    (redub::about_w(&export_label(s), ty::LABEL.size) * 1.15 + 36.0 + menu).max(96.0)
}

/// Exports, or offers video and audio; while a job runs, its progress, and a press cancels it.
fn export_button(s: &AppState, p: Palette) -> El {
    let w = export_w(s);
    if let Some(run) = redub::rendering(s) {
        let share = run.part.unwrap_or(0.0).clamp(0.0, 1.0);
        let words = if run.part.is_some() { format!("{:.0} %", share * 100.0) } else { "…".to_owned() };
        return row()
            .key("cancel-render")
            .role("button")
            .label(t("redub.cancel"))
            .help(format!("{} · {}", t("redub.cancel"), run.stage))
            .min_w(w)
            .h(EXPORT_H)
            .gap(8.0)
            .center()
            .radius(EXPORT_H / 2.0)
            .clip_rounded(EXPORT_H / 2.0)
            .fill(p.accent.alpha(0.16))
            .border(1.0, p.accent.alpha(0.6))
            .hover(p.glass_hover)
            .focusable(true)
            .on_press(redub::turn::cancel)
            .child(
                el().key("ed-export-part")
                    .pin(Some(0.0), Some(0.0), None, Some(0.0))
                    .w_frac(share)
                    .fill(p.accent.alpha(0.4)),
            )
            .child(text(words).font(ty::NUM).color(p.text).a11y_hidden())
            .child(icon_el(&icons::CLOSE, 12.0, p.text));
    }
    let block = redub::render_blocker(s);
    let free = block.is_none();
    let video = has_video(s);
    let ink = p.on_accent;
    let b = row()
        .key("ed-export")
        .role("button")
        .label(export_label(s))
        .min_w(w)
        .h(EXPORT_H)
        .gap(6.0)
        .center()
        .radius(EXPORT_H / 2.0)
        .motion(motion::UI)
        .child(text(export_label(s)).font(TextStyle::new(ty::LABEL.size, 600.0).lh(17.0)).color(ink).a11y_hidden())
        .children(video.then(|| icon_el(&icons::CHEVRON_DOWN, 12.0, ink).rotate(std::f32::consts::PI)));
    let b = accent_glass(p, b);
    let b = if let Some((why, _)) = block { b.help(why) } else { b };
    if !free {
        return b.disabled(true).opacity(0.42);
    }
    b.hover(Color::WHITE.alpha(0.1)).focusable(true).on_press(move |s: &mut AppState| {
        if video { editor(s).export_menu = !editor(s).export_menu } else { redub::export_tracks(s, false) }
    })
}

pub(super) fn export_menu(s: &AppState, p: Palette) -> Option<El> {
    if !s.redub.editor.export_menu || !shown(s) || redub::rendering(s).is_some() {
        return None;
    }
    let item = |key: &str, label: String, glyph: &'static rune::Icon, video: bool| {
        row()
            .key(key.to_owned())
            .role("menuitem")
            .label(label.clone())
            .w_full()
            .h(36.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(radius::CONTROL)
            .hover(p.glass_hover)
            .focusable(true)
            .motion(motion::UI)
            .on_press(move |s: &mut AppState| {
                editor(s).export_menu = false;
                redub::export_tracks(s, video);
            })
            .child(icon_el(glyph, 16.0, p.accent))
            .child(text(label).font(ty::LABEL).color(p.text).a11y_hidden())
    };
    let items = col()
        .w_full()
        .role("menu")
        .gap(2.0)
        .child(item("export-video", t("formats.group_video"), &icons::VIDEO, true))
        .child(item("export-audio", t("formats.group_audio"), &icons::VOLUME, false));
    let close = |s: &mut AppState| editor(s).export_menu = false;
    Some(popover(p, "ed-export-menu", "ed-export", 180.0, Align::End, close, items))
}

/// The one row under the tracks: the player, the tools and the export. Short of room, the seek bar shrinks first, then
/// the delete button loses its word, the volume folds, and at last the tools go to a line of their own.
pub(super) fn toolbar(s: &AppState, p: Palette, laid: &Laid) -> El {
    const GAP: f32 = 8.0;
    const APART: f32 = 14.0;
    let e = &s.redub.editor;
    let on = playing(s) || fetching_mix(s);
    let help = if on { t("redub.pause") } else { t("editor.play") };
    let play = playbar::play_button(p, "ed-play", on, help, toggle_play);
    let len = e.project.as_ref().map_or(0.0, Project::total) as f32;
    let rest = playbar::Rest { at: e.head as f32, len, scrub, picture: has_video(s) };
    let word_w = |words: &str| redub::about_w(words, 12.0) * 1.15;
    // Of undo, the two zooms, the bin alone, the results and the export.
    let least = 4.0 * 32.0 + word_w(&t("redub.results")) + 22.0 + export_w(s) + 5.0 * GAP;
    let named = least - 32.0 + word_w(&t("editor.cut")) + 22.0 + 22.0;
    let wide = laid.toolbar_w.unwrap_or(0.0);
    let need = playbar::row_need(&rest) + APART;
    let one_line = wide >= least + need - playbar::row_spare(&rest);
    let named_fits = if one_line { wide >= named + need } else { wide >= named };
    let tools_w = if named_fits { named } else { least };
    let cut = if named_fits {
        Button::new(t("editor.cut"))
            .small()
            .icon(&icons::TRASH)
            .key("ed-cut")
            .help(t("editor.cut_help"))
            .disabled(e.picked.is_none())
            .on_press(delete_picked)
            .build(p)
    } else {
        icon_button_if(p, "ed-cut", &icons::TRASH, &t("editor.cut_help"), e.picked.is_some(), delete_picked)
            .label(t("editor.cut"))
    };
    let undo_help = tf("speak.undo", &[("keys", &speak::UNDO_KEYS)]);
    let closer = e.window().1 > SHORTEST_VIEW_S;
    let tools = row()
        .key(TOOLS)
        .gap(GAP)
        .center_y()
        .child(icon_button_if(p, "ed-undo", &icons::UNDO, &undo_help, !e.undo.is_empty(), undo))
        .child(cut)
        .child(icon_button_if(p, "ed-zoom-out", &ZOOM_OUT, &t("editor.zoom_out"), e.view.is_some(), |s| zoom(s, 2.0)))
        .child(icon_button_if(p, "ed-zoom-in", &ZOOM_IN, &t("editor.zoom_in"), closer, |s| zoom(s, 0.5)))
        .children((!one_line).then(|| el().grow(1.0)))
        .child(
            Button::new(t("redub.results"))
                .small()
                .key("ed-results")
                .on_press(|s| s.redub.editor.results = !s.redub.editor.results)
                .build(p),
        )
        .child(export_button(s, p));
    let room = if one_line { wide - tools_w - APART } else { wide };
    let player = playbar::row_view(s, p, laid.player, room, play, other(s), &rest);
    let bar = if one_line {
        row().gap(APART).center_y().child(player).child(tools)
    } else {
        col().gap(GAP).child(player.w_full()).child(tools.w_full())
    };
    bar.key(TOOLBAR).w_full()
}

pub(super) fn view(s: &AppState, p: Palette, laid: &Laid) -> El {
    let e = &s.redub.editor;
    let w = laid.lane_w.unwrap_or(0.0);
    LANE_W.store(w.to_bits(), Relaxed);
    place_head(e);
    let tracks = e.project.as_ref().map(|p| p.tracks.as_slice()).unwrap_or_default();
    let size = Size::of(tracks.len(), laid.lanes_h.unwrap_or(0.0), e.stacked.get());
    e.stacked.set(size.stacked);
    let head_w = size.head_w();
    let exts = formats::import_extensions(s);
    let lanes = tracks.iter().enumerate().map(|(i, track)| {
        let id = track.id();
        let exts = exts.clone();
        row()
            .key(format!("ed-row-{}", track.key()))
            .role("group")
            .label(track.name())
            .w_full()
            .h(size.lane)
            .radius(radius::CONTROL)
            .fill(p.well)
            .border(1.0, p.well_rim)
            .clip_rounded(radius::CONTROL)
            .hover_group()
            .on_drop_files(move |s: &mut AppState, files, tx| {
                let at = tx.drop_point().and_then(|at| landing(editor(s), at, w));
                super::handoff::bring_in(s, files.to_vec(), move |s, files| add(s, id, files, at));
            })
            .accepts_files(move |path| formats::has_ext(path, &exts))
            .on_drop_hover(move |s: &mut AppState, over, tx| {
                let at = tx.drop_point().and_then(|at| landing(editor(s), at, w));
                editor(s).over = over.then_some((id, at));
            })
            .on_drop_move(move |s: &mut AppState, at, _| {
                let e = editor(s);
                e.over = Some((id, landing(e, at, w)));
            })
            .child(head(s, p, i, track, size))
            .child(lane(s, p, i, track, w))
            .children(e.over.filter(|over| over.0 == id).map(|over| drop_here(e, p, head_w, w, over.1)))
    });
    let lanes = col()
        .key(LANES)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(LANE_GAP)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(10.0)
        .children(lanes);
    let line = el()
        .key("ed-playhead")
        .pin(Some(-5.0), Some(NUMBERS_H), None, Some(0.0))
        .w(10.0)
        .live_offset(head_at())
        .child(el().pin(Some(4.0), Some(4.0), None, Some(0.0)).w(2.0).fill(p.text))
        .child(el().pin(Some(0.0), Some(0.0), None, None).size(10.0, 10.0).radius(5.0).fill(p.text));
    let over = el().pin(Some(head_w), Some(0.0), Some(0.0), Some(0.0)).child(line);
    let timeline = col()
        .key("ed-timeline")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .child(row().w_full().child(corner(s, p, head_w)).child(ruler(s, p, w)))
        .child(lanes)
        .child(over);
    col().key("editor").w_full().grow(1.0).min_h(0.0).gap(8.0).child(timeline).children(scrollbar(s, p, w, head_w))
}

static MUTED: rune::Icon = rune::Icon {
    name: "muted",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 6.2H5L8.2 3.4V12.6L5 9.8H2.6Z"/><path d="M10.8 6.2L14 9.8M14 6.2L10.8 9.8"/></g>"#,
};

static ZOOM_IN: rune::Icon = rune::Icon {
    name: "zoom-in",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><circle cx="7" cy="7" r="4.4"/><path d="M10.4 10.4L13.6 13.6M5 7H9M7 5V9"/></g>"#,
};

static ZOOM_OUT: rune::Icon = rune::Icon {
    name: "zoom-out",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"><circle cx="7" cy="7" r="4.4"/><path d="M10.4 10.4L13.6 13.6M5 7H9"/></g>"#,
};

pub(super) const DEMO_MIX: &str = "/tmp/mix.wav";

pub(super) fn demo(s: &mut AppState) {
    let duration = 161.0;
    // Phrases of a few seconds with rests between them, each track at its own pace.
    let sound = |pace: f64, phase: f64, rest: f64| {
        let loud = move |k: u32| {
            let at = f64::from(k) / PEAKS_PER_S;
            let phrase = ((at / pace + phase).sin() - rest).max(0.0);
            (255.0 * phrase * (0.55 + 0.45 * (at * 9.1 + phase).sin().abs())) as u8
        };
        Peaks::new((0..(duration * PEAKS_PER_S) as u32).map(loud).collect())
    };
    let whole = |file: &str| Clip { file: file.into(), own: None, start: 0.0, offset: 0.0, length: duration };
    let track = |kind, number, file: &str| Track { kind, number, muted: false, clips: vec![whole(file)] };
    let mut tracks = vec![
        track(TrackKind::Speaker, Some(1), "speaker-1.flac"),
        track(TrackKind::Speaker, Some(2), "speaker-2.flac"),
        track(TrackKind::Music, None, "music.flac"),
        track(TrackKind::Effects, None, "effects.flac"),
    ];
    tracks[1].cut(52.0, 78.0);
    let jingle =
        Clip { file: "own-1.flac".into(), own: Some("jingle.mp3".into()), start: 96.0, offset: 0.0, length: 31.0 };
    tracks[2].cut(90.0, 130.0);
    tracks[2].clips.push(jingle);
    tracks[3].muted = true;
    let e = editor(s);
    *e = Editor {
        project: Some(Project {
            id: "0123456789ab".into(),
            folder: "/tmp/tracks".into(),
            duration,
            has_video: false,
            personal: false,
            tracks,
        }),
        picked: Some(Picked::Part { track: 0, from: 20.0, to: 41.0 }),
        head: 63.0,
        ..Default::default()
    };
    e.undo.push(Vec::new());
    e.preview = Some((Vec::new(), DEMO_MIX.into()));
    e.peaks = HashMap::from([
        ("speaker-1.flac".into(), sound(5.0, 0.0, 0.1)),
        ("speaker-2.flac".into(), sound(5.0, 3.1, 0.2)),
        ("music.flac".into(), sound(40.0, 1.2, -0.8)),
        ("effects.flac".into(), sound(2.3, 0.7, 0.6)),
        ("own-1.flac".into(), sound(9.0, 0.4, -0.4)),
    ]);
}

/// [`demo`] with four people.
pub(super) fn demo_many(s: &mut AppState) {
    demo(s);
    if let Some(p) = &mut editor(s).project {
        for number in [3, 4] {
            let track = Track { number: Some(number), ..p.tracks[number as usize - 3].clone() };
            p.tracks.insert(number as usize - 1, track);
        }
    }
}

pub(super) fn demo_video(s: &mut AppState) {
    if let Some(p) = &mut editor(s).project {
        p.has_video = true;
    }
}

/// A file is held over the music.
pub(super) fn demo_drop(s: &mut AppState) {
    editor(s).over = Some(((TrackKind::Music, None), Some(30.0)));
}

#[cfg(test)]
impl Editor {
    pub(super) fn ask_for_test(&mut self, req: u64) {
        self.asked = Some(Asked { req, edit: Vec::new(), play: true });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::queue::{self, listen};
    use rune::runtime::{Env, Runtime};
    use serde_json::json;

    fn opened(has_video: bool) -> AppState {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        open_two_tracks(&mut s, has_video);
        s
    }

    fn open_two_tracks(s: &mut AppState, has_video: bool) {
        let track = |kind: &str, number: Option<u32>, file: &str| {
            json!({"track": kind, "number": number, "file": file, "path": format!("/p/{file}"),
                   "peaks": "/p/none.peaks", "duration_s": 60.0})
        };
        let made = json!({
            "id": "0123456789ab", "folder": "/p", "duration_s": 60.0, "has_video": has_video,
            "tracks": [track("speaker", Some(1), "speaker-1.flac"), track("music", None, "music.flac")],
        });
        redub::open_for_test(s, "/a/interview.mp4");
        open(s, project(serde_json::from_value(made).unwrap(), false));
    }

    fn spans(s: &AppState, track: usize) -> Vec<(f64, f64, f64)> {
        let p = s.redub.editor.project.as_ref().unwrap();
        p.tracks[track].clips.iter().map(|c| (c.start, c.offset, c.length)).collect()
    }

    fn answer(s: &mut AppState, id: u64, result: Result<serde_json::Value, EngineError>) {
        on_engine(s, &EngineMsg::Response { id, result });
    }

    fn asked(s: &AppState) -> &[(String, serde_json::Value)] {
        s.shell.asked.as_deref().unwrap()
    }

    /// Studio with a mix the player can open, while the queue makes a text.
    fn beside_the_queue(mix: &str) -> AppState {
        let mut s = listen::tests::app();
        queue::add(&mut s, listen::tests::new("a text"));
        listen::tests::begin(&mut s, "text");
        open_two_tracks(&mut s, false);
        let edit = s.redub.editor.project.as_ref().unwrap().edit();
        editor(&mut s).preview = Some((edit, mix.into()));
        s
    }

    fn heard(s: &AppState) -> Option<(&Path, playbar::Status)> {
        s.playbar.now.as_ref().map(|n| (n.path.as_path(), n.status))
    }

    #[test]
    fn a_queued_text_that_is_made_leaves_the_mix_in_the_player() {
        let (mix, text) = ("/p/mix.wav", listen::tests::Made::new("beside-studio.wav"));
        let mut s = beside_the_queue(mix);
        toggle_play(&mut s);
        listen::tests::finish(&mut s, "text", &text);
        assert_eq!(heard(&s), Some((Path::new(mix), playbar::Status::Playing)));
        toggle_play(&mut s);
        listen::advance(&mut s);
        assert_eq!(heard(&s), Some((Path::new(mix), playbar::Status::Paused)));
        change(&mut s, |tracks| tracks.truncate(1));
        listen::advance(&mut s);
        assert_eq!(heard(&s), None, "a change after a pause starts nothing");
        toggle_play(&mut s);
        listen::advance(&mut s);
        assert_eq!(heard(&s), None, "the mix with the change is on its way");
        let req = s.redub.editor.asked.as_ref().unwrap().req;
        answer(&mut s, req, Ok(json!({ "path": "/p/changed.wav", "duration_s": 60.0 })));
        listen::advance(&mut s);
        assert_eq!(heard(&s), Some((Path::new("/p/changed.wav"), playbar::Status::Playing)));
        s.playbar.now.as_mut().unwrap().status = playbar::Status::Ended;
        listen::on_ended(&mut s);
        assert_eq!(heard(&s), Some((text.0.as_path(), playbar::Status::Playing)), "its turn is after the mix");
    }

    #[test]
    fn a_mix_that_does_not_come_gives_the_player_to_the_queue() {
        let text = listen::tests::Made::new("no-mix.wav");
        let mut s = beside_the_queue("/p/mix.wav");
        change(&mut s, |tracks| tracks.truncate(1));
        toggle_play(&mut s);
        listen::tests::finish(&mut s, "text", &text);
        assert_eq!(heard(&s), None);
        let id = s.redub.editor.asked.as_ref().unwrap().req;
        let failed = Err(EngineError::new("internal", "No mix."));
        shell::engine_says(&mut s, &EngineMsg::Response { id, result: failed });
        assert_eq!(heard(&s), Some((text.0.as_path(), playbar::Status::Playing)));
    }

    #[test]
    fn a_deleted_part_leaves_the_rest_in_place_and_comes_back() {
        let mut s = opened(false);
        editor(&mut s).picked = Some(Picked::Part { track: 0, from: 10.0, to: 20.0 });
        delete_picked(&mut s);
        assert_eq!(spans(&s, 0), [(0.0, 0.0, 10.0), (20.0, 20.0, 40.0)]);
        assert_eq!(spans(&s, 1), [(0.0, 0.0, 60.0)]);
        editor(&mut s).picked = Some(Picked::Part { track: 0, from: 5.0, to: 30.0 });
        delete_picked(&mut s);
        assert_eq!(spans(&s, 0), [(0.0, 0.0, 5.0), (30.0, 30.0, 30.0)]);
        undo(&mut s);
        undo(&mut s);
        assert_eq!(spans(&s, 0), [(0.0, 0.0, 60.0)]);
        assert!(s.redub.editor.undo.is_empty());
    }

    #[test]
    fn own_audio_lands_at_the_playhead_and_lengthens_a_recording_only() {
        for (has_video, total) in [(false, 75.0), (true, 60.0)] {
            let mut s = opened(has_video);
            seek(&mut s, 50.0);
            add(
                &mut s,
                (TrackKind::Music, None),
                vec![FullPath::full(std::env::temp_dir().join("a.mp3")).unwrap()],
                None,
            );
            assert_eq!(asked(&s)[0].0, "redub.tracks_add");
            assert!(s.redub.editor.waiting());
            let got = json!({"file": "own-1.flac", "path": "/p/own-1.flac", "peaks": "/p/none.peaks",
                             "duration_s": 25.0, "name": "a.mp3"});
            answer(&mut s, 1, Ok(got));
            assert_eq!(spans(&s, 1), [(0.0, 0.0, 60.0), (50.0, 0.0, 25.0)]);
            assert_eq!(s.redub.editor.project.as_ref().unwrap().total(), total);
        }
    }

    #[test]
    fn a_mix_of_an_edit_that_changed_meanwhile_is_made_again() {
        let mut s = opened(false);
        toggle_play(&mut s);
        change(&mut s, |tracks| tracks[1].muted = true);
        answer(&mut s, 1, Ok(json!({"path": "/p/preview-1.wav", "duration_s": 60.0})));
        assert!(s.redub.editor.preview.is_none());
        let (method, params) = &asked(&s)[1];
        assert_eq!((method.as_str(), &params["tracks"][1]["muted"]), ("redub.tracks_preview", &json!(true)));
        assert_eq!(
            params["tracks"][0]["clips"],
            json!([{"file": "speaker-1.flac", "start_s": 0.0, "offset_s": 0.0, "length_s": 60.0}])
        );
    }

    #[test]
    fn a_project_the_engine_removed_is_closed() {
        let mut s = opened(false);
        toggle_play(&mut s);
        let mut gone = EngineError::new("not_found", "The tracks were removed.");
        gone.reason = Some("tracks_gone".into());
        answer(&mut s, 1, Err(gone));
        assert!(s.redub.editor.project.is_none());
        assert_eq!(s.shell.toasts.len(), 1);
    }

    fn window(s: AppState, size: (f32, f32)) -> Runtime<AppState> {
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let mut rt = Runtime::with_text(s, super::super::view, size, Env::new(true, 1.0), text);
        settled(&mut rt);
        rt
    }

    fn settled(rt: &mut Runtime<AppState>) {
        rt.frame(0.0);
        for _ in 0..40 {
            if !rt.frame(0.1) {
                break;
            }
        }
    }

    fn rects(rt: &Runtime<AppState>, prefix: &str) -> Vec<[f32; 4]> {
        let all = rt.elements();
        all.iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with(prefix))).map(|e| e.rect).collect()
    }

    #[test]
    fn the_tracks_share_all_the_height_under_the_scale() {
        for size in [(1040.0, 620.0), (1040.0, 700.0), (1320.0, 900.0), (1900.0, 1000.0), (2560.0, 1440.0)] {
            for count in [1, 2, 4, 6] {
                for plays in [false, true] {
                    let case = format!("{size:?} {count} tracks, playing {plays}");
                    let mut s = AppState::default();
                    redub::scene_editor_many(&mut s, plays);
                    editor(&mut s).project.as_mut().unwrap().tracks.truncate(count);
                    let rt = window(s, size);
                    let (list, rows) = (rects(&rt, "ed-lanes")[0], rects(&rt, "ed-row-"));
                    assert_eq!(rows.len(), count, "{case}");
                    let end = rows[count - 1][1] + rows[count - 1][3];
                    assert!(rows.iter().all(|r| (r[3] - rows[0][3]).abs() < 1.1), "{case}: {rows:?}");
                    let bottom = list[1] + list[3];
                    let cut = rows.iter().map(|r| (bottom - r[1]) / r[3]).find(|part| (0.4..0.6).contains(part));
                    assert!(cut.is_some() || (end - bottom).abs() < 1.0, "{case}: {rows:?} in {list:?}");
                    let bottom = [rects(&rt, "result-card"), rects(&rt, TOOLBAR)].concat()[0];
                    assert!((bottom[1] - list[1] - list[3]).abs() < 13.0, "{case}: {list:?} over {bottom:?}");
                }
            }
        }
    }

    #[test]
    fn a_header_changes_its_shape_once_and_not_back_and_forth() {
        let shapes = |heights: &[f32]| {
            let mut stacked = false;
            let mut changes = 0;
            for list in heights {
                let now = Size::of(4, *list, stacked).stacked;
                changes += u32::from(now != stacked);
                stacked = now;
            }
            changes
        };
        let growing: Vec<f32> = (200..500).map(|h| h as f32 + if h % 2 == 0 { 8.0 } else { -8.0 }).collect();
        assert_eq!(shapes(&growing), 1);
        assert_eq!(Size::of(2, 100.0, false).head_w(), LINE_HEAD_W);
        assert!(Size::of(2, 900.0, false).head_w() < LINE_HEAD_W);
    }

    fn head_of(rt: &Runtime<AppState>) -> f64 {
        rt.state.redub.editor.head
    }

    #[test]
    fn the_player_is_in_the_row_here_and_in_the_bar_elsewhere() {
        let bars = |rt: &Runtime<AppState>| (rects(rt, "ed-player").len(), rects(rt, "playbar-dock").len());
        for plays in [false, true] {
            let mut s = AppState::default();
            redub::scene_editor_many(&mut s, plays);
            let mut rt = window(s, (1040.0, 700.0));
            assert_eq!(bars(&rt), (1, 0));
            assert_eq!(rects(&rt, playbar::RAIL).len(), 1);
            rt.state.screen = crate::state::Screen::Speak;
            rt.invalidate();
            settled(&mut rt);
            assert_eq!(bars(&rt), (0, usize::from(plays)));
        }
        let mut s = AppState::default();
        redub::scene_editor_many(&mut s, false);
        let (status, from) = (playbar::Status::Playing, playbar::Source::Speak);
        playbar::scene_now(
            &mut s,
            "/tmp/take.wav",
            "A take".to_owned(),
            Said::key("playbar.speak_result"),
            from,
            status,
            5.0,
            14.0,
        );
        assert_eq!(bars(&window(s, (1040.0, 700.0))), (1, 1));
    }

    #[test]
    fn the_player_row_looks_the_same_before_and_after_play() {
        let places = |plays: bool| {
            let mut s = AppState::default();
            redub::scene_editor_many(&mut s, plays);
            let rt = window(s, (1320.0, 900.0));
            ["ed-player", "pb-seek", "pb-volume", "pb-loop", "pb-speed", "ed-tools", "ed-lanes"]
                .map(|key| rects(&rt, key)[0])
        };
        assert_eq!(places(false), places(true));
    }

    fn press(rt: &mut Runtime<AppState>, key: &str) {
        let [left, top, w, h] = rects(rt, key)[0];
        let (x, y) = (left + w / 2.0, top + h / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settled(rt);
    }

    #[test]
    fn one_button_exports_shows_the_progress_and_cancels() {
        let sent = |rt: &Runtime<AppState>| asked(&rt.state).iter().map(|(m, p)| (m.clone(), p.clone())).next_back();
        for video in [false, true] {
            let mut s = AppState::default();
            redub::scene_editor_many(&mut s, false);
            s.shell.asked = Some(Vec::new());
            if video {
                demo_video(&mut s);
            }
            let mut rt = window(s, (1040.0, 700.0));
            press(&mut rt, "ed-export");
            if video {
                assert!(sent(&rt).is_none(), "a video asks what to make first");
                let (menu, row) = (rects(&rt, "ed-export-menu-panel")[0], rects(&rt, TOOLBAR)[0]);
                assert!(menu[1] + menu[3] <= row[1] + 1.0 && menu[1] > 0.0, "{menu:?} over {row:?}");
                assert!(rects(&rt, "export-video")[0][1] < rects(&rt, "export-audio")[0][1]);
                press(&mut rt, "export-video");
                assert!(rects(&rt, "ed-export-menu-panel").is_empty());
            }
            let (method, params) = sent(&rt).unwrap();
            let output = if video { "video" } else { "audio" };
            assert_eq!((method.as_str(), params["output"].as_str()), ("redub.tracks_export", Some(output)));
            press(&mut rt, "cancel-render");
            rt.update(|s, _| {
                let id = asked(s).len() as u64;
                redub::on_engine(s, &EngineMsg::Response { id, result: Ok(json!({ "job": "job1" })) });
            });
            assert_eq!(sent(&rt).unwrap().0, "redub.cancel");
        }
    }

    #[test]
    fn the_seek_bar_and_the_playhead_move_each_other() {
        for plays in [false, true] {
            let mut s = AppState::default();
            redub::scene_editor_many(&mut s, plays);
            let mut rt = window(s, (1320.0, 900.0));
            for (key, part) in [("pb-seek", 0.25), (RULER, 0.75)] {
                let [x, y, w, h] = rects(&rt, key)[0];
                rt.pointer_move(x + w * part, y + h / 2.0);
                rt.pointer_down(x + w * part, y + h / 2.0);
                rt.pointer_up(x + w * part, y + h / 2.0);
                settled(&mut rt);
                rt.update(|s, tx| {
                    settle(s, tx);
                });
                let want = 161.0 * f64::from(part);
                assert!((head_of(&rt) - want).abs() < 1.5, "{key} {plays}: {}", head_of(&rt));
                if let Some(n) = &rt.state.playbar.now {
                    // While it plays, the playhead runs on by the clock for up to a second after the last report.
                    assert!((f64::from(n.pos_s) - head_of(&rt)).abs() < 1.1, "{key}: {}", n.pos_s);
                }
                let rail = rects(&rt, playbar::RAIL)[0];
                for knob in rects(&rt, "pb-knob-end") {
                    assert!((knob[2] / rail[2] - part).abs() < 0.01, "{key}: {knob:?} on {rail:?}");
                }
            }
        }
    }

    #[test]
    fn while_the_original_plays_the_playhead_stays_and_space_pauses_it() {
        let mut s = AppState::default();
        redub::scene_editor_original(&mut s);
        s.shell.asked = Some(Vec::new());
        let head = s.redub.editor.head;
        assert_eq!(other(&s), Some(t("redub.ab_original")));
        let mut rt = window(s, (1040.0, 700.0));
        assert_eq!(head_of(&rt), head);
        on_key(&mut rt.state, &KeyEvent { key: Key::Text(" ".into()), mods: Default::default() }, &Tx::default());
        assert_eq!(rt.state.playbar.now.as_ref().unwrap().status, playbar::Status::Paused);
        assert!(asked(&rt.state).is_empty());
        toggle_play(&mut rt.state);
        assert_eq!(asked(&rt.state)[0].0, "redub.tracks_preview");
    }

    #[test]
    fn a_held_space_plays_or_pauses_the_edit_once() {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let hold = |rt: &mut Runtime<AppState>| {
            let space = KeyEvent { key: Key::Text(" ".into()), mods: Default::default() };
            rt.on_key = Some(crate::ui::on_key);
            rt.key(space.clone());
            rt.frame(0.1);
            for _ in 0..5 {
                rt.repeat_key(space.clone());
                rt.frame(0.1);
            }
        };
        let mut s = AppState::default();
        redub::scene_editor_many(&mut s, false);
        s.shell.asked = Some(Vec::new());
        let mut rt = window(s, (1040.0, 700.0));
        hold(&mut rt);
        assert_eq!(asked(&rt.state).len(), 1);
        assert!(rt.state.redub.editor.asked.as_ref().is_some_and(|a| a.play));

        let mut s = AppState::default();
        redub::scene_editor_original(&mut s);
        let mut rt = window(s, (1040.0, 700.0));
        hold(&mut rt);
        assert_eq!(rt.state.playbar.now.as_ref().unwrap().status, playbar::Status::Paused);
    }

    #[test]
    fn another_file_does_not_lose_the_edit_even_while_a_job_runs() {
        let folder = std::env::temp_dir().join(format!("mimvox-editor-swap-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("project")).unwrap();
        let full = |name: &str| FullPath::full(folder.join(name)).unwrap();
        for name in ["first.wav", "second.wav"] {
            std::fs::write(folder.join(name), b"RIFF").unwrap();
        }
        let mut s = AppState::default();
        redub::scene_editor_many(&mut s, true);
        redub::set_file(&mut s, full("first.wav"));
        demo(&mut s);
        editor(&mut s).project.as_mut().unwrap().folder = folder.join("project");
        change(&mut s, |tracks| tracks.truncate(1));
        let edited = s.redub.editor.project.as_ref().unwrap().tracks.clone();
        playbar::scene_now(
            &mut s,
            DEMO_MIX,
            "first.wav".to_owned(),
            Said::key("redub.what_mix"),
            playbar::Source::Redub,
            playbar::Status::Playing,
            5.0,
            161.0,
        );

        redub::run_for_test(&mut s, true);
        let mut rt = window(s, (1320.0, 900.0));
        let area = rects(&rt, "file-row")[0];
        let at = Some((area[0] + area[2] / 2.0, area[1] + area[3] / 2.0));
        rt.drop_files(vec![folder.join("second.wav")], at);
        settled(&mut rt);
        assert!(rt.state.redub.editor.project.is_none() && rt.state.redub.busy());
        assert!(rt.state.playbar.now.is_none() && rt.state.shell.toasts.is_empty());
        redub::set_file(&mut rt.state, full("first.wav"));
        assert_eq!(rt.state.redub.editor.project.as_ref().unwrap().tracks, edited);

        redub::set_file(&mut rt.state, full("second.wav"));
        std::fs::write(folder.join("first.wav"), b"RIFF of another recording").unwrap();
        redub::set_file(&mut rt.state, full("first.wav"));
        assert!(rt.state.redub.editor.project.is_none(), "the tracks are not of this recording");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_dragged_file_lights_the_track_under_it_or_the_place_to_open_it() {
        let mut s = AppState::default();
        redub::scene_editor_many(&mut s, false);
        let mut rt = window(s, (1320.0, 900.0));
        let middle = |r: [f32; 4]| Some((r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
        let sound = || vec![PathBuf::from("/tmp/bell.wav")];
        let (track, header) = (middle(rects(&rt, "ed-lane-music0")[0]), middle(rects(&rt, "ed-head-music0")[0]));
        let area = middle(rects(&rt, "file-row")[0]);
        for (at, start) in [(track, 80.5), (header, 0.0)] {
            rt.drag_files(sound(), at);
            settled(&mut rt);
            assert_eq!(rt.state.redub.editor.over.unwrap().0, (TrackKind::Music, None));
            assert!((rt.state.redub.editor.over.unwrap().1.unwrap() - start).abs() < 0.5);
            assert_eq!(rects(&rt, "ed-drop-line").len(), 1);
            assert!(!rt.state.formats.over);
        }
        rt.drag_files(sound(), area);
        settled(&mut rt);
        assert_eq!((rt.state.redub.editor.over, rt.state.formats.over), (None, true));
        rt.drag_files_leave();
        settled(&mut rt);
        assert_eq!((rt.state.redub.editor.over, rt.state.formats.over), (None, false));
    }

    #[test]
    fn a_file_dropped_on_a_track_goes_to_that_track() {
        let folder = std::env::temp_dir().join(format!("mimvox-editor-drop-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("bell.wav");
        std::fs::write(&file, b"RIFF").unwrap();
        let mut s = AppState::default();
        redub::scene_editor_many(&mut s, false);
        s.shell.asked = Some(Vec::new());
        let mut rt = window(s, (1320.0, 900.0));
        let lane = rects(&rt, "ed-lane-music0")[0];
        let at = Some((lane[0] + lane[2] / 2.0, lane[1] + lane[3] / 2.0));
        rt.drag_files(vec![file.clone()], at);
        settled(&mut rt);
        rt.drop_files(vec![file], at);
        settled(&mut rt);
        let (method, params) = asked(&rt.state).last().unwrap();
        assert_eq!(method, "redub.tracks_add");
        assert!(params["path"].as_str().unwrap().ends_with("bell.wav"));
        let adding = rt.state.redub.editor.adding.as_ref().unwrap();
        assert_eq!(adding.track, (TrackKind::Music, None));
        let half = rt.state.redub.editor.project.as_ref().unwrap().total() / 2.0;
        assert!((adding.at - half).abs() < 0.5, "it starts where it is let go, not at the playhead: {}", adding.at);
        assert!(!rt.state.formats.over, "the window does not wait for the file any more");
        assert!(rt.state.redub.editor.project.is_some(), "the window's own drop stays out of it");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_file_chosen_in_the_dialog_is_added_and_closing_it_adds_nothing() {
        let folder = std::env::temp_dir().join(format!("mimvox-editor-pick-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("bell.wav");
        std::fs::write(&file, b"RIFF").unwrap();
        let mut s = opened(false);
        for choice in [None, Some(file)] {
            assert!(asked(&s).is_empty());
            editor(&mut s).picking = true;
            chosen(&mut s, (TrackKind::Speaker, Some(1)), choice);
            assert!(!s.redub.editor.picking);
        }
        assert_eq!(asked(&s)[0].0, "redub.tracks_add");
        assert_eq!(s.redub.editor.adding.as_ref().unwrap().track, (TrackKind::Speaker, Some(1)));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_quiet_track_is_drawn_as_tall_as_a_loud_one_but_silence_is_not() {
        let tallest = |loud: Vec<u8>| Peaks::new(loud).heights(0.0, 3.0).0;
        assert_eq!(tallest(vec![10, 250, 100]), 1.0);
        assert_eq!(tallest(vec![4, 40, 16]), 1.0);
        assert!(tallest(vec![0, 3, 1]) < 0.2);
    }

    #[test]
    fn zooming_keeps_the_playhead_in_sight() {
        let mut s = opened(false);
        seek(&mut s, 45.0);
        zoom(&mut s, 0.5);
        assert_eq!(s.redub.editor.window(), (30.0, 30.0));
        zoom(&mut s, 0.5);
        assert_eq!(s.redub.editor.window(), (37.5, 15.0));
        zoom(&mut s, 8.0);
        assert_eq!(s.redub.editor.view, None);
    }

    #[test]
    fn the_scale_keeps_its_marks_apart() {
        assert_eq!(mark_step(60.0, 700.0), 10.0);
        assert_eq!(mark_step(3600.0, 700.0), 600.0);
        assert_eq!(mark_step(2.0, 700.0), 1.0);
    }
}
