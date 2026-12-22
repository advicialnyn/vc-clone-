//! The shared mini player: one track plays at a time, from any screen.

use super::components::{Button, Tone, accent_glass, badge, glass_edge, icon_el, icons};
use super::queue::listen;
use super::shell;
use super::theme::{Palette, motion, radius, ty};
use crate::i18n::{Said, t, tf};
use crate::state::{AppState, Screen};
use rune::{Align, Color, Drag, El, Key, Phase, Side, col, el, row, text};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Acquire, Ordering::Relaxed, Ordering::Release, fence};

pub const SPEEDS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

const STEP_S: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Speak,
    Redub,
    Record,
    Voices,
    Design,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Playing,
    Paused,
    Ended,
}

#[derive(Clone, Debug)]
pub struct Now {
    /// The file; for a live stream its first chunk until [`finish_live`] names the finished take.
    pub path: PathBuf,
    pub title: Said,
    pub what: Said,
    pub source: Source,
    pub status: Status,
    pub pos_s: f32,
    pub len_s: f32,
    pub live: bool,
    /// While `live`: the part of the text generated so far (0..1), `None` when not known.
    pub loaded: Option<f32>,
    /// The audio player's id of this track (reports about another one are ignored).
    track: u64,
    /// The video this sound belongs to: its picture can show over the bar.
    pub video: Option<PathBuf>,
    pub item: Option<u64>,
}

pub struct PlaybarState {
    pub now: Option<Now>,
    /// (player id, position when started/resumed, deadline): if the track has not moved by then, the output device
    /// is stale (the PC slept, the device changed) and the player is reopened once.
    watch: Option<(u64, f32, f64)>,
    retried: Option<u64>,
    /// The seek knob is being dragged: whether the track was playing when it was grabbed.
    scrub: Option<bool>,
    pub looped: bool,
    pub speed: f32,
    pub speed_menu: bool,
    /// The volume slider of a row that has no room for it.
    volume_menu: bool,
    /// 0..1, kept between runs; `muted` keeps the level to come back to.
    pub volume: f32,
    pub muted: bool,
    /// Off once the user pauses or closes the player: the queue then starts no track by itself.
    pub listening: bool,
    /// With `Some`, opened files are kept here instead of being played; each counts as 10 s of sound.
    #[cfg(test)]
    pub opened: Option<Vec<PathBuf>>,
    /// The picture covers the screen between the header and the bar; otherwise it is a thumbnail in the bar.
    pub video_big: bool,
    /// The big picture took the window full screen; `video_full_seen`: the window has been full screen since.
    video_full: bool,
    video_full_seen: bool,
}

impl Default for PlaybarState {
    fn default() -> Self {
        PlaybarState {
            now: None,
            watch: None,
            retried: None,
            scrub: None,
            looped: false,
            speed: 1.0,
            speed_menu: false,
            volume_menu: false,
            volume: super::onboarding::setting("player_volume")
                .and_then(|v| v.as_f64())
                .map_or(1.0, |v| (v as f32).clamp(0.0, 1.0)),
            muted: super::onboarding::setting("player_muted").and_then(|v| v.as_bool()).unwrap_or(false),
            listening: true,
            #[cfg(test)]
            opened: None,
            video_big: false,
            video_full: false,
            video_full_seen: false,
        }
    }
}

fn player_call<T>(s: &AppState, f: impl FnOnce(&crate::audio::Player) -> anyhow::Result<T>) -> Result<T, String> {
    let p = s.player.as_ref().ok_or_else(|| shell::audio_unavailable(s))?;
    shell::guard(|| f(p))
        .map_err(|_| t("playbar.unavailable"))?
        .map_err(|e| super::errors::logged(&t("playbar.not_played"), e))
}

fn player_do(s: &AppState, f: impl FnOnce(&crate::audio::Player)) {
    if let Some(p) = &s.player {
        let _ = shell::guard(|| f(p));
    }
}

#[cfg(test)]
const OPENED_S: f32 = 10.0;

/// The track's id and length in seconds.
fn open(s: &mut AppState, path: &Path, live: bool) -> Result<(u64, f32), String> {
    #[cfg(test)]
    if let Some(opened) = &mut s.playbar.opened {
        opened.push(path.to_path_buf());
        return Ok((opened.len() as u64, OPENED_S));
    }
    let (looped, speed, volume) = (s.playbar.looped, s.playbar.speed, gain(s));
    player_call(s, |p| {
        p.set_loop(looped);
        p.set_speed(speed);
        p.set_volume(volume);
        p.play(path, live)
    })
}

/// Where the live track was, and its length with `path` at its end, in seconds.
fn append(s: &mut AppState, path: &Path) -> Result<(f32, f32), String> {
    #[cfg(test)]
    if let (Some(opened), Some(n)) = (&mut s.playbar.opened, &s.playbar.now) {
        opened.push(path.to_path_buf());
        return Ok((n.pos_s, n.len_s + OPENED_S));
    }
    player_call(s, |p| Ok((p.position_s(), p.enqueue(path)?)))
}

fn start(s: &mut AppState, path: &Path, title: Said, what: Said, source: Source, live: bool) -> Result<(), String> {
    s.queue.play_req = None;
    // A stream that reported an error (the device went away) cannot play: open the output again first.
    if s.player.as_ref().is_some_and(|p| shell::guard(|| p.error()).ok().flatten().is_some()) {
        shell::restart_audio(s);
    }
    let (track, len_s) = open(s, path, live)?;
    s.playbar.now = Some(Now {
        path: path.to_path_buf(),
        title,
        what,
        source,
        status: Status::Playing,
        pos_s: 0.0,
        len_s,
        live,
        loaded: None,
        track,
        video: None,
        item: None,
    });
    s.playbar.video_big = false;
    s.playbar.watch = Some((track, 0.0, shell::clock_now(s) + STALL_S));
    jump(track, 0.0, len_s);
    Ok(())
}

fn restart_track(s: &mut AppState, n: &Now, at: f32) -> Result<(), String> {
    let video_big = s.playbar.video_big;
    let parts = live_parts(s, n);
    match &parts {
        Some((id, parts)) => attach(s, *id, parts, n.title.get(), n.loaded)?,
        None => start(s, &n.path, n.title.clone(), n.what.clone(), n.source, n.live)?,
    }
    if let Some(m) = s.playbar.now.as_mut() {
        (m.video, m.item) = (n.video.clone(), n.item);
    }
    s.playbar.video_big = video_big && n.video.is_some();
    if at > 0.0 && (!n.live || parts.is_some()) {
        seek(s, at);
        if let Some(m) = &s.playbar.now {
            s.playbar.watch = Some((m.track, m.pos_s, shell::clock_now(s) + STALL_S));
        }
    }
    Ok(())
}

/// The queue item a live track is and its parts made so far: all it takes to open the track again.
fn live_parts(s: &AppState, n: &Now) -> Option<(u64, Vec<PathBuf>)> {
    let (id, parts, ..) = super::speak::live_parts(s)?;
    (n.live && n.item == Some(id) && !parts.is_empty()).then(|| (id, parts.to_vec()))
}

/// How long a started track may stay at 0:00 before the output is taken for stale.
const STALL_S: f64 = 1.5;
/// The player stops up to 42 ms before the end of a live track to wait for the next part.
const WAIT_S: f32 = 0.05;

fn waits(n: &Now, pos_s: f32) -> bool {
    n.live && pos_s >= n.len_s - WAIT_S
}

/// The sound shows in the track editor's own row, not in the bar.
fn in_row(s: &AppState) -> bool {
    super::editor::shown(s) && s.playbar.now.as_ref().is_some_and(|n| n.source == Source::Redub)
}

/// The bar is on the screen.
/// No track of the player has it.
const STILL: u64 = u64::MAX;

pub(super) fn docked(s: &AppState) -> bool {
    s.playbar.now.is_some() && !in_row(s)
}

pub fn settle(s: &mut AppState, tx: &mut rune::Tx) -> bool {
    glide(s, tx);
    if !super::editor::shown(s) {
        s.playbar.volume_menu = false;
        s.playbar.speed_menu &= s.playbar.now.is_some();
    }
    let n = s.playbar.now.as_ref();
    PLAYING.store(n.is_some_and(|n| n.status == Status::Playing), Relaxed);
    SPEED.store(s.playbar.speed.to_bits(), Relaxed);
    let video = n.is_some_and(|n| n.video.is_some());
    // Whatever put the big picture away (Esc, a tab, the player's ×) also ends the full screen it took.
    let full_now = super::winplace::full_screen();
    if s.playbar.video_full && !(video && s.playbar.video_big) {
        s.playbar.video_full = false;
        if full_now {
            tx.toggle_full_screen();
        }
    }
    // Left full screen some other way (the window manager's key): the picture leaves it too.
    if s.playbar.video_full && s.playbar.video_full_seen && !full_now {
        s.playbar.video_full = false;
    }
    s.playbar.video_full_seen = s.playbar.video_full && full_now;
    let still = if video { None } else { super::editor::still(s) };
    let show = (video || still.is_some()) && !s.shell.scripted();
    let size = if s.playbar.video_big && video { super::video::BIG } else { super::video::SMALL };
    let held = n.and_then(|n| Some((n.video.as_deref()?, n.track, n.pos_s)));
    let held = held.or(still.as_ref().map(|(path, at)| (path.as_path(), STILL, *at)));
    super::video::follow(held.map(|(path, track, at)| super::video::Want { path, track, size, at, shown: show }));
    // A paused or finished track does not redraw by itself: look again until the first frame of a shown video is in.
    if show && super::video::pixels().is_some_and(|p| p.size() == (0, 0)) {
        tx.wake_at(shell::clock_now(s) + 0.05);
    }
    let Some((track, from, due)) = s.playbar.watch else { return false };
    let now = shell::clock_now(s);
    if now < due {
        tx.wake_at(due);
        return false;
    }
    s.playbar.watch = None;
    let Some(n) = s.playbar.now.clone().filter(|n| n.track == track && n.status == Status::Playing) else {
        return false;
    };
    let pos = s.player.as_ref().and_then(|p| shell::guard(|| p.position_s()).ok()).unwrap_or(n.pos_s);
    if (pos - from).abs() > 1e-3 || waits(&n, pos) {
        return false;
    }
    if s.playbar.retried == Some(track) {
        shell::toast(s, Tone::Danger, t("playbar.no_response"));
        return true;
    }
    shell::restart_audio(s);
    match restart_track(s, &n, from) {
        Ok(()) => {
            if let Some(m) = &s.playbar.now {
                s.playbar.retried = Some(m.track);
            }
        }
        Err(e) => shell::toast(s, Tone::Danger, e),
    }
    true
}

pub fn play(
    s: &mut AppState,
    path: &Path,
    title: impl Into<Said>,
    what: impl Into<Said>,
    source: Source,
) -> Result<(), String> {
    start(s, path, title.into(), what.into(), source, false)
}

pub fn toggle(
    s: &mut AppState,
    path: &Path,
    title: impl Into<Said>,
    what: impl Into<Said>,
    source: Source,
) -> Result<(), String> {
    if s.playbar.now.as_ref().is_some_and(|n| n.path == path && !n.live) {
        toggle_pause(s);
        return Ok(());
    }
    play(s, path, title, what, source)
}

/// Loaded and audible (not paused, not ended).
#[cfg(not(feature = "appstore"))]
pub fn sounding(s: &AppState) -> bool {
    s.playbar.now.as_ref().is_some_and(|n| n.status == Status::Playing)
}

pub fn playing(s: &AppState, path: &Path) -> bool {
    s.playbar.now.as_ref().is_some_and(|n| n.status == Status::Playing && n.path == path)
}

/// Nothing is loaded, or the track has ended.
pub fn free(s: &AppState) -> bool {
    s.playbar.now.as_ref().is_none_or(|n| n.status == Status::Ended)
}

/// The queue item that plays while it is still being made.
pub fn live_item(s: &AppState) -> Option<u64> {
    s.playbar.now.as_ref().filter(|n| n.live)?.item
}

/// Plays a queue item that is still being made, from the start; `parts` are its files so far.
pub fn attach(
    s: &mut AppState,
    item: u64,
    parts: &[PathBuf],
    title: String,
    loaded: Option<f32>,
) -> Result<(), String> {
    let Some((first, rest)) = parts.split_first() else { return Err(t("playbar.not_played")) };
    start(s, first, title.into(), Said::key("playbar.speak_live"), Source::Speak, true)?;
    if let Some(n) = s.playbar.now.as_mut() {
        n.item = Some(item);
    }
    for part in rest {
        if let Err(e) = enqueue(s, part) {
            eprintln!("mimvox: a part of the speech could not be played: {e}");
        }
    }
    loading(s, loaded);
    Ok(())
}

pub fn play_item(s: &mut AppState, item: u64, path: &Path, title: String) -> Result<(), String> {
    start(s, path, title.into(), Said::key("playbar.speak_result"), Source::Speak, false)?;
    if let Some(n) = s.playbar.now.as_mut() {
        n.item = Some(item);
    }
    Ok(())
}

pub fn enqueue(s: &mut AppState, path: &Path) -> Result<(), String> {
    if !s.playbar.now.as_ref().is_some_and(|n| n.live) {
        return Err(t("playbar.not_streaming"));
    }
    let (pos_s, len_s) = append(s, path)?;
    grown(s, pos_s, len_s);
    Ok(())
}

/// The live track is `len_s` long now; `pos_s` is where it was just before.
fn grown(s: &mut AppState, pos_s: f32, len_s: f32) {
    let now = shell::clock_now(s);
    let Some(n) = s.playbar.now.as_mut() else { return };
    let waited = waits(n, pos_s);
    n.len_s = len_s;
    if n.status == Status::Ended {
        n.status = Status::Playing;
    }
    if waited && n.status == Status::Playing {
        s.playbar.watch = Some((n.track, pos_s, now + STALL_S));
    }
}

/// While streaming: how much of the text has been generated (0..1), `None` when not known. It only grows.
pub fn loading(s: &mut AppState, part: Option<f32>) {
    if let Some(n) = s.playbar.now.as_mut().filter(|n| n.live) {
        n.loaded = match (n.loaded, part) {
            (Some(was), Some(now)) => Some(was.max(now.clamp(0.0, 1.0))),
            (was, now) => now.map(|v| v.clamp(0.0, 1.0)).or(was),
        };
    }
}

/// With `take` (the finished take's playback file and title) the bar shows the track as that take. The length is
/// final now, so the knob goes to where the sound is on it.
pub fn finish_live(s: &mut AppState, take: Option<(&Path, String)>) {
    if !s.playbar.now.as_ref().is_some_and(|n| n.live) {
        return;
    }
    player_do(s, |p| p.set_live(false));
    let len = s.player.as_ref().and_then(|p| shell::guard(|| p.duration_s()).ok());
    let pos = s.player.as_ref().and_then(|p| shell::guard(|| p.position_s()).ok());
    if let Some(n) = s.playbar.now.as_mut() {
        n.live = false;
        n.loaded = None;
        n.what = Said::key("playbar.speak_result");
        if let Some(l) = len {
            n.len_s = l;
        }
        if let Some(p) = pos {
            n.pos_s = p.min(n.len_s);
        }
        if let Some((path, title)) = take {
            n.path = path.to_path_buf();
            n.title = title.into();
        }
        if n.len_s > 0.0 {
            place(n.pos_s / n.len_s, true);
        }
    }
}

pub fn pause(s: &mut AppState) {
    if !s.playbar.now.as_ref().is_some_and(|n| n.status == Status::Playing) {
        return;
    }
    player_do(s, |p| p.pause());
    let pos = s.player.as_ref().and_then(|p| shell::guard(|| p.position_s()).ok());
    s.playbar.watch = None;
    if let Some(n) = s.playbar.now.as_mut() {
        n.status = Status::Paused;
        if let Some(pos) = pos {
            n.pos_s = pos;
        }
    }
}

/// An ended track starts again from the beginning.
pub fn resume(s: &mut AppState) {
    let Some(n) = s.playbar.now.clone() else { return };
    if n.status == Status::Playing {
        return;
    }
    s.queue.play_req = None;
    let from = if n.status == Status::Ended { 0.0 } else { n.pos_s };
    if s.shell.scripted() {
        if let Some(m) = s.playbar.now.as_mut() {
            m.pos_s = from;
            m.status = Status::Playing;
            jump(m.track, from, m.len_s);
        }
        return;
    }
    let errored = s.player.as_ref().is_some_and(|p| shell::guard(|| p.error()).ok().flatten().is_some());
    let loaded = !errored && s.player.as_ref().is_some_and(|p| shell::guard(|| p.resume()).unwrap_or(false));
    if !loaded {
        if n.live && live_parts(s, &n).is_none() {
            s.playbar.now = None;
            return;
        }
        if errored || s.player.is_none() {
            shell::restart_audio(s);
        }
        if let Err(e) = restart_track(s, &n, from) {
            shell::toast(s, Tone::Danger, e);
        }
        return;
    }
    if let Some(m) = s.playbar.now.as_mut() {
        m.pos_s = from;
        m.status = Status::Playing;
        jump(m.track, from, m.len_s);
        s.playbar.watch = Some((m.track, from, shell::clock_now(s) + STALL_S));
    }
}

pub fn toggle_pause(s: &mut AppState) {
    match s.playbar.now.as_ref().map(|n| n.status) {
        Some(Status::Playing) => {
            s.playbar.listening = false;
            pause(s);
        }
        Some(_) => {
            s.playbar.listening = true;
            resume(s);
        }
        None => {}
    }
}

/// The user's ×: the queue goes on in silence.
pub fn close(s: &mut AppState) {
    s.playbar.listening = false;
    stop(s);
}

pub fn stop(s: &mut AppState) {
    player_do(s, |p| p.stop());
    s.playbar.now = None;
    s.playbar.watch = None;
    s.playbar.speed_menu = false;
    s.queue.play_req = None;
}

pub fn stop_from(s: &mut AppState, source: Source) {
    if s.playbar.now.as_ref().is_some_and(|n| n.source == source) {
        stop(s);
    }
}

pub fn stop_path(s: &mut AppState, paths: &[&Path]) {
    if s.playbar.now.as_ref().is_some_and(|n| paths.contains(&n.path.as_path())) {
        stop(s);
    }
}

fn begin_scrub(s: &mut AppState) {
    if s.playbar.scrub.is_some() {
        return;
    }
    let was_playing = s.playbar.now.as_ref().is_some_and(|n| n.status == Status::Playing);
    if was_playing {
        pause(s);
    }
    s.playbar.scrub = Some(was_playing);
}

/// `at` is `None` when the drag was cancelled.
fn end_scrub(s: &mut AppState, at: Option<f32>) {
    let Some(was_playing) = s.playbar.scrub.take() else {
        if let Some(at) = at {
            seek(s, at); // a click without a drag
        }
        return;
    };
    if let Some(at) = at {
        seek(s, at);
    }
    if was_playing {
        resume(s);
    }
}

/// The seek bar is dragged to `at` seconds (`None`: the drag was cancelled); the sound jumps once, to where it is let
/// go (no "scrubbing" noise).
pub(super) fn scrub(s: &mut AppState, at: Option<f32>, done: bool) {
    if done {
        end_scrub(s, at);
        return;
    }
    begin_scrub(s);
    if let (Some(n), Some(at)) = (s.playbar.now.as_mut(), at) {
        n.pos_s = at;
    }
}

/// The length the whole bar stands for: an estimate of the finished speech while a live track knows its `loaded` part.
fn span_s(n: &Now) -> f32 {
    match n.loaded {
        Some(part) if n.live && part > 0.0 => n.len_s / part,
        _ => n.len_s,
    }
}

/// The position (seconds) a press at `part` (0..1) of the bar goes to.
fn land_s(n: &Now, part: f32) -> f32 {
    (part * span_s(n)).min(n.len_s)
}

pub fn seek(s: &mut AppState, pos_s: f32) {
    let Some(n) = s.playbar.now.as_ref() else { return };
    let pos = pos_s.clamp(0.0, n.len_s);
    player_do(s, |p| p.seek(pos));
    if let Some(n) = s.playbar.now.as_mut() {
        n.pos_s = pos;
        if n.status == Status::Ended {
            n.status = Status::Paused;
        }
        jump(n.track, pos, n.len_s);
        if let Some((t, from, _)) = &mut s.playbar.watch
            && *t == n.track
        {
            *from = pos;
        }
    }
}

pub fn set_loop(s: &mut AppState, on: bool) {
    s.playbar.looped = on;
    player_do(s, |p| p.set_loop(on));
}

fn gain(s: &AppState) -> f32 {
    if s.playbar.muted { 0.0 } else { s.playbar.volume }
}

/// `keep`: write it to the settings (at the end of a drag, not on every move).
pub fn set_volume(s: &mut AppState, volume: f32, keep: bool) {
    s.playbar.volume = volume.clamp(0.0, 1.0);
    s.playbar.muted = false;
    let v = gain(s);
    player_do(s, |p| p.set_volume(v));
    if keep {
        save_volume(s);
    }
}

fn toggle_mute(s: &mut AppState) {
    if s.playbar.volume <= 0.0 {
        (s.playbar.volume, s.playbar.muted) = (1.0, false);
    } else {
        s.playbar.muted = !s.playbar.muted;
    }
    let v = gain(s);
    player_do(s, |p| p.set_volume(v));
    save_volume(s);
}

fn save_volume(s: &AppState) {
    if s.shell.scripted() {
        return;
    }
    super::onboarding::save_setting("player_volume", serde_json::json!(s.playbar.volume));
    super::onboarding::save_setting("player_muted", serde_json::json!(s.playbar.muted));
}

pub(super) fn autoplay_button(s: &AppState, p: Palette) -> El {
    let on = s.settings.autoplay;
    Button::new(if on { t("playbar.autoplay_on") } else { t("playbar.autoplay_off") })
        .small()
        .secondary()
        .icon(if on { &icons::VOLUME } else { &VOLUME_OFF })
        .key("autoplay")
        .help(t("playbar.autoplay_help"))
        .on_press(|s| super::settings::set_autoplay(s, !s.settings.autoplay))
        .build(p)
}

const VOLUME_W: f32 = 72.0;
const VOLUME_STEP: f32 = 0.05;

pub(super) fn volume(s: &AppState, p: Palette) -> El {
    const TRACK: f32 = 4.0;
    const KNOB: f32 = 12.0;
    let v = gain(s);
    let off = v <= 0.0;
    let icon = round_button(
        p,
        "pb-mute",
        if off { &VOLUME_OFF } else { &icons::VOLUME },
        &if off { t("playbar.unmute") } else { t("playbar.mute") },
        false,
        toggle_mute,
    );
    let inner = VOLUME_W - KNOB;
    let fill = el()
        .key("pb-volume-fill")
        .h(TRACK)
        .w(inner * v + KNOB / 2.0)
        .radius(TRACK / 2.0)
        .gradient(p.accent_top, p.accent);
    let knob = el()
        .key("pb-volume-knob")
        .size(KNOB, KNOB)
        .pin(Some(inner * v), Some((TRACK - KNOB) / 2.0), None, None)
        .radius(KNOB / 2.0)
        .fill(Color::WHITE.alpha(0.85))
        .border(1.0, p.accent.alpha(0.6));
    let track = el().w_full().h(TRACK).radius(TRACK / 2.0).fill(p.well).border(1.0, p.well_rim).child(fill).child(knob);
    let pct = format!("{:.0} %", v * 100.0);
    let slider = col()
        .key("pb-volume")
        .role("slider")
        .label(t("playbar.volume"))
        .help(tf("playbar.volume_value", &[("value", &pct)]))
        .w(VOLUME_W)
        .h(28.0)
        .justify_center()
        .range_value(f64::from(v), 0.0, 1.0)
        .a11y_value(pct)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .child(track)
        .on_step(move |s: &mut AppState, steps, _| set_volume(s, v + steps as f32 * VOLUME_STEP, true))
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx| {
            if d.cancelled() {
                return;
            }
            let at = ((d.x - KNOB / 2.0) / (d.w - KNOB).max(1.0)).clamp(0.0, 1.0);
            if d.phase == Phase::Move {
                tx.instant();
            }
            set_volume(s, at, d.phase == Phase::Up);
        });
    row().gap(2.0).center_y().child(icon).child(slider)
}

pub fn set_speed(s: &mut AppState, speed: f32) {
    s.playbar.speed = speed;
    s.playbar.speed_menu = false;
    player_do(s, |p| p.set_speed(speed));
}

pub fn sink() -> crate::audio::PlaySink {
    let progress = super::events::Latest::new(|s: &mut AppState, (track, pos, len): (u64, f32, f32)| {
        on_progress(s, track, pos, len)
    });
    epoch();
    // Every report feeds the knob's clock; only one that changes the time shown (`shows`) goes to the UI thread.
    let sent = (AtomicU64::new(0), AtomicU64::new(0));
    std::sync::Arc::new(move |ev| match ev {
        crate::audio::PlayEvent::Progress { track, pos_s, len_s, jumped } => {
            report(track, pos_s, len_s, jumped, std::time::Instant::now());
            #[cfg(windows)]
            super::seekstrip::tick();
            let (last_pos, last_len) = unpack(sent.1.load(Relaxed));
            if sent.0.load(Relaxed) != track || (last_len - len_s).abs() > 1e-3 || shows(last_pos, pos_s, len_s) {
                sent.0.store(track, Relaxed);
                sent.1.store(pack(pos_s, len_s), Relaxed);
                progress.send((track, pos_s, len_s));
            }
        }
        crate::audio::PlayEvent::Ended { track } => super::events::post_if(move |s| on_ended(s, track)),
    })
}

// The knob and the fill are placed by live values (`rune::Live`): a set draws one frame of the bar without
// running the view (a view run per position cost three whole-window frames).

/// Points as f32 bits; 0 until the bar has been laid out once.
static RAIL_W: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The fraction of the track shown now, as f32 bits.
static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// A fraction of a pixel, so the knob glides also on a long track.
const KNOB_STEP_PT: f32 = 0.05;
const GLIDE_HZ: f64 = 30.0;
/// Windows: the seek strip draws the fill and the knob, so the bar draws neither and does not glide.
static STRIP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where the track was at a moment: the audio thread's report, or where a seek or a start put it.
#[derive(Clone, Copy, Debug)]
struct Heard {
    track: u64,
    pos_s: f32,
    len_s: f32,
    at: std::time::Instant,
    /// Changes when the position jumped (a seek, a start, a loop): the knob follows at once, backwards too.
    jump: u64,
}

/// A seqlock with one writer: the writer never waits (it is the audio callback), a reader retries while a write is
/// under way.
struct Slot {
    seq: AtomicU64,
    v: [AtomicU64; 6],
}

impl Slot {
    const fn new() -> Self {
        Slot { seq: AtomicU64::new(0), v: [const { AtomicU64::new(0) }; 6] }
    }

    fn write(&self, v: [u64; 6]) {
        let seq = self.seq.load(Relaxed);
        self.seq.store(seq + 1, Relaxed);
        fence(Release);
        for (slot, x) in self.v.iter().zip(v) {
            slot.store(x, Relaxed);
        }
        self.seq.store(seq + 2, Release);
    }

    /// `None` before the first write.
    fn read(&self) -> Option<[u64; 6]> {
        loop {
            let seq = self.seq.load(Acquire);
            if seq == 0 {
                return None;
            }
            if seq.is_multiple_of(2) {
                let v = self.v.each_ref().map(|slot| slot.load(Relaxed));
                fence(Acquire);
                if self.seq.load(Relaxed) == seq {
                    return Some(v);
                }
            }
            std::hint::spin_loop();
        }
    }
}

fn epoch() -> std::time::Instant {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(std::time::Instant::now)
}

fn nanos(at: std::time::Instant) -> u64 {
    at.saturating_duration_since(epoch()).as_nanos() as u64
}

fn pack(pos_s: f32, len_s: f32) -> u64 {
    (u64::from(pos_s.to_bits()) << 32) | u64::from(len_s.to_bits())
}

fn unpack(v: u64) -> (f32, f32) {
    (f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32))
}

/// After a seek, how long a report from before it may still be on its way.
const QUIET: std::time::Duration = std::time::Duration::from_millis(150);

/// What the knob follows. The audio thread and the UI thread each write a slot of their own, so neither waits for
/// the other and a report from before a seek cannot overwrite it; `heard` picks the one to follow.
struct Feed {
    /// Track, position and length, time, the audio thread's jump count.
    audio: Slot,
    /// Track, position and length, time, the seek count, the audio jump count at the seek, quiet until.
    seek: Slot,
}

impl Feed {
    const fn new() -> Self {
        Feed { audio: Slot::new(), seek: Slot::new() }
    }

    /// Audio thread only.
    fn report(&self, track: u64, pos_s: f32, len_s: f32, jumped: bool, at: std::time::Instant) {
        let jumps = self.audio.read().map_or(0, |v| v[3]) + u64::from(jumped);
        self.audio.write([track, pack(pos_s, len_s), nanos(at), jumps, 0, 0]);
    }

    /// UI thread only.
    fn jump(&self, track: u64, pos_s: f32, len_s: f32, at: std::time::Instant) {
        let seen = self.audio.read().map_or(0, |v| v[3]);
        let seeks = self.seek.read().map_or(0, |v| v[3]) + 1;
        self.seek.write([track, pack(pos_s, len_s), nanos(at), seeks, seen, nanos(at + QUIET)]);
    }

    /// A report counts once the audio thread has jumped since the last seek (the seek itself, a loop) or once it is
    /// newer than `QUIET` after it.
    fn heard(&self) -> Option<Heard> {
        let seek = self.seek.read();
        let audio = self.audio.read();
        let (seeks, seen, quiet) = seek.map_or((0, 0, 0), |v| (v[3], v[4], v[5]));
        let from = match (audio, seek) {
            (Some(a), _) if a[3] > seen || a[2] >= quiet => a,
            (_, Some(s)) => s,
            (Some(a), None) => a,
            (None, None) => return None,
        };
        let (pos_s, len_s) = unpack(from[1]);
        let audio_jumps = audio.map_or(0, |a| a[3]);
        Some(Heard {
            track: from[0],
            pos_s,
            len_s,
            at: epoch() + std::time::Duration::from_nanos(from[2]),
            jump: (seeks << 32) | (audio_jumps & 0xffff_ffff),
        })
    }
}

static FEED: Feed = Feed::new();

/// Audio thread: no locks.
pub(super) fn report(track: u64, pos_s: f32, len_s: f32, jumped: bool, at: std::time::Instant) {
    FEED.report(track, pos_s, len_s, jumped, at);
}

/// UI thread. The knob goes to the new position without easing.
pub(super) fn jump(track: u64, pos_s: f32, len_s: f32) {
    // Tests run in parallel, and a slot with two writers at once can stay locked for good.
    #[cfg(test)]
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(test)]
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    FEED.jump(track, pos_s, len_s, std::time::Instant::now());
}

fn heard() -> Option<Heard> {
    FEED.heard()
}

static PLAYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Any thread: where `track` is now, for a video's picture to follow.
pub(super) fn position(track: u64) -> Option<f32> {
    let h = heard().filter(|h| h.track == track)?;
    if !PLAYING.load(Relaxed) {
        return Some(h.pos_s);
    }
    let speed = f32::from_bits(SPEED.load(Relaxed));
    Some((h.pos_s + h.at.elapsed().as_secs_f32().min(1.0) * speed).min(h.len_s.max(h.pos_s)))
}

/// Where the track of `path` is now, playing or not; `None` when it is not loaded.
pub(super) fn heard_at(s: &AppState, path: &Path) -> Option<f64> {
    let n = s.playbar.now.as_ref().filter(|n| n.path == path)?;
    let live = (n.status == Status::Playing).then(|| position(n.track)).flatten();
    Some(f64::from(live.unwrap_or(n.pos_s)))
}

/// The sound now playing is that of `video`.
pub fn set_video(s: &mut AppState, path: &Path, video: Option<PathBuf>) {
    if let Some(n) = s.playbar.now.as_mut().filter(|n| n.path == path) {
        n.video = video;
    }
}

/// The longest the knob runs on by itself after the audio thread's last report: past it the sound has stalled.
const AHEAD_S: f32 = 0.25;
/// How far the knob may run ahead of the audio clock while it takes up a difference.
const LEAD_S: f32 = 0.05;
/// The knob is this far behind the audio clock only after it stood still: it catches up at once.
const BEHIND_S: f32 = 0.5;
/// How fast the knob takes up the difference to the audio clock (time constant).
const CATCH_S: f32 = 0.3;

/// The knob's clock: it moves on by a monotonic clock, eases towards the audio clock and never goes back unless
/// the position jumped, so late frames and uneven reports neither stop it nor make it hop.
pub(super) struct Glide {
    shown_s: f32,
    at: Option<std::time::Instant>,
    track: u64,
    jump: u64,
}

impl Glide {
    pub(super) const fn new() -> Self {
        Glide { shown_s: 0.0, at: None, track: 0, jump: 0 }
    }

    /// The position (seconds) to show at `now`.
    fn at(&mut self, h: &Heard, speed: f32, now: std::time::Instant) -> f32 {
        let speed = speed.max(0.0);
        let target = h.pos_s + now.saturating_duration_since(h.at).as_secs_f32().min(AHEAD_S) * speed;
        let shown = match self.at {
            Some(last) if self.track == h.track && self.jump == h.jump => {
                let dt = now.saturating_duration_since(last).as_secs_f32();
                let moved = self.shown_s + dt * speed;
                let behind = target - moved;
                let next = if behind > BEHIND_S { target } else { moved + behind * (1.0 - (-dt / CATCH_S).exp()) };
                next.min(target + LEAD_S).max(self.shown_s)
            }
            _ => target,
        };
        self.shown_s = shown.clamp(0.0, h.len_s.max(0.0));
        (self.track, self.jump, self.at) = (h.track, h.jump, Some(now));
        self.shown_s
    }

    /// The part (0..1) of `n`'s bar to show at `now`. `n` can have a part of the speech that `h` does not know of yet.
    fn part(&mut self, n: &Now, h: &Heard, speed: f32, now: std::time::Instant) -> f32 {
        self.at(h, speed, now) / span_s(n)
    }

    /// The fraction of the track to show now; `None` before any report.
    #[cfg(windows)]
    pub(super) fn step(&mut self, speed: f32) -> Option<f32> {
        let h = heard().filter(|h| h.len_s > 0.0)?;
        Some(self.at(&h, speed, std::time::Instant::now()) / h.len_s)
    }

    /// Nothing plays: the next step starts from the report, not from where the glide was.
    pub(super) fn rest(&mut self) {
        self.at = None;
    }
}

fn glide(s: &mut AppState, tx: &mut rune::Tx) {
    static GLIDE: std::sync::Mutex<Glide> = std::sync::Mutex::new(Glide::new());
    let mut glide = GLIDE.lock().unwrap_or_else(|e| e.into_inner());
    // The seek strip moves the knob (Windows); a scripted run keeps its knob where the scene put it.
    let strip = STRIP.load(std::sync::atomic::Ordering::Relaxed);
    let Some(n) =
        s.playbar.now.as_ref().filter(|n| {
            n.status == Status::Playing && (!n.live || n.loaded.is_some()) && !strip && !s.shell.scripted()
        })
    else {
        glide.rest();
        return;
    };
    if let Some(h) = heard().filter(|h| h.track == n.track && h.len_s > 0.0) {
        place(glide.part(n, &h, s.playbar.speed, std::time::Instant::now()), false);
    }
    let clock = tx.clock();
    tx.wake_at(((clock * GLIDE_HZ).floor() + 1.0) / GLIDE_HZ);
}

fn knob_at() -> &'static rune::Live<[f32; 2]> {
    static L: std::sync::OnceLock<rune::Live<[f32; 2]>> = std::sync::OnceLock::new();
    L.get_or_init(|| rune::Live::new([0.0, 0.0]))
}

fn fill_at() -> &'static rune::Live<[f32; 2]> {
    static L: std::sync::OnceLock<rune::Live<[f32; 2]>> = std::sync::OnceLock::new();
    L.get_or_init(|| rune::Live::new([0.0, 0.0]))
}

/// Any thread. Unless `force`d, a move of less than `KNOB_STEP_PT` is left out.
fn place(frac: f32, force: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    let w = f32::from_bits(RAIL_W.load(Relaxed));
    let frac = if frac.is_finite() { frac.clamp(0.0, 1.0) } else { 0.0 };
    let shown = f32::from_bits(SHOWN.load(Relaxed));
    if !force && ((frac - shown) * w).abs() < KNOB_STEP_PT {
        return;
    }
    SHOWN.store(frac.to_bits(), Relaxed);
    knob_at().set([frac * w, 0.0]);
    fill_at().set([(frac - 1.0) * w, 0.0]);
}

/// Keeps the live values right after a resize and wherever the position changes without the audio thread.
fn sync_rail(w: Option<f32>, frac: Option<f32>) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut force = false;
    if let Some(w) = w.filter(|w| *w > 0.0) {
        force = RAIL_W.swap(w.to_bits(), Relaxed) != w.to_bits();
    }
    match frac {
        Some(frac) => place(frac, true),
        None if force => place(f32::from_bits(SHOWN.load(Relaxed)), true),
        None => {}
    }
}

fn shows(shown_s: f32, pos_s: f32, len_s: f32) -> bool {
    (shown_s <= 0.0 && pos_s > 0.0) || pos_s.floor() != shown_s.floor() || pos_s >= len_s - 1e-3
}

fn on_progress(s: &mut AppState, track: u64, pos_s: f32, len_s: f32) -> bool {
    let Some(n) = s.playbar.now.as_mut().filter(|n| n.track == track && n.status == Status::Playing) else {
        return false;
    };
    let moved = shows(n.pos_s, pos_s, len_s);
    let changed = moved || (n.len_s - len_s).abs() > 1e-3;
    if moved {
        n.pos_s = pos_s;
    }
    n.len_s = len_s;
    if s.playbar.watch.is_some_and(|(t, from, _)| t == track && (pos_s - from).abs() > 1e-3) {
        s.playbar.watch = None; // it plays: the output is alive
    }
    changed
}

fn on_ended(s: &mut AppState, track: u64) -> bool {
    let Some(n) = s.playbar.now.as_mut().filter(|n| n.track == track) else { return false };
    n.status = Status::Ended;
    n.pos_s = n.len_s;
    super::book::on_track_ended(s);
    listen::on_ended(s);
    true
}

fn on_key(s: &mut AppState, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if ev.key == Key::Escape && s.playbar.video_big && s.playbar.now.as_ref().is_some_and(|n| n.video.is_some()) {
        if s.playbar.video_full {
            toggle_full(s, tx);
        } else {
            s.playbar.video_big = false;
        }
        return true;
    }
    if !matches!(&ev.key, Key::Text(t) if t == " ") || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    if s.screen == Screen::Record && super::record::on_key(s, ev, tx) {
        return true;
    }
    if !tx.key_repeat() {
        toggle_pause(s);
    }
    true
}

/// The window's keys, after the screens': Space pauses or resumes what plays. A focused text field keeps its own
/// spaces (Rune never passes them on).
pub fn on_window_key(s: &mut AppState, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    s.playbar.now.is_some() && !s.playbar.speed_menu && on_key(s, ev, tx)
}

pub const BAR_H: f32 = 56.0;
pub const DOCK_H: f32 = BAR_H + 12.0;

pub(super) fn clock(secs: f32) -> String {
    let t = secs.max(0.0).floor() as u32;
    if t >= 3600 {
        format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
    } else {
        format!("{}:{:02}", t / 60, t % 60)
    }
}

/// Rounds like the result cards' lengths (a 3.8 s take is "0:04" on its card and here); unknown while generated.
fn total(n: &Now) -> String {
    if n.live { "…".to_owned() } else { clock(n.len_s.round()) }
}

/// At the end it reads as the total, which is rounded where the position is not (a 2.99 s take ended at "0:02 / 0:03").
fn elapsed(n: &Now) -> String {
    if !n.live && n.pos_s >= n.len_s { total(n) } else { clock(n.pos_s) }
}

fn speed_label(v: f32) -> String {
    let t = format!("{v:.2}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{t}×")
}

pub(super) fn round_button(
    p: Palette,
    key: &str,
    glyph: &'static rune::Icon,
    label: &str,
    on: bool,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let b = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .size(32.0, 32.0)
        .radius(16.0)
        .center()
        .focusable(true)
        .motion(motion::UI)
        .on_press(f);
    let b = if on {
        b.fill(p.accent.alpha(0.2)).border(1.0, p.accent.alpha(0.45)).hover(p.accent.alpha(0.28))
    } else {
        b.hover(p.glass_hover).press(p.glass_press)
    };
    b.child(icon_el(glyph, 15.0, if on { p.accent } else { p.text_dim }))
}

/// Where the seek rail was laid out last (x, y, width, height in window points), `None` before the first time;
/// `covered`: a menu or a dialog is open over the window.
#[derive(Clone, Copy, Default)]
pub(super) struct Place {
    pub rail: Option<[f32; 4]>,
    pub scale: f32,
    pub covered: bool,
}

/// Puts the knob where the sound is; true when the native strip draws it.
fn follow(s: &AppState, p: Palette, n: &Now, at: Place) -> bool {
    let frac = if n.len_s > 0.0 { (n.pos_s / span_s(n)).clamp(0.0, 1.0) } else { 0.0 };
    // The strip does not know the estimated length of speech that is still generated.
    let native = strip(
        at.rail
            .filter(|_| !at.covered && !n.live && !s.shell.scripted())
            .map(|rail| (rail, at.scale, p, n, s.playbar.speed, frac)),
    );
    let still = n.status != Status::Playing || s.shell.scripted(); // (a scripted run has no audio thread)
    sync_rail(at.rail.map(|r| r[2]), still.then_some(frac));
    native
}

pub(super) fn play_button(p: Palette, key: &str, on: bool, help: String, f: impl Fn(&mut AppState) + 'static) -> El {
    let play = el()
        .key(key.to_owned())
        .role("button")
        .label(if on { t("playbar.pause") } else { t("playbar.play") })
        .help(help)
        .size(38.0, 38.0)
        .radius(19.0)
        .center()
        .focusable(true)
        .motion(motion::UI)
        .hover(Color::WHITE.alpha(0.1))
        .on_press(f)
        .child(icon_el(if on { &icons::PAUSE } else { &icons::PLAY }, 16.0, p.on_accent));
    accent_glass(p, play)
}

fn loop_button(s: &AppState, p: Palette) -> El {
    let looped = s.playbar.looped;
    let label = if looped { t("playbar.loop_on") } else { t("playbar.loop_off") };
    round_button(p, "pb-loop", &LOOP, &label, looped, move |s| set_loop(s, !looped)).checked(looped)
}

fn speed_chip(s: &AppState, p: Palette) -> El {
    let speed = s.playbar.speed;
    let open = s.playbar.speed_menu;
    row()
        .key("pb-speed")
        .role("button")
        .label(tf("playbar.speed_label", &[("speed", &speed_label(speed))]))
        .help(t("playbar.speed_help"))
        .h(30.0)
        .px(10.0)
        .gap(5.0)
        .center()
        .radius(15.0)
        .focusable(true)
        .motion(motion::UI)
        .fill(if open || speed != 1.0 { p.accent.alpha(0.16) } else { p.glass })
        .border(1.0, if speed != 1.0 { p.accent.alpha(0.4) } else { p.rim_top.alpha(0.25) })
        .hover(p.glass_hover)
        .on_press(|s: &mut AppState| s.playbar.speed_menu = !s.playbar.speed_menu)
        .child(text(speed_label(speed)).font(ty::NUM).color(if speed != 1.0 { p.accent } else { p.text }))
        .child(icon_el(&icons::CHEVRON_DOWN, 11.0, p.text_dim))
}

pub(super) fn view(s: &AppState, p: Palette, at: Place) -> Option<El> {
    if in_row(s) {
        return None;
    }
    let Some(n) = s.playbar.now.as_ref() else {
        strip(None);
        return None;
    };
    let on = n.status == Status::Playing;
    let native = follow(s, p, n, at);
    let help = if on { t("playbar.pause_help") } else { t("playbar.play_help") };
    let play = play_button(p, "pb-play", on, help, toggle_pause);
    let title = col()
        .key("pb-title")
        .max_w(230.0)
        .min_w(0.0)
        .gap(1.0)
        .child(text(n.title.get()).key("pb-name").font(ty::LABEL).color(p.text).truncate())
        .child(text(n.what.get()).font(ty::CAPTION).color(p.text_faint).truncate());
    let close = round_button(p, "pb-close", &icons::CLOSE, &t("playbar.close"), false, close);
    let video = n.video.is_some().then(|| thumbnail(s, p));
    // instant_changes: animating each position move with the layout springs kept the window (and its blurs)
    // redrawing at the display's full rate while anything played.
    let bar = row()
        .key("playbar")
        .role("group")
        .label(t("playbar.player"))
        .instant_changes()
        .w_full()
        .h(BAR_H)
        .pl(9.0)
        .pr(10.0)
        .gap(10.0)
        .center_y()
        .radius(radius::PANEL + 4.0)
        .continuous_corners()
        .fill(rune::oklcha(0.2, 0.03, 255.0, 0.9))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(10.0, 30.0, p.shadow)
        .on_key(on_key)
        .child(play)
        .children(video)
        .child(title)
        .child(text(elapsed(n)).font(ty::NUM).color(p.text_dim))
        .child(track_bar(p, n, native))
        .child(text(total(n)).font(ty::NUM).color(p.text_dim).min_w(24.0))
        .child(volume(s, p))
        .child(loop_button(s, p))
        .child(speed_chip(s, p))
        .child(close);
    Some(row().key("playbar-dock").w_full().px(16.0).pb(12.0).child(glass_edge(p, bar)))
}

/// A screen's own sound while the player holds nothing of it: where it would start and how long it is. `picture` keeps
/// the place of the video's picture.
pub(super) struct Rest {
    pub at: f32,
    pub len: f32,
    pub scrub: fn(&mut AppState, Option<f32>, bool),
    pub picture: bool,
}

/// The player as a part of the track editor's row, `room` points wide at most. `word` says what plays when it is not
/// the edit.
pub(super) fn row_view(
    s: &AppState,
    p: Palette,
    at: Place,
    room: f32,
    play: El,
    word: Option<String>,
    rest: &Rest,
) -> El {
    let now = s.playbar.now.as_ref().filter(|_| in_row(s));
    let (played, whole, bar) = match now {
        Some(n) => (elapsed(n), total(n), track_bar(p, n, follow(s, p, n, at))),
        None => {
            // The bar below holds the sound of another tab: the rail of that name is its own.
            let key = if docked(s) { "pb-rest-rail" } else { RAIL };
            let frac = if rest.len > 0.0 { (rest.at / rest.len).clamp(0.0, 1.0) } else { 0.0 };
            let (len, scrub) = (rest.len, rest.scrub);
            let land = move |s: &mut AppState, part: Option<f32>, done| scrub(s, part.map(|part| part * len), done);
            (clock(rest.at), clock(len.round()), seek_bar(p, key, rest.at, len, None, Knob::At(frac), land))
        }
    };
    let word = word.map(|w| badge(p, &w, Tone::Accent));
    // The bar below has these for the sound of another tab.
    let knobs = !docked(s);
    let need = row_need(rest);
    let folded = room < need;
    let picture = rest.picture && room >= need - VOLUME_W;
    let knobs = knobs.then(|| {
        let sound = if folded { volume_button(s, p) } else { volume(s, p) };
        [sound, loop_button(s, p), speed_chip(s, p)]
    });
    row()
        .key("ed-player")
        .role("group")
        .label(t("playbar.player"))
        .instant_changes()
        .grow(1.0)
        .min_w(0.0)
        .gap(GAP)
        .center_y()
        .child(play)
        .children(picture.then(|| match now {
            Some(n) if n.video.is_some() => thumbnail(s, p),
            _ => picture_place(p),
        }))
        .children(word)
        .child(text(played).font(ty::NUM).color(p.text_dim).min_w(24.0))
        .child(bar)
        .child(text(whole).font(ty::NUM).color(p.text_dim).min_w(24.0))
        .children(knobs.into_iter().flatten())
}

const GAP: f32 = 8.0;
/// Of the word that says what plays, in every language.
const WORD_W: f32 = 74.0;
const SEEK_MIN_W: f32 = 60.0;

/// The least width of [`row_view`] with everything in it, the same whatever plays.
pub(super) fn row_need(rest: &Rest) -> f32 {
    let times = 16.0 * clock(rest.len).len() as f32;
    let picture = if rest.picture { THUMB_H * 16.0 / 9.0 + GAP } else { 0.0 };
    let knobs = 32.0 + 2.0 + VOLUME_W + 32.0 + 60.0 + 3.0 * GAP;
    38.0 + times + SEEK_MIN_W + WORD_W + knobs + picture + 5.0 * GAP
}

/// What [`row_view`] saves of [`row_need`] when the volume folds and the picture goes.
pub(super) fn row_spare(rest: &Rest) -> f32 {
    VOLUME_W + if rest.picture { THUMB_H * 16.0 / 9.0 + GAP } else { 0.0 }
}

type StripView<'a> = ([f32; 4], f32, Palette, &'a Now, f32, f32);

/// Windows only. True when the strip shows the fill and the knob, so the bar must not.
#[allow(unused_variables)]
fn strip(over: Option<StripView>) -> bool {
    // Tests draw windows in parallel: each would hide the one strip that the test in `seekstrip` counts frames of.
    #[cfg(all(windows, not(test)))]
    let shown = match over {
        Some((rail, scale, p, n, speed, frac)) => {
            let rgb = |c: Color| {
                let [r, g, b, _] = c.premul_srgb(1.0);
                [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8]
            };
            let look = super::seekstrip::Look {
                track_pt: 5.0,
                knob_pt: 14.0,
                fill_top: rgb(p.accent_top),
                fill_bottom: rgb(p.accent),
                ring: rgb(p.accent),
            };
            super::seekstrip::show(rail, scale, look, n.status == Status::Playing, speed, frac)
        }
        None => {
            super::seekstrip::hide();
            false
        }
    };
    #[cfg(not(all(windows, not(test))))]
    let shown = false;
    STRIP.store(shown, std::sync::atomic::Ordering::Relaxed);
    shown
}

pub const RAIL: &str = "pb-rail";

const TRACK: f32 = 5.0;
const KNOB: f32 = 14.0;

/// What moves the knob and the fill.
#[derive(Clone, Copy, PartialEq)]
enum Knob {
    /// The live values that follow the sound.
    Live,
    /// The native strip draws them.
    Native,
    /// They stay at this fraction.
    At(f32),
}

fn track_bar(p: Palette, n: &Now, native: bool) -> El {
    if n.live && n.loaded.is_none() {
        return loading_bar(p, TRACK, KNOB);
    }
    let land = |s: &mut AppState, part: Option<f32>, done: bool| {
        let at = part.and_then(|part| Some(land_s(s.playbar.now.as_ref()?, part)));
        scrub(s, at, done);
    };
    let how = if native { Knob::Native } else { Knob::Live };
    seek_bar(p, RAIL, n.pos_s, span_s(n), n.loaded.filter(|_| n.live), how, land)
}

/// `made`: the part (0..1) of the speech that is there while the rest is still generated. `scrub` gets the part of the
/// bar that is pressed.
fn seek_bar(
    p: Palette,
    key: &str,
    pos: f32,
    len: f32,
    made: Option<f32>,
    how: Knob,
    scrub: impl Fn(&mut AppState, Option<f32>, bool) + Clone + 'static,
) -> El {
    let native = how == Knob::Native;
    let loaded = made.map(|part| {
        el().key("pb-loaded")
            .pin(Some(0.0), Some(0.0), None, None)
            .h(TRACK)
            .w_frac(part)
            .radius(TRACK / 2.0)
            .gradient(p.accent_top, p.accent)
            .opacity(0.6)
    });
    let knob = el()
        .key("pb-knob")
        .size(KNOB, KNOB)
        .radius(KNOB / 2.0)
        .fill(Color::WHITE.alpha(0.85))
        .border(1.0, p.accent.alpha(0.6))
        .shadow(2.0, 6.0, Color::BLACK.alpha(0.5));
    let above = Some((TRACK - KNOB) / 2.0);
    let fill = el().key("pb-fill").h(TRACK).radius(TRACK / 2.0).gradient(p.accent_top, p.accent);
    let (knob, fill) = match how {
        Knob::At(frac) => {
            let end = el().key("pb-knob-end").pin(Some(0.0), Some(0.0), None, None).w_frac(frac).h(TRACK);
            (end.child(knob.pin(None, above, Some(-KNOB / 2.0), None)), fill.w_frac(frac))
        }
        _ => (
            knob.pin(Some(-KNOB / 2.0), above, None, None).live_offset(knob_at()),
            fill.w_full().live_offset(fill_at()),
        ),
    };
    let groove = el()
        .key("pb-track")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(TRACK / 2.0)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .clip_rounded(TRACK / 2.0)
        .children(loaded)
        .child(fill);
    let groove = if native {
        el().key("pb-track")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(TRACK / 2.0)
            .fill(p.well)
            .border(1.0, p.well_rim)
    } else {
        groove
    };
    let track = el().key(key.to_owned()).w_full().h(TRACK).child(groove).children((!native).then_some(knob));
    let hit = col()
        .key("pb-seek")
        .role("slider")
        .label(t("playbar.position"))
        .w_full()
        .h(28.0)
        .px(KNOB / 2.0)
        .justify_center()
        .grow(1.0)
        .min_w(SEEK_MIN_W)
        .range_value(f64::from(pos), 0.0, f64::from(len.max(0.01)))
        .a11y_value(tf(
            "playbar.position_value",
            &[("pos", &clock(pos)), ("len", &if made.is_some() { "…".to_owned() } else { clock(len) })],
        ))
        .child(track);
    let step = scrub.clone();
    hit.focusable(true)
        .cursor(rune::Cursor::Pointer)
        .on_step(move |s: &mut AppState, steps, _| {
            step(s, Some(((pos + steps as f32 * STEP_S) / len.max(0.01)).clamp(0.0, 1.0)), true);
        })
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx| {
            let inner = (d.w - KNOB).max(1.0);
            let part = ((d.x - KNOB / 2.0) / inner).clamp(0.0, 1.0);
            if d.phase == Phase::Move {
                tx.instant();
            }
            scrub(s, (!d.cancelled()).then_some(part), d.cancelled() || d.phase == Phase::Up);
        })
}

/// How much of the text is generated is not known: the rail shows only that work goes on, with no knob.
fn loading_bar(p: Palette, track: f32, knob: f32) -> El {
    let part = el()
        .key("pb-loaded")
        .h(track)
        .w_frac(0.32)
        .radius(track / 2.0)
        .gradient(p.accent_top, p.accent)
        .opacity(0.6)
        .looping(rune::LoopSpec::slide(1.5, [-1.0, 0.0], [3.2, 0.0]));
    let groove = el()
        .key("pb-track")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .radius(track / 2.0)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .clip_rounded(track / 2.0)
        .child(part);
    col()
        .key("pb-seek")
        .role("progressbar")
        .label(t("playbar.generating"))
        .help(t("playbar.generating_help"))
        .w_full()
        .h(28.0)
        .px(knob / 2.0)
        .justify_center()
        .grow(1.0)
        .min_w(SEEK_MIN_W)
        .child(el().key(RAIL).w_full().h(track).child(groove))
}

/// The video's big picture, then the open menu over it. `row_h`: from the top of the row that holds the player to the
/// bottom of the window.
pub(super) fn overlay(s: &AppState, p: Palette, row_h: Option<f32>) -> Vec<El> {
    video_panel(s, p, row_h).into_iter().chain(speed_menu(s, p)).chain(volume_menu(s, p)).collect()
}

/// The big picture's distance from the header, the bar and the window's sides: the bar's own side margin.
const VIDEO_GAP: f32 = 16.0;
const THUMB_H: f32 = 40.0;

/// The picture at the playhead, where [`thumbnail`] shows once the video plays.
fn picture_place(p: Palette) -> El {
    let place = el()
        .key("pb-video")
        .size(THUMB_H * 16.0 / 9.0, THUMB_H)
        .radius(radius::SMALL)
        .clip_rounded(radius::SMALL)
        .border(1.0, p.rim_top.alpha(0.3));
    match super::video::pixels().filter(|px| px.size() != (0, 0)) {
        Some(px) => place.fill(Color::BLACK).pixels_fit(&px, rune::SurfaceFit::Fit),
        None => place.fill(p.well).center().child(icon_el(&icons::VIDEO, 15.0, p.text_faint)),
    }
}

/// The video's picture in the bar; a press shows it big.
fn thumbnail(s: &AppState, p: Palette) -> El {
    let big = s.playbar.video_big;
    let thumb = el()
        .key("pb-video")
        .role("button")
        .label(t("playbar.video_big"))
        .help(t("playbar.video_big"))
        .checked(big)
        .size(THUMB_H * 16.0 / 9.0, THUMB_H)
        .radius(radius::SMALL)
        .clip_rounded(radius::SMALL)
        .fill(Color::BLACK)
        .border(1.0, if big { p.accent.alpha(0.6) } else { p.rim_top.alpha(0.3) })
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .motion(motion::UI)
        .on_press(|s: &mut AppState| s.playbar.video_big = !s.playbar.video_big);
    match super::video::pixels() {
        Some(px) if !big => thumb.pixels_fit(&px, rune::SurfaceFit::Fit),
        _ => thumb.center().child(icon_el(&icons::VIDEO, 15.0, p.text_dim)),
    }
}

fn toggle_full(s: &mut AppState, tx: &mut rune::Tx) {
    s.playbar.video_full = !s.playbar.video_full;
    if s.playbar.video_full != super::winplace::full_screen() {
        tx.toggle_full_screen();
    }
}

/// The big picture, while its sound plays: over the screen between the header and the bar, or over the whole window
/// once full screen. A press beside it, Esc or another tab puts it back in the bar.
fn video_panel(s: &AppState, p: Palette, row_h: Option<f32>) -> Vec<El> {
    let Some(n) = s.playbar.now.as_ref().filter(|n| n.video.is_some() && s.playbar.video_big) else { return vec![] };
    let Some(pixels) = super::video::pixels() else { return vec![] };
    let full = s.playbar.video_full;
    let dark = |b: El| b.fill(rune::oklcha(0.25, 0.02, 255.0, 0.85)).border(1.0, Color::WHITE.alpha(0.2));
    let on = n.status == Status::Playing;
    let (glyph, help) =
        if full { (&icons::SHRINK, t("playbar.video_full_exit")) } else { (&icons::EXPAND, t("playbar.video_full")) };
    let corner = row()
        .gap(6.0)
        .child(
            dark(round_button(p, "pb-video-full", glyph, &help, false, |_| {}))
                .on_press_tx(|s: &mut AppState, tx| toggle_full(s, tx)),
        )
        .child(dark(round_button(p, "pb-video-small", &icons::CLOSE, &t("playbar.video_to_bar"), false, |s| {
            s.playbar.video_big = false;
        })));
    let play = dark(round_button(
        p,
        "pb-video-play",
        if on { &icons::PAUSE } else { &icons::PLAY },
        &if on { t("playbar.pause_help") } else { t("playbar.play_help") },
        false,
        toggle_pause,
    ));
    let inset = 10.0;
    let panel = el()
        .key("pb-video-panel")
        .role("group")
        .label(t("playbar.video"))
        .radius(if full { 0.0 } else { radius::CARD })
        .clip_rounded(if full { 0.0 } else { radius::CARD })
        .fill(Color::BLACK)
        .shadow(14.0, 40.0, p.shadow)
        .motion(rune::Spring::NONE)
        .transition(rune::Transition::none())
        .focusable(true)
        .on_key(on_key)
        .cursor(rune::Cursor::Pointer)
        .on_press(toggle_pause)
        .on_double_press_tx(|s: &mut AppState, tx| toggle_full(s, tx))
        // The picture in a layer of its own: drawn fitted, it would clip the buttons to its own width.
        .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).pixels_fit(&pixels, rune::SurfaceFit::Fit))
        .child(corner.pin(None, Some(inset), Some(inset), None))
        .child(play.pin(Some(inset), None, None, Some(inset)));
    if full {
        return vec![panel.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))];
    }
    let top = super::shell::HEADER_HEIGHT;
    let bottom = row_h.filter(|_| in_row(s)).unwrap_or(DOCK_H);
    let scrim = el()
        .key("pb-video-scrim")
        .pin(Some(0.0), Some(top), Some(0.0), Some(bottom))
        .fill(p.bg_bottom)
        .on_press(|s: &mut AppState| s.playbar.video_big = false);
    vec![scrim, panel.pin(Some(VIDEO_GAP), Some(top + VIDEO_GAP), Some(VIDEO_GAP), Some(bottom + VIDEO_GAP))]
}

fn speed_menu(s: &AppState, p: Palette) -> Option<El> {
    if !s.playbar.speed_menu || !(docked(s) || super::editor::shown(s)) {
        return None;
    }
    let scrim = el()
        .key("pb-speed-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.playbar.speed_menu = false);
    let mut list = col().key("pb-speed-list").role("menu").w_full().gap(2.0).focus_group();
    for v in SPEEDS {
        let on = (s.playbar.speed - v).abs() < 1e-3;
        list = list.child(
            row()
                .key(format!("pb-speed-{v}"))
                .role("menuitem")
                .label(speed_label(v))
                .checked(on)
                .w_full()
                .h(30.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(15.0)
                .fill(if on { p.accent.alpha(0.14) } else { Color::TRANSPARENT })
                .hover(p.glass_hover)
                .focusable(true)
                .on_press(move |s: &mut AppState| set_speed(s, v))
                .child(text(speed_label(v)).font(ty::NUM).color(p.text).grow(1.0))
                .child(el().w(14.0).children(on.then(|| icon_el(&icons::CHECK, 13.0, p.accent)))),
        );
    }
    let panel = menu_panel(p, "pb-speed")
        .key("pb-speed-menu")
        .w(112.0)
        .gap(4.0)
        .child(text(t("playbar.speed")).font(ty::CAPTION).color(p.text_faint).px(10.0).pt(2.0))
        .child(list);
    Some(el().key("pb-speed-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(scrim).child(panel))
}

fn menu_panel(p: Palette, anchor: &str) -> El {
    col()
        .padding(6.0)
        .radius(radius::CARD + 2.0)
        .fill(rune::oklcha(0.21, 0.03, 255.0, 0.98))
        .gradient(p.glass_top, p.glass_bottom)
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(14.0, 40.0, p.shadow)
        .anchored(anchor, Side::Top, Align::Center, 8.0)
        .transition(rune::Transition::scale(0.98))
}

/// Opens the volume slider where the row has no room for it.
fn volume_button(s: &AppState, p: Palette) -> El {
    let glyph = if gain(s) <= 0.0 { &VOLUME_OFF } else { &icons::VOLUME };
    let open = s.playbar.volume_menu;
    round_button(p, "pb-volume-open", glyph, &t("playbar.volume"), open, |s| {
        s.playbar.volume_menu = !s.playbar.volume_menu;
    })
}

fn volume_menu(s: &AppState, p: Palette) -> Option<El> {
    if !s.playbar.volume_menu {
        return None;
    }
    let scrim = el()
        .key("pb-volume-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .on_press(|s: &mut AppState| s.playbar.volume_menu = false);
    let panel = menu_panel(p, "pb-volume-open").key("pb-volume-menu").pr(12.0).child(volume(s, p));
    Some(el().key("pb-volume-layer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(scrim).child(panel))
}

/// Loop: two arrows chasing each other round a rounded rectangle.
static LOOP: rune::Icon = rune::Icon {
    name: "loop",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.8 7.4V6.6A2.4 2.4 0 0 1 5.2 4.2H12.4M10.6 2.4L12.4 4.2L10.6 6"/><path d="M13.2 8.6V9.4A2.4 2.4 0 0 1 10.8 11.8H3.6M5.4 10L3.6 11.8L5.4 13.6"/></g>"#,
};

static VOLUME_OFF: rune::Icon = rune::Icon {
    name: "volume-off",
    view: 16.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2.6 6.2H5L8.2 3.4V12.6L5 9.8H2.6Z" stroke-width="1.3"/><path d="M10.6 6.2L13.6 9.8M13.6 6.2L10.6 9.8"/></g>"#,
};

#[allow(clippy::too_many_arguments)]
pub fn scene_now(
    s: &mut AppState,
    path: &str,
    title: impl Into<Said>,
    what: impl Into<Said>,
    source: Source,
    status: Status,
    pos_s: f32,
    len_s: f32,
) {
    s.playbar.now = Some(Now {
        path: path.into(),
        title: title.into(),
        what: what.into(),
        source,
        status,
        pos_s,
        len_s,
        live: false,
        loaded: None,
        track: 0,
        video: None,
        item: None,
    });
}

pub fn scene_live(s: &mut AppState, title: &str, pos_s: f32, len_s: f32, loaded: Option<f32>) {
    let item = super::speak::live_parts(s).map(|(id, ..)| id);
    scene_now(
        s,
        "/tmp/job1/chunk0.wav",
        title,
        Said::key("playbar.speak_live"),
        Source::Speak,
        Status::Playing,
        pos_s,
        len_s,
    );
    if let Some(n) = s.playbar.now.as_mut() {
        n.live = true;
        n.loaded = loaded;
        n.item = item;
    }
}

const TAKE3: &str = "Welcome back. In a few seconds this paragraph will be read in my own voice.";

fn scene_playing(s: &mut AppState) {
    super::speak::scene_done(s);
    scene_now(s, "/tmp/out3.wav", TAKE3, Said::key("playbar.speak_result"), Source::Speak, Status::Playing, 5.2, 14.2);
}

fn scene_paused(s: &mut AppState) {
    super::speak::scene_done(s);
    scene_now(
        s,
        "/tmp/out2.wav",
        "The quick brown fox jumps over the lazy dog.",
        Said::key("playbar.speak_result"),
        Source::Speak,
        Status::Paused,
        1.6,
        3.8,
    );
    shell::toast(s, Tone::Success, "Exported as MP3");
}

fn scene_looped(s: &mut AppState) {
    scene_playing(s);
    s.playbar.looped = true;
    if let Some(n) = s.playbar.now.as_mut() {
        n.pos_s = 11.6;
    }
}

fn scene_speed(s: &mut AppState) {
    scene_playing(s);
    s.playbar.speed = 1.5;
}

fn scene_speed_menu(s: &mut AppState) {
    scene_speed(s);
    s.playbar.speed_menu = true;
}

const LIVE_TITLE: &str = "Welcome back. In a few seconds this paragraph will be read in my own voice, one sentence…";

fn scene_generating(s: &mut AppState) {
    super::speak::scene_generating(s);
    scene_live(s, LIVE_TITLE, 3.4, 9.0, Some(0.38));
}

fn scene_generating_unknown(s: &mut AppState) {
    super::speak::scene_generating(s);
    scene_live(s, LIVE_TITLE, 1.2, 4.0, None);
}

fn scene_finished(s: &mut AppState) {
    super::speak::scene_done(s);
    scene_live(s, LIVE_TITLE, 6.1, 14.2, Some(1.0));
    finish_live(s, Some((Path::new("/tmp/out3.wav"), TAKE3.to_owned())));
}

fn scene_record(s: &mut AppState) {
    super::record::scene_notice_saved(s);
    scene_now(s, "/tmp/part1.wav", "Part 1 take", "Record", Source::Record, Status::Playing, 2.0, 21.0);
}

fn scene_video(s: &mut AppState) {
    s.screen = Screen::Redub;
    scene_now(
        s,
        "/tmp/dub.wav",
        "interview.mp4",
        Said::key("playbar.video"),
        Source::Redub,
        Status::Playing,
        42.0,
        185.0,
    );
    if let Some(n) = s.playbar.now.as_mut() {
        n.video = Some("/tmp/interview.mp4".into());
    }
    super::video::still(Path::new("/tmp/interview.mp4"), 0);
}

fn scene_video_big(s: &mut AppState) {
    scene_video(s);
    s.playbar.video_big = true;
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("player_playing", scene_playing),
        ("player_paused", scene_paused),
        ("player_looped", scene_looped),
        ("player_speed", scene_speed),
        ("player_speed_menu", scene_speed_menu),
        ("player_generating", scene_generating),
        ("player_generating_unknown", scene_generating_unknown),
        ("player_finished", scene_finished),
        ("player_record", scene_record),
        ("player_video", scene_video),
        ("player_video_big", scene_video_big),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    /// Reports every 33 ms, each stamped up to 8 ms late or early (callbacks are not on time), of a track playing
    /// from `t0` at normal speed: the latest one at `now`.
    fn report_at(t0: Instant, now: Instant, stall: Option<(f32, f32)>) -> Heard {
        let t = now.duration_since(t0).as_secs_f32();
        let mut k = (t / 0.033).floor() as i32;
        loop {
            let nominal = k as f32 * 0.033;
            let jitter = [0.0, 0.008, -0.006, 0.003, -0.008, 0.005][k.rem_euclid(6) as usize];
            let pos = match stall {
                Some((from, to)) if nominal >= from && nominal < to => None,
                Some((from, to)) if nominal >= to => Some(from + (nominal - to)),
                _ => Some(nominal),
            };
            let at = (nominal + jitter).max(0.0);
            if let Some(pos_s) = pos.filter(|_| at <= t) {
                return Heard { track: 1, pos_s, len_s: 600.0, at: t0 + secs(at), jump: 1 };
            }
            k -= 1;
        }
    }

    fn track(pos_s: f32, len_s: f32, live: bool) -> Now {
        Now {
            path: PathBuf::from("a.wav"),
            title: Said::default(),
            what: Said::default(),
            source: Source::Speak,
            status: Status::Ended,
            pos_s,
            len_s,
            live,
            loaded: None,
            track: 1,
            video: None,
            item: None,
        }
    }

    #[test]
    fn an_ended_track_shows_its_total_as_the_time_played() {
        assert_eq!(
            (elapsed(&track(2.99, 2.99, false)), total(&track(2.99, 2.99, false))),
            ("0:03".into(), "0:03".into())
        );
        assert_eq!(elapsed(&track(2.5, 2.99, false)), "0:02");
        assert_eq!(elapsed(&track(2.99, 2.99, true)), "0:02");
    }

    fn truth(t: f32, stall: Option<(f32, f32)>) -> f32 {
        match stall {
            Some((from, to)) if t >= from && t < to => from,
            Some((from, to)) if t >= to => from + (t - to),
            _ => t,
        }
    }

    #[test]
    fn the_knob_follows_the_sound_and_never_steps_back() {
        let t0 = Instant::now();
        let mut glide = Glide::new();
        let mut last = 0.0;
        for frame in 1..600 {
            let t = frame as f32 / 60.0;
            let now = t0 + secs(t);
            let shown = glide.at(&report_at(t0, now, None), 1.0, now);
            assert!(shown >= last, "back from {last} to {shown} at {t}");
            assert!((shown - t).abs() < 0.02, "{shown} shown at {t}");
            last = shown;
        }
    }

    #[test]
    fn late_frames_land_where_the_sound_is() {
        let t0 = Instant::now();
        let mut glide = Glide::new();
        let mut last = 0.0;
        // A busy UI thread: frames 16 ms apart, then gaps of 0.4, 0.9 and 1.6 s.
        for t in [0.5, 0.516, 0.533, 0.933, 0.95, 1.85, 1.866, 3.466, 3.483, 3.5] {
            let now = t0 + secs(t);
            let shown = glide.at(&report_at(t0, now, None), 1.0, now);
            assert!(shown >= last);
            assert!((shown - t).abs() < 0.02, "{shown} shown at {t}");
            last = shown;
        }
    }

    #[test]
    fn the_same_moment_shows_the_same_place_at_any_frame_rate() {
        let t0 = Instant::now();
        let (mut fast, mut slow) = (Glide::new(), Glide::new());
        for frame in 1..=300 {
            let t = frame as f32 / 60.0;
            let now = t0 + secs(t);
            let a = fast.at(&report_at(t0, now, None), 1.0, now);
            if frame % 6 == 0 {
                let b = slow.at(&report_at(t0, now, None), 1.0, now);
                assert!((a - b).abs() < 0.01, "{a} at 60 fps, {b} at 10 fps, at {t}");
            }
        }
    }

    #[test]
    fn a_stalled_sound_holds_the_knob_without_going_back() {
        let t0 = Instant::now();
        let stall = Some((1.0, 2.0));
        let mut glide = Glide::new();
        let mut last = 0.0;
        for frame in 1..300 {
            let t = frame as f32 / 60.0;
            let now = t0 + secs(t);
            let shown = glide.at(&report_at(t0, now, stall), 1.0, now);
            assert!(shown >= last, "back from {last} to {shown} at {t}");
            if t < 2.0 {
                assert!(shown <= 1.0 + AHEAD_S + LEAD_S, "{shown} ran on at {t}");
            }
            if t > 3.0 {
                assert!((shown - truth(t, stall)).abs() < 0.02, "{shown} shown at {t}");
            }
            last = shown;
        }
    }

    #[test]
    fn a_seek_or_a_loop_moves_the_knob_at_once_backwards_too() {
        let t0 = Instant::now();
        let mut glide = Glide::new();
        let now = t0 + secs(3.0);
        let h = report_at(t0, now, None);
        assert!(glide.at(&h, 1.0, now) > 2.9);
        let seek = Heard { pos_s: 0.5, at: now, jump: h.jump + 1, ..h };
        assert_eq!(glide.at(&seek, 1.0, now), 0.5);
        let later = now + secs(0.1);
        assert!((glide.at(&seek, 1.0, later) - 0.6).abs() < 1e-3);
        let other = Heard { track: 2, pos_s: 0.0, at: later, ..seek };
        assert_eq!(glide.at(&other, 1.0, later), 0.0);
    }

    #[test]
    fn a_faster_speed_moves_the_knob_faster() {
        let t0 = Instant::now();
        let mut glide = Glide::new();
        let h = Heard { track: 1, pos_s: 1.0, len_s: 60.0, at: t0, jump: 1 };
        assert_eq!(glide.at(&h, 2.0, t0), 1.0);
        assert!((glide.at(&h, 2.0, t0 + secs(0.1)) - 1.2).abs() < 1e-3);
    }

    #[test]
    fn a_new_part_of_live_speech_does_not_move_the_knob_ahead() {
        let t0 = Instant::now();
        let mut glide = Glide::new();
        let h = Heard { track: 1, pos_s: 5.0, len_s: 10.0, at: t0, jump: 1 };
        let mut n = Now { loaded: Some(0.25), ..track(5.0, 10.0, true) };
        assert_eq!(glide.part(&n, &h, 1.0, t0), 0.125);
        // The audio thread has not reported the new length yet.
        (n.len_s, n.loaded) = (20.0, Some(0.5));
        assert_eq!(glide.part(&n, &h, 1.0, t0), 0.125);
    }

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn a_report_from_before_a_seek_does_not_pull_the_knob_back() {
        let feed = Feed::new();
        let t0 = epoch() + secs(1.0);
        feed.report(1, 5.0, 10.0, false, t0);
        feed.jump(1, 2.0, 10.0, t0 + ms(10));
        // Reports made before the seek, published after it: one stamped before the seek, one after.
        feed.report(1, 5.03, 10.0, false, t0 + ms(5));
        assert_eq!(feed.heard().unwrap().pos_s, 2.0);
        feed.report(1, 5.06, 10.0, false, t0 + ms(40));
        assert_eq!(feed.heard().unwrap().pos_s, 2.0);
        // The seek's own report, and the ones after it.
        feed.report(1, 2.0, 10.0, true, t0 + ms(60));
        assert_eq!(feed.heard().unwrap().pos_s, 2.0);
        feed.report(1, 2.03, 10.0, false, t0 + ms(90));
        assert_eq!(feed.heard().unwrap().pos_s, 2.03);
    }

    #[test]
    fn without_a_jump_from_the_audio_thread_reports_count_again_after_the_quiet_time() {
        let feed = Feed::new();
        let t0 = epoch() + secs(1.0);
        feed.jump(1, 2.0, 10.0, t0);
        feed.report(1, 2.03, 10.0, false, t0 + ms(30));
        assert_eq!(feed.heard().unwrap().pos_s, 2.0);
        feed.report(1, 2.2, 10.0, false, t0 + QUIET + ms(10));
        assert_eq!(feed.heard().unwrap().pos_s, 2.2);
    }

    #[test]
    fn a_loop_right_after_a_seek_brings_the_knob_back_to_the_start() {
        let feed = Feed::new();
        let mut glide = Glide::new();
        let t0 = epoch() + secs(1.0);
        feed.report(1, 4.0, 10.0, false, t0);
        feed.jump(1, 9.97, 10.0, t0 + ms(1));
        assert!((glide.at(&feed.heard().unwrap(), 1.0, t0 + ms(1)) - 9.97).abs() < 1e-3);
        feed.report(1, 9.98, 10.0, true, t0 + ms(20));
        feed.report(1, 0.02, 10.0, true, t0 + ms(50));
        let h = feed.heard().unwrap();
        assert_eq!(h.pos_s, 0.02);
        assert!(glide.at(&h, 1.0, t0 + ms(50)) < 0.05);
    }

    #[test]
    fn a_reader_never_sees_half_a_report() {
        let feed = std::sync::Arc::new(Feed::new());
        let writer = {
            let feed = feed.clone();
            std::thread::spawn(move || {
                let t0 = epoch();
                for k in 1..200_000u64 {
                    feed.report(k, k as f32, 2.0 * k as f32, k % 7 == 0, t0);
                }
            })
        };
        while !writer.is_finished() {
            if let Some(h) = feed.heard() {
                assert_eq!(h.pos_s, h.track as f32);
                assert_eq!(h.len_s, 2.0 * h.track as f32);
            }
        }
        writer.join().unwrap();
    }

    #[test]
    fn mute_keeps_the_level_and_a_silent_slider_comes_back_full() {
        let mut s = AppState::default();
        set_volume(&mut s, 0.4, false);
        toggle_mute(&mut s);
        assert_eq!((gain(&s), s.playbar.volume), (0.0, 0.4));
        toggle_mute(&mut s);
        assert_eq!(gain(&s), 0.4);
        set_volume(&mut s, 0.0, false);
        toggle_mute(&mut s);
        assert_eq!(gain(&s), 1.0);
    }

    #[test]
    fn the_big_picture_goes_back_to_the_bar_on_another_tab_or_track() {
        let mut s = AppState { screen: Screen::Redub, ..AppState::default() };
        let now = Now {
            path: "/tmp/dub.wav".into(),
            title: Said::default(),
            what: Said::default(),
            source: Source::Redub,
            status: Status::Playing,
            pos_s: 0.0,
            len_s: 10.0,
            live: false,
            loaded: None,
            track: 1,
            video: Some("/tmp/dub.mp4".into()),
            item: None,
        };
        s.playbar.now = Some(now);
        s.playbar.video_big = true;
        shell::set_screen(&mut s, Screen::Voices);
        assert!(!s.playbar.video_big);
        s.playbar.video_big = true;
        let mut tx = rune::Tx::default();
        assert!(on_key(&mut s, &rune::KeyEvent { key: Key::Escape, mods: Default::default() }, &mut tx));
        assert!(!s.playbar.video_big);
        assert!(!on_key(&mut s, &rune::KeyEvent { key: Key::Escape, mods: Default::default() }, &mut tx));
    }

    #[test]
    fn generating_shows_how_much_is_loaded_then_the_track_with_its_length() {
        let mut s = AppState::default();
        scene_live(&mut s, "Hello", 1.5, 4.0, None);
        let n = s.playbar.now.as_ref().unwrap();
        assert!(n.live && n.loaded.is_none());
        assert_eq!(total(n), "…");
        loading(&mut s, Some(0.4));
        loading(&mut s, Some(0.3));
        assert_eq!(s.playbar.now.as_ref().unwrap().loaded, Some(0.4));
        loading(&mut s, None);
        assert_eq!(s.playbar.now.as_ref().unwrap().loaded, Some(0.4));
        loading(&mut s, Some(1.0));
        if let Some(n) = s.playbar.now.as_mut() {
            n.len_s = 13.6;
        }
        finish_live(&mut s, Some((Path::new("/tmp/take.wav"), "Hello there".into())));
        let n = s.playbar.now.as_ref().unwrap();
        assert!(!n.live && n.loaded.is_none());
        assert_eq!(
            (n.path.as_path(), n.title.get().as_str(), n.what.get().as_str()),
            (Path::new("/tmp/take.wav"), "Hello there", "Speak · result")
        );
        assert_eq!(total(n), "0:14");
        loading(&mut s, Some(0.5));
        assert!(s.playbar.now.as_ref().unwrap().loaded.is_none());
    }

    #[test]
    fn a_live_bar_stands_for_the_estimated_full_length() {
        let mut s = AppState::default();
        scene_live(&mut s, "x", 5.0, 20.0, Some(0.25));
        assert_eq!(span_s(s.playbar.now.as_ref().unwrap()), 80.0);
        scene_live(&mut s, "x", 5.0, 20.0, None);
        assert_eq!(span_s(s.playbar.now.as_ref().unwrap()), 20.0);
    }

    #[test]
    fn a_live_track_seeks_only_inside_what_is_made() {
        let mut s = AppState::default();
        scene_live(&mut s, "x", 5.0, 20.0, Some(0.25));
        seek(&mut s, 12.0);
        assert_eq!(s.playbar.now.as_ref().unwrap().pos_s, 12.0);
        seek(&mut s, 60.0);
        assert_eq!(s.playbar.now.as_ref().unwrap().pos_s, 20.0);
    }

    #[test]
    fn a_drag_past_the_made_part_lands_at_its_end() {
        let mut s = AppState::default();
        scene_live(&mut s, "x", 5.0, 20.0, Some(0.25));
        let n = s.playbar.now.as_ref().unwrap();
        assert_eq!(land_s(n, 0.125), 10.0);
        assert_eq!(land_s(n, 0.75), 20.0);
        assert_eq!(land_s(&track(0.0, 20.0, false), 0.75), 15.0);
    }

    #[test]
    fn a_live_track_waiting_at_its_end_is_not_a_stalled_output() {
        let mut s = AppState::default();
        let mut tx = rune::Tx::default();
        for (pos, stalled) in [(20.0, false), (19.96, false), (12.0, true)] {
            s.playbar.now = Some(Now { status: Status::Playing, ..track(pos, 20.0, true) });
            s.playbar.watch = Some((1, pos, 1.5));
            s.playbar.retried = Some(1);
            s.shell.now = 1.6;
            assert_eq!(settle(&mut s, &mut tx), stalled, "at {pos}");
            assert!(s.playbar.watch.is_none());
        }
    }

    #[test]
    fn the_next_part_of_a_waiting_live_track_arms_the_stall_watch() {
        let mut s = AppState::default();
        let mut tx = rune::Tx::default();
        s.shell.now = 10.0;
        // `pos_s` of the bar is only as fine as the time shown; the player's position counts.
        let waiting = Now { status: Status::Playing, ..track(19.0, 20.0, true) };
        s.playbar.now = Some(waiting.clone());
        grown(&mut s, 19.97, 26.0);
        assert_eq!(s.playbar.watch, Some((1, 19.97, 10.0 + STALL_S)));
        assert_eq!(s.playbar.now.as_ref().unwrap().len_s, 26.0);

        // The output is dead: the new part does not play, and the user is told.
        s.playbar.now.as_mut().unwrap().pos_s = 19.97;
        s.playbar.retried = Some(1);
        s.shell.now = 11.6;
        assert!(settle(&mut s, &mut tx));
        assert!(!s.shell.toasts.is_empty());

        for (status, pos) in [(Status::Playing, 12.0), (Status::Paused, 19.97)] {
            s.playbar.now = Some(Now { status, ..waiting.clone() });
            grown(&mut s, pos, 26.0);
            assert!(s.playbar.watch.is_none(), "{status:?} at {pos}");
        }
    }

    #[test]
    fn a_live_item_opens_again_with_all_its_parts_where_it_was() {
        let mut s = AppState::default();
        s.playbar.opened = Some(Vec::new());
        let parts = ["c0", "c1", "c2"].map(PathBuf::from);
        crate::ui::speak::making(&mut s, 4, &parts);
        attach(&mut s, 4, &parts, "x".into(), Some(0.5)).unwrap();
        seek(&mut s, 24.0);
        s.shell.now = 5.0;
        let n = s.playbar.now.clone().unwrap();
        s.playbar.opened = Some(Vec::new());
        restart_track(&mut s, &n, 24.0).unwrap();
        assert_eq!(s.playbar.opened.as_deref(), Some(&parts[..]));
        let m = s.playbar.now.as_ref().unwrap();
        assert_eq!((m.item, m.live, m.loaded, m.pos_s, m.len_s), (Some(4), true, Some(0.5), 24.0, 30.0));
        assert_eq!(s.playbar.watch, Some((m.track, 24.0, 5.0 + STALL_S)));
    }

    #[test]
    fn only_the_user_turns_listening_off_and_on() {
        let mut s = AppState::default();
        scene_playing(&mut s);
        stop(&mut s);
        assert!(s.playbar.listening);
        scene_playing(&mut s);
        toggle_pause(&mut s);
        toggle_pause(&mut s);
        assert!(s.playbar.listening, "also with a track that is not the queue's");
        toggle_pause(&mut s);
        assert!(!s.playbar.listening);
        close(&mut s);
        assert!(!s.playbar.listening && s.playbar.now.is_none());
        super::super::settings::set_autoplay(&mut s, true);
        assert!(s.playbar.listening);
    }

    #[test]
    fn stall_watch_tracks_movement_from_a_resumed_position() {
        let mut s = AppState::default();
        let mut tx = rune::Tx::default();
        s.playbar.now = Some(Now { status: Status::Playing, ..track(1.4, 4.0, false) });
        s.playbar.watch = Some((1, 1.4, 1.5));
        s.shell.now = 1.6;
        // Progress past the resumed position clears the watch.
        assert!(on_progress(&mut s, 1, 2.0, 4.0));
        assert!(s.playbar.watch.is_none());

        // If position already moved without clearing the watch, settle does not restart.
        s.playbar.now = Some(Now { status: Status::Playing, ..track(1.8, 4.0, false) });
        s.playbar.watch = Some((1, 1.4, 1.5));
        assert!(!settle(&mut s, &mut tx));
        assert!(s.playbar.watch.is_none());

        // If still stuck at the resumed position after a retry, settle warns the user.
        s.playbar.now = Some(Now { status: Status::Playing, ..track(1.4, 4.0, false) });
        s.playbar.watch = Some((1, 1.4, 1.5));
        s.playbar.retried = Some(1);
        assert!(settle(&mut s, &mut tx));
        assert!(s.playbar.watch.is_none());
        assert!(!s.shell.toasts.is_empty());
    }

    #[test]
    fn pause_and_stop_clear_the_stall_watch_and_seek_updates_its_origin() {
        let mut s = AppState::default();
        s.playbar.now = Some(Now { status: Status::Playing, ..track(1.0, 4.0, false) });
        s.playbar.watch = Some((1, 1.0, 2.5));
        seek(&mut s, 2.2);
        assert_eq!(s.playbar.watch, Some((1, 2.2, 2.5)));
        pause(&mut s);
        assert!(s.playbar.watch.is_none());
        s.playbar.watch = Some((1, 2.2, 3.5));
        stop(&mut s);
        assert!(s.playbar.watch.is_none());
    }

    #[test]
    fn a_held_space_pauses_or_resumes_once() {
        use rune::runtime::{Env, Runtime};
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut s = AppState::default();
        scene_playing(&mut s);
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let mut rt = Runtime::with_text(s, crate::ui::view, (1040.0, 620.0), Env::new(true, 1.0), text);
        rt.on_key = Some(crate::ui::on_key);
        rt.frame(0.0);
        let space = rune::KeyEvent { key: Key::Text(" ".into()), mods: Default::default() };
        for want in [Status::Paused, Status::Playing] {
            rt.key(space.clone());
            rt.frame(0.1);
            for _ in 0..5 {
                rt.repeat_key(space.clone());
                rt.frame(0.1);
            }
            assert_eq!(rt.state.playbar.now.as_ref().unwrap().status, want);
        }
    }
}
