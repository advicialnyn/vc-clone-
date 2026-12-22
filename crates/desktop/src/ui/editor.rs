use super::components::{Button, Tone, accent_glass, icon_button, icon_button_if, icon_el, icons, status_dot};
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
use rune::{Color, Drag, El, Key, KeyEvent, Phase, Shape, Tx, col, el, row, text};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

const PEAKS_PER_S: f64 = 50.0;
const HEAD_W: f32 = 200.0;
const LANE_MIN_H: f32 = 44.0;
const LANE_GAP: f32 = 6.0;
const RULER_H: f32 = 28.0;
/// Of the ruler, for its numbers; the playhead starts under them.
const NUMBERS_H: f32 = 17.0;
/// Of the file and mode rows side by side, in every language.
const ONE_ROW_W: f32 = 1240.0;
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

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Project {
    id: String,
    folder: PathBuf,
    /// Of the recording.
    duration: f64,
    has_video: bool,
    /// Holds something made in Personal mode.
    personal: bool,
    tracks: Vec<Track>,
}

impl Project {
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Picked {
    Part { track: usize, from: f64, to: f64 },
    Own { track: usize, clip: usize },
}

#[derive(Clone, Copy, Debug)]
enum Grab {
    Part { track: usize, from: f64, to: f64 },
    Own { track: usize, clip: usize, by: f64 },
    Head,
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
    pub(super) results: bool,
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

pub(super) fn open(s: &mut AppState, made: protocol::TracksProject) {
    let whole =
        |sound: TrackFile| Clip { file: sound.file, own: None, start: 0.0, offset: 0.0, length: sound.duration_s };
    let tracks = made
        .tracks
        .into_iter()
        .map(|t| Track { kind: t.track, number: t.number, muted: false, clips: vec![whole(t.sound)] })
        .collect();
    let personal = redub::source_is_personal(s);
    let project = Project {
        id: made.id,
        folder: made.folder,
        duration: made.duration_s,
        has_video: made.has_video,
        personal,
        tracks,
    };
    *editor(s) = Editor { project: Some(project), ..Default::default() };
    editor(s).read_peaks();
}

fn preview_path(s: &AppState) -> Option<&PathBuf> {
    s.redub.editor.preview.as_ref().map(|(_, path)| path)
}

fn playing(s: &AppState) -> bool {
    preview_path(s).is_some_and(|path| playbar::playing(s, path))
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

fn toggle_play(s: &mut AppState) {
    if playing(s) {
        playbar::pause(s);
        return;
    }
    let e = &s.redub.editor;
    let Some(p) = &e.project else { return };
    if e.asked.as_ref().is_some_and(|a| a.play) {
        editor(s).asked = None;
        return;
    }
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
        super::handoff::bring_in(s, vec![path], move |s, files| add(s, track, files));
    }
}

fn add(s: &mut AppState, track: TrackId, files: Vec<FullPath>) {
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
    let at = if p.has_video && head >= p.duration - 0.05 { 0.0 } else { head };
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

pub(super) fn personal(s: &AppState) -> bool {
    s.redub.editor.project.as_ref().is_some_and(|p| p.personal)
}

fn shown(s: &AppState) -> bool {
    s.screen == crate::state::Screen::Redub && redub::splitting(s) && s.redub.editor.project.is_some()
}

/// The playhead follows what plays; true when the part shown moved with it.
pub(super) fn settle(s: &mut AppState, tx: &mut Tx) -> bool {
    if !shown(s) {
        return false;
    }
    let grabbed = matches!(s.redub.editor.grab, Some(Grab::Head));
    let at = preview_path(s).and_then(|path| playbar::heard_at(s, path)).filter(|_| !grabbed);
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

pub(super) fn on_key(s: &mut AppState, ev: &KeyEvent) -> bool {
    if !shown(s) {
        return false;
    }
    match &ev.key {
        Key::Delete | Key::Backspace => delete_picked(s),
        Key::Command('z') if !ev.mods.shift => undo(s),
        Key::Text(t) if t == " " && !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt) => toggle_play(s),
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
    let e = editor(s);
    let at = time_at(e, d);
    if d.phase != Phase::Up {
        e.grab = Some(Grab::Head);
        e.head = at;
        place_head(e);
        return;
    }
    e.grab = None;
    if !d.cancelled() {
        seek(s, at);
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
    let ink = track.ink(p);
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
    let id = track.id();
    el().key(format!("ed-lane-{}", track.key()))
        .role("group")
        .label(track.name())
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(radius::SMALL)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .clip_rounded(radius::SMALL)
        .on_drag(move |s: &mut AppState, d: &mut Drag, _| drag_lane(s, i, d))
        .on_drop_files(move |s: &mut AppState, files, _| {
            super::handoff::bring_in(s, files.to_vec(), move |s, files| add(s, id, files));
        })
        .child(
            rune::canvas_with(move |size, _| draw(&drawn, size))
                .w_full()
                .h_full()
                .a11y_hidden()
                .opacity(if track.muted { 0.25 } else { 1.0 }),
        )
        .children(names)
}

/// Under an added clip and its name.
fn cover() -> Color {
    rune::oklcha(0.2, 0.03, 255.0, 1.0)
}

/// An icon button for a row that is not as tall as the others.
pub(super) fn small(button: El) -> El {
    button.size(26.0, 26.0).radius(13.0)
}

fn head(s: &AppState, p: Palette, i: usize, track: &Track) -> El {
    let key = track.key();
    let id = track.id();
    let (glyph, mute) = if track.muted { (&MUTED, t("editor.unmute")) } else { (&icons::VOLUME, t("editor.mute")) };
    let free = s.redub.editor.adding.is_none();
    row()
        .key(format!("ed-head-{key}"))
        .w(HEAD_W - 8.0)
        .h_full()
        .gap(4.0)
        .center_y()
        .child(el().size(8.0, 8.0).radius(4.0).fill(track.ink(p)))
        .child(
            text(track.name())
                .font(ty::LABEL)
                .color(if track.muted { p.text_faint } else { p.text })
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .ml(4.0),
        )
        .child(small(icon_button(p, &format!("ed-mute-{key}"), glyph, &mute, move |s| {
            change(s, |tracks| tracks[i].muted = !tracks[i].muted);
        })))
        .child(small(icon_button_if(p, &format!("ed-add-{key}"), &icons::PLUS, &t("editor.add"), free, move |s| {
            choose_audio(s, id);
        })))
        .child(small(icon_button(p, &format!("ed-remove-{key}"), &icons::TRASH, &t("editor.remove"), move |s| {
            change(s, |tracks| drop(tracks.remove(i)));
        })))
}

fn stamp(secs: f64) -> String {
    let t = secs.max(0.0) as u64;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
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
        let label = text(stamp(at)).font(ty::CAPTION).color(p.text_faint).pin(Some(x), Some(0.0), None, None);
        [Some(line), fits.then_some(label)].into_iter().flatten()
    });
    el().key(RULER)
        .role("slider")
        .label(t("editor.scale"))
        .grow(1.0)
        .min_w(0.0)
        .h(RULER_H)
        .cursor(rune::Cursor::Pointer)
        .on_drag(|s: &mut AppState, d: &mut Drag, _| drag_head(s, d))
        .children(marks)
}

fn scrollbar(s: &AppState, p: Palette, w: f32) -> Option<El> {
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
    Some(row().w_full().child(el().w(HEAD_W)).child(bar))
}

pub(super) const RULER: &str = "ed-ruler";

fn toolbar(s: &AppState, p: Palette) -> El {
    let e = &s.redub.editor;
    let total = e.project.as_ref().map_or(0.0, Project::total);
    let on = playing(s) || e.asked.as_ref().is_some_and(|a| a.play);
    let play = el()
        .key("ed-play")
        .role("button")
        .label(if on { t("redub.pause") } else { t("editor.play") })
        .help(if on { t("redub.pause") } else { t("editor.play") })
        .size(40.0, 40.0)
        .radius(20.0)
        .center()
        .hover(Color::WHITE.alpha(0.1))
        .focusable(true)
        .motion(motion::UI)
        .on_press(toggle_play)
        .child(icon_el(if on { &icons::PAUSE } else { &icons::PLAY }, 16.0, p.on_accent));
    let doing = match (&e.adding, &e.asked) {
        (Some(a), _) => Some(tf("editor.adding", &[("name", &a.name)])),
        (None, Some(a)) if a.play => Some(t("editor.preparing")),
        _ => None,
    };
    let doing = doing.map(|why| {
        row()
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .child(status_dot(p, Tone::Accent, true))
            .child(text(why).font(ty::CAPTION).color(p.text_dim).truncate())
    });
    let zoomed = e.window().1;
    row()
        .key("ed-toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(accent_glass(p, play))
        .child(text(format!("{} / {}", stamp(e.head), stamp(total))).font(ty::NUM).color(p.text_dim))
        .children(doing)
        .child(el().grow(1.0))
        .child(icon_button_if(
            p,
            "ed-undo",
            &icons::UNDO,
            &tf("speak.undo", &[("keys", &speak::UNDO_KEYS)]),
            !e.undo.is_empty(),
            undo,
        ))
        .child(
            Button::new(t("editor.cut"))
                .small()
                .icon(&icons::TRASH)
                .key("ed-cut")
                .help(t("editor.cut_help"))
                .disabled(e.picked.is_none())
                .on_press(delete_picked)
                .build(p),
        )
        .child(icon_button_if(p, "ed-zoom-out", &ZOOM_OUT, &t("editor.zoom_out"), e.view.is_some(), |s| zoom(s, 2.0)))
        .child(icon_button_if(p, "ed-zoom-in", &ZOOM_IN, &t("editor.zoom_in"), zoomed > SHORTEST_VIEW_S, |s| {
            zoom(s, 0.5);
        }))
        .child(
            Button::new(t("redub.results"))
                .small()
                .key("ed-results")
                .on_press(|s| s.redub.editor.results = !s.redub.editor.results)
                .build(p),
        )
}

/// `lane_w`: the laid-out width of the scale.
pub(super) fn view(s: &AppState, p: Palette, lane_w: Option<f32>) -> El {
    let w = lane_w.unwrap_or(0.0);
    LANE_W.store(w.to_bits(), Relaxed);
    place_head(&s.redub.editor);
    let tracks = s.redub.editor.project.as_ref().map(|p| p.tracks.as_slice()).unwrap_or_default();
    let lanes = tracks.iter().enumerate().map(|(i, track)| {
        row()
            .key(format!("ed-row-{}", track.key()))
            .w_full()
            .grow(1.0)
            .min_h(LANE_MIN_H)
            .gap(8.0)
            .child(head(s, p, i, track))
            .child(lane(s, p, i, track, w))
    });
    let lanes = col()
        .key("ed-lanes")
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
    let over = el().pin(Some(HEAD_W), Some(0.0), Some(0.0), Some(0.0)).child(line);
    let timeline = col()
        .key("ed-timeline")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .child(row().w_full().child(el().w(HEAD_W)).child(ruler(s, p, w)))
        .child(lanes)
        .child(over);
    col()
        .key("editor")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .child(toolbar(s, p))
        .child(timeline)
        .children(scrollbar(s, p, w))
}

/// Whether the file and the modes fit side by side over a scale `lane_w` wide.
pub(super) fn one_row(lane_w: Option<f32>) -> bool {
    lane_w.is_some_and(|w| w + HEAD_W >= ONE_ROW_W)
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

#[cfg(test)]
impl Editor {
    pub(super) fn ask_for_test(&mut self, req: u64) {
        self.asked = Some(Asked { req, edit: Vec::new(), play: true });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::runtime::{Env, Runtime};
    use serde_json::json;

    fn opened(has_video: bool) -> AppState {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        let track = |kind: &str, number: Option<u32>, file: &str| {
            json!({"track": kind, "number": number, "file": file, "path": format!("/p/{file}"),
                   "peaks": "/p/none.peaks", "duration_s": 60.0})
        };
        let made = json!({
            "id": "0123456789ab", "folder": "/p", "duration_s": 60.0, "has_video": has_video,
            "tracks": [track("speaker", Some(1), "speaker-1.flac"), track("music", None, "music.flac")],
        });
        open(&mut s, serde_json::from_value(made).unwrap());
        s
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
            add(&mut s, (TrackKind::Music, None), vec![FullPath::full(std::env::temp_dir().join("a.mp3")).unwrap()]);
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
                for bar in [false, true] {
                    let case = format!("{size:?} {count} tracks, player bar {bar}");
                    let mut s = AppState::default();
                    redub::scene_editor_many(&mut s, bar);
                    editor(&mut s).project.as_mut().unwrap().tracks.truncate(count);
                    let rt = window(s, size);
                    let (list, rows) = (rects(&rt, "ed-lanes")[0], rects(&rt, "ed-row-"));
                    assert_eq!(rows.len(), count, "{case}");
                    let end = rows[count - 1][1] + rows[count - 1][3];
                    assert!(rows.iter().all(|r| (r[3] - rows[0][3]).abs() < 1.1), "{case}: {rows:?}");
                    let least = rows[0][3] <= LANE_MIN_H + 0.5 && end > list[1] + list[3];
                    assert!(least || (end - list[1] - list[3]).abs() < 1.0, "{case}: {end} in {list:?}");
                    let bottom = rects(&rt, "redub-bottom")[0];
                    assert!((bottom[1] - list[1] - list[3]).abs() < 13.0, "{case}: {list:?} over {bottom:?}");
                }
            }
        }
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
        assert_eq!(rt.state.redub.editor.adding.as_ref().unwrap().track, (TrackKind::Music, None));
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
