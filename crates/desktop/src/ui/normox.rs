//! Normox writes numbers, dates and units as words. In Speak a button changes the text itself, and each changed place
//! can be reverted or edited; Book and Edit have a switch, and the engine changes only what is spoken.

use super::components::{Tone, glass_edge, icon_el, icons, menu_panel, switch};
use super::shell::{self, EngineStatus};
use super::speak;
use super::theme::{Palette, motion, ty};
use crate::engine::EngineMsg;
use crate::i18n::{t, tf};
use crate::state::{AppState, Screen};
use rune::{Align, El, Icon, Link, Side, Span, TextEdit, TextStyle, Transition, col, el, icon, row, text};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ops::Range;

const SETTING: &str = "normox";
static LOGO: Icon = Icon::svg("normox", include_str!("../../assets/normox.svg"));

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    at: Range<usize>,
    was: String,
    said: String,
    /// Where Normox was not sure: its own reading, then the others. Empty for a sure one.
    #[serde(default)]
    readings: Vec<String>,
    /// The user has chosen among the readings.
    #[serde(default)]
    settled: bool,
}

#[derive(Clone, Copy, Debug)]
struct Menu {
    mark: usize,
    /// The pressed word's line box in window points.
    rect: [f32; 4],
    /// Where the press left the caret: the menu goes when it moves.
    caret: Option<(usize, usize)>,
}

#[derive(Deserialize)]
struct Piece {
    text: String,
    was: Option<String>,
    sure: Option<bool>,
    #[serde(default)]
    others: Vec<String>,
}

pub struct Normox {
    /// For Book and Edit.
    pub on: bool,
    marks: Vec<Mark>,
    /// The text that `marks` are places of.
    seen: String,
    /// The text was edited outside the marked places since Normox last read it.
    edited: bool,
    /// A text with its marks from before an edit removed some, for undo and redo.
    kept: Option<(String, Vec<Mark>)>,
    req: Option<u64>,
    menu: Option<Menu>,
    /// The engine downloads the models.
    fetch: Option<Fetch>,
    /// The switch was turned on: the models are fetched before a job needs them.
    fetch_req: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
struct Fetch {
    pct: u8,
    /// None were there before.
    first: bool,
}

impl Fetch {
    fn label(self) -> String {
        let pct = self.pct.to_string();
        if self.first { tf("normox.downloading", &[("pct", &pct)]) } else { tf("normox.updating", &[("pct", &pct)]) }
    }
}

/// The download of the models, as words and as a share, while there is one.
pub(super) fn fetching(s: &AppState) -> Option<(String, f32)> {
    s.normox.fetch.map(|f| (f.label(), f32::from(f.pct) / 100.0))
}

/// At most what the button's font takes.
fn width(label: &str) -> f32 {
    label.chars().map(|c| if c >= '\u{1100}' { 14.0 } else { 8.0 }).sum()
}

impl Default for Normox {
    fn default() -> Self {
        Normox {
            on: super::onboarding::setting(SETTING).and_then(|v| v.as_bool()).unwrap_or(false),
            marks: Vec::new(),
            seen: String::new(),
            edited: false,
            kept: None,
            req: None,
            menu: None,
            fetch: None,
            fetch_req: None,
        }
    }
}

fn reads(s: &AppState, lang: &str) -> bool {
    s.shell.normox_languages.iter().any(|l| l == lang)
}

/// For a request that speaks `lang`.
pub fn wanted(s: &AppState, lang: &str) -> bool {
    s.normox.on && reads(s, lang)
}

/// What changed between two texts: the bytes of `old` and those of `new` in their place.
fn edit(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let head: usize = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let tail: usize = old[head..]
        .chars()
        .rev()
        .zip(new[head..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (head..old.len() - tail, head..new.len() - tail)
}

/// The marks after `new` took the place of `old`: an edit inside a marked place, or of letters at its end, belongs to
/// it; one across its edge removes the mark.
fn moved(marks: &[Mark], old: &Range<usize>, new: &Range<usize>, text: &str) -> Vec<Mark> {
    let shift = |at: usize| at + new.end - old.end;
    let typed = &text[new.clone()];
    let word = !typed.is_empty() && typed.chars().all(char::is_alphanumeric);
    marks
        .iter()
        .filter_map(|m| {
            let at = if old.end <= m.at.start {
                shift(m.at.start)..shift(m.at.end)
            } else if old.start > m.at.end || (old.start == m.at.end && !word) {
                m.at.clone()
            } else if old.start >= m.at.start && old.end <= m.at.end {
                m.at.start..shift(m.at.end)
            } else {
                return None;
            };
            (!at.is_empty()).then(|| Mark { at, ..m.clone() })
        })
        .collect()
}

impl Normox {
    /// Keeps the marks on their words while the text is edited.
    fn follow(&mut self, text: &str) -> bool {
        if self.seen == text {
            return false;
        }
        let before = std::mem::replace(&mut self.seen, text.to_owned());
        if let Some((_, marks)) = self.kept.take_if(|(kept, _)| kept == text) {
            self.kept = Some((before, std::mem::take(&mut self.marks)));
            self.marks = marks;
        } else if !self.marks.is_empty() {
            let (old, new) = edit(&before, text);
            let now = moved(&self.marks, &old, &new, text);
            self.edited |= !self.marks.iter().any(|m| m.at.start <= old.start && old.end <= m.at.end);
            if now.len() < self.marks.len() {
                self.kept = Some((before, self.marks.clone()));
            }
            self.marks = now;
        }
        self.menu = None;
        true
    }

    /// The marks with their text, kept beside the text for the next start.
    pub fn saved(&self) -> Option<String> {
        (!self.marks.is_empty()).then(|| json!({ "text": self.seen, "marks": self.marks }).to_string())
    }

    pub fn restore(&mut self, saved: &str, text: &str) {
        #[derive(Deserialize)]
        struct Saved {
            text: String,
            marks: Vec<Mark>,
        }
        let Ok(saved) = serde_json::from_str::<Saved>(saved) else { return };
        let mut end = 0;
        let fits = saved.marks.iter().all(|m| {
            let ok = m.at.start >= end && text.get(m.at.clone()).is_some_and(|t| !t.is_empty());
            end = m.at.end;
            ok
        });
        if saved.text == text && fits {
            self.seen = saved.text;
            self.marks = saved.marks;
        }
    }

    /// Another text takes the place of this one: an answer still on its way is for the old one.
    pub fn leave(&mut self) {
        self.req = None;
    }

    fn lit(&self) -> bool {
        !self.edited && !self.all(false).is_empty()
    }

    fn reverted(&self, m: &Mark) -> bool {
        self.seen[m.at.clone()] == m.was
    }

    /// The place still holds the reading that Normox was not sure of.
    fn unsure(&self, m: &Mark) -> bool {
        !m.settled && m.readings.first().is_some_and(|own| self.seen[m.at.clone()] == *own)
    }

    /// Takes a reading for a place, also the one that stands there.
    fn choose(&mut self, edit: &mut TextEdit, i: usize, reading: &str) {
        if self.seen[self.marks[i].at.clone()] != *reading {
            self.swap(edit, &[i], |_| reading.to_owned());
        }
        self.marks[i].said = reading.to_owned();
        self.marks[i].settled = true;
        self.menu = None;
    }

    /// Puts `with` in place of the marks' words as one undo step, which brings back these marks too.
    fn swap(&mut self, edit: &mut TextEdit, which: &[usize], with: impl Fn(&Mark) -> String) {
        self.kept = Some((self.seen.clone(), self.marks.clone()));
        let caret = edit.focus;
        let mut moved = caret;
        edit.undo_group(|edit| {
            for &i in which.iter().rev() {
                let (at, new) = (self.marks[i].at.clone(), with(&self.marks[i]));
                if self.seen[at.clone()] != self.marks[i].was {
                    self.marks[i].said = self.seen[at.clone()].to_owned();
                }
                edit.set_selection(at.start, at.end);
                edit.insert(&new);
                let grown = |x: usize| x + new.len() - at.len();
                if caret >= at.end {
                    moved = grown(moved);
                } else if caret > at.start {
                    moved = at.start + new.len();
                }
                self.marks[i].at.end = grown(at.end);
                for m in &mut self.marks[i + 1..] {
                    m.at = grown(m.at.start)..grown(m.at.end);
                }
                self.seen.clone_from(&edit.text);
            }
        });
        edit.set_caret(moved);
        self.menu = None;
    }

    /// Writes the changes into the text, except over a place that has a mark already. How many it made.
    fn write(&mut self, edit: &mut TextEdit, pieces: Vec<Piece>) -> usize {
        let mut at = 0;
        let mut found = Vec::new();
        for p in pieces {
            let len = p.was.as_ref().unwrap_or(&p.text).len();
            if let Some(was) = p.was {
                let place = at..at + len;
                if !self.marks.iter().any(|m| m.at.start < place.end && place.start < m.at.end) {
                    let mut readings = Vec::new();
                    if p.sure == Some(false) {
                        readings = [vec![p.text.clone()], p.others].concat();
                    }
                    found.push(Mark { at: place, was, said: p.text, readings, settled: false });
                }
            }
            at += len;
        }
        let before = (self.seen.clone(), self.marks.clone());
        let new: Vec<_> = found.iter().map(|m| m.at.start).collect();
        self.marks.extend(found);
        self.marks.sort_by_key(|m| m.at.start);
        let which: Vec<usize> = (0..self.marks.len()).filter(|&i| new.contains(&self.marks[i].at.start)).collect();
        if !which.is_empty() {
            self.swap(edit, &which, |m| m.said.clone());
            self.kept = Some(before);
        }
        which.len()
    }

    fn all(&self, reverted: bool) -> Vec<usize> {
        (0..self.marks.len()).filter(|&i| self.reverted(&self.marks[i]) == reverted).collect()
    }
}

/// Once a frame.
pub fn settle(s: &mut AppState) -> bool {
    let changed = s.normox.follow(&s.speak.text.text);
    let caret = (s.speak.text.anchor, s.speak.text.focus);
    let left = !s.speak.text.focused && !s.shell.scripted();
    if let Some(menu) = &mut s.normox.menu
        && (*menu.caret.get_or_insert(caret) != caret || left)
    {
        s.normox.menu = None;
        return true;
    }
    changed
}

fn run(s: &mut AppState) {
    let params = json!({ "text": s.speak.text.text, "language": speak::language(s) });
    s.normox.menu = None;
    s.normox.req = shell::request(s, "text.normox", params);
    if s.normox.req.is_none() {
        let down = shell::engine_down(s, t("normox.failed"));
        shell::toast(s, Tone::Danger, down);
    }
}

/// The text keeps the keys: writing goes on while the models are downloaded.
fn press(s: &mut AppState) {
    run(s);
    s.speak.text.focused = true;
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.normox.req == Some(*id) => {
            s.normox.req = None;
            let pieces = match result {
                Ok(v) => Vec::<Piece>::deserialize(&v["pieces"]).unwrap_or_default(),
                Err(e) => {
                    let why = super::errors::say_or(e, &t("normox.failed"));
                    return shell::toast(s, Tone::Danger, why);
                }
            };
            let asked: String = pieces.iter().map(|p| p.was.as_deref().unwrap_or(&p.text)).collect();
            if asked != s.speak.text.text {
                return run(s); // edited meanwhile
            }
            s.normox.follow(&asked);
            s.normox.edited = false;
            if s.normox.write(&mut s.speak.text, pieces) > 0 {
                return;
            }
            if s.normox.marks.is_empty() {
                shell::toast(s, Tone::Accent, t("normox.nothing"));
            } else if s.normox.all(false).is_empty() {
                let back = s.normox.all(true);
                s.normox.swap(&mut s.speak.text, &back, |m| m.said.clone());
            }
        }
        EngineMsg::Response { id, result } if s.normox.fetch_req == Some(*id) => {
            s.normox.fetch_req = None;
            if let Err(e) = result {
                let why = super::errors::say_or(e, &t("normox.failed"));
                shell::toast(s, Tone::Danger, why);
            }
        }
        EngineMsg::Event(ev) if ev.event == "normox.progress" => s.normox.fetch = Fetch::deserialize(&ev.data).ok(),
        EngineMsg::Event(ev) if ev.event == "normox.prepared" => s.normox.fetch = None,
        EngineMsg::Ready(_) | EngineMsg::Exited { .. } => {
            (s.normox.req, s.normox.fetch, s.normox.fetch_req) = (None, None, None);
        }
        _ => {}
    }
}

fn turn(s: &mut AppState, lang: &str) {
    s.normox.on = !s.normox.on;
    if s.normox.on {
        s.normox.fetch_req = shell::request(s, "normox.prepare", json!({ "language": lang }));
    }
    if !s.shell.scripted() {
        super::onboarding::save_setting(SETTING, json!(s.normox.on));
    }
}

fn revert_all(s: &mut AppState) {
    let which = s.normox.all(false);
    s.normox.swap(&mut s.speak.text, &which, |m| m.was.clone());
}

fn shown(s: &AppState) -> &[Mark] {
    if s.normox.seen == s.speak.text.text { &s.normox.marks } else { &[] }
}

pub fn spans(s: &AppState, p: Palette) -> Vec<Span> {
    shown(s)
        .iter()
        .map(|m| {
            let span = Span::new(m.at.start, m.at.end);
            if s.normox.reverted(m) {
                span.bg(p.text_faint.alpha(0.16), 3.0)
            } else if s.normox.unsure(m) {
                span.color(p.warn).bg(p.warn.alpha(0.14), 3.0).underline(p.warn.alpha(0.7))
            } else {
                span.color(p.ok).bg(p.ok.alpha(0.14), 3.0)
            }
        })
        .collect()
}

pub fn links(s: &AppState) -> Vec<Link> {
    let link = |(i, m): (usize, &Mark)| {
        let help = if s.normox.menu.is_some() { String::new() } else { other(s, m) };
        Link::new(m.at.clone(), i.to_string()).role("button").help(help)
    };
    shown(s).iter().enumerate().map(link).collect()
}

pub fn open(s: &mut AppState, id: &str, rect: Option<[f32; 4]>) {
    s.normox.menu = id.parse().ok().zip(rect).map(|(mark, rect)| Menu { mark, rect, caret: None });
}

/// What the place holds when it is switched over.
fn other(s: &AppState, m: &Mark) -> String {
    if s.normox.reverted(m) {
        tf("normox.words", &[("text", &m.said)])
    } else if s.normox.unsure(m) {
        t("normox.unsure")
    } else {
        tf("normox.before", &[("text", &m.was)])
    }
}

/// In the text panel's head, only for a language Normox reads; `room` is what is left there beside the button with its
/// name. Lit while the text is changed: it then brings back the original.
pub fn button(s: &AppState, p: Palette, room: f32) -> Option<El> {
    let lit = s.normox.lit() && !shown(s).is_empty();
    if !lit && !reads(s, &speak::language(s)) {
        return None;
    }
    let ready = matches!(s.shell.engine, EngineStatus::Ready { .. }) && s.normox.req.is_none();
    let enabled = lit || (ready && !s.speak.text.text.trim().is_empty());
    let name = s.normox.fetch.map_or_else(|| "Normox".to_owned(), Fetch::label);
    let percent = s.normox.fetch.map(|f| tf("normox.percent", &[("pct", &f.pct.to_string())]));
    let fits = |label: &str| room > width(label) - width("Normox");
    let label = [Some(&name), percent.as_ref()].into_iter().flatten().find(|label| fits(label)).cloned();
    let help = if lit { t("normox.help_back") } else { t("normox.help") };
    let tint = if lit { p.ok } else { p.accent };
    let b = row()
        .key("speak-normox")
        .role("button")
        .label("Normox")
        .help(help)
        .h(32.0)
        .radius(16.0)
        .center()
        .gap(7.0)
        .fill(tint.alpha(if lit { 0.3 } else { 0.18 }))
        .border(1.0, tint.alpha(if lit { 0.9 } else { 0.55 }))
        .shadow(0.0, 12.0, tint.alpha(if lit { 0.3 } else { 0.15 }))
        .motion(motion::UI)
        .child(icon(&LOGO, 20.0));
    let b = match label {
        Some(label) => b.pl(7.0).pr(12.0).child(text(label).key("speak-normox-label").font(ty::LABEL).color(p.text)),
        // The row has no room left: the percentage lies on the lower part of the round button.
        None => b.w(32.0).children(percent.map(|percent| {
            row().key("speak-normox-badge").pin(Some(0.0), None, Some(0.0), Some(1.0)).center().inert().child(
                row()
                    .h(12.0)
                    .px(1.5)
                    .radius(5.0)
                    .center()
                    .fill(p.accent)
                    .child(text(percent).font(TextStyle::new(9.0, 700.0).lh(12.0)).color(p.on_accent)),
            )
        })),
    };
    Some(if enabled {
        b.hover(tint.alpha(0.42)).press(tint.alpha(0.5)).focusable(true).on_press(if lit { revert_all } else { press })
    } else {
        // What a press waits for is there to be read.
        b.disabled(true).opacity(if s.normox.fetch.is_some() { 0.85 } else { 0.42 })
    })
}

/// Lies over the text without taking the keys or presses from it: typing there edits the word and closes this.
pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let menu = s.normox.menu.filter(|_| s.screen == Screen::Speak && !s.book.shown)?;
    let (i, [x, y, w, h]) = (menu.mark, menu.rect);
    let m = shown(s).get(i)?;
    let back = s.normox.reverted(m);
    let (glyph, label, with) =
        if back { (&icons::REDO, t("normox.use_words"), &m.said) } else { (&icons::UNDO, t("normox.revert"), &m.was) };
    let swap = row()
        .key("speak-normox-swap")
        .role("button")
        .label(label.clone())
        .max_w(360.0)
        .h(32.0)
        .px(12.0)
        .radius(16.0)
        .gap(8.0)
        .center_y()
        .child(icon_el(glyph, 14.0, p.text_dim))
        .child(text(label).font(ty::LABEL).color(p.text))
        .child(text(with.clone()).key("speak-normox-name").font(ty::LABEL).color(p.text_faint).min_w(0.0).truncate())
        .hover(p.glass_hover)
        .press(p.glass_press)
        .preserve_focus_on_press(true)
        .on_press(move |s: &mut AppState| {
            s.normox.swap(&mut s.speak.text, &[i], |m| if back { m.said.clone() } else { m.was.clone() });
            s.speak.text.focused = true;
        });
    let now = &s.normox.seen[m.at.clone()];
    let ask = s.normox.unsure(m).then(|| {
        text(t("normox.unsure_ask")).key("speak-normox-ask").font(ty::CAPTION).color(p.warn).px(12.0).pt(8.0).pb(4.0)
    });
    let readings = m.readings.iter().enumerate().map(|(n, reading)| {
        let on = now == reading;
        let taken = reading.clone();
        row()
            .key(format!("speak-normox-reading-{n}"))
            .role("button")
            .label(reading.clone())
            .w_full()
            .max_w(420.0)
            .h(32.0)
            .px(12.0)
            .radius(16.0)
            .gap(8.0)
            .center_y()
            .child(el().w(14.0).children(on.then(|| icon_el(&icons::CHECK, 14.0, p.accent))))
            .child(text(reading.clone()).font(ty::LABEL).color(p.text).min_w(0.0).truncate())
            .hover(p.glass_hover)
            .press(p.glass_press)
            .preserve_focus_on_press(true)
            .on_press(move |s: &mut AppState| {
                s.normox.choose(&mut s.speak.text, i, &taken);
                s.speak.text.focused = true;
            })
    });
    let panel = menu_panel(p)
        .key("speak-normox-menu")
        .padding(3.0)
        .radius(19.0)
        .children(ask)
        .children(readings)
        .anchored_fit("speak-normox-word", Side::Bottom, Align::Start, 4.0)
        .transition(Transition::scale(0.98))
        .on_escape(|s: &mut AppState, _| s.normox.menu = None)
        .child(swap);
    Some(
        el().key("speak-normox-layer")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(el().key("speak-normox-word").absolute(x, y).size(w, h).inert())
            .child(glass_edge(p, panel)),
    )
}

/// The switch in Style for Book and Edit, where the text is not at hand to change.
pub fn style_row(s: &AppState, p: Palette, lang: &str) -> Option<El> {
    let caption = s.normox.fetch.map_or_else(|| t("normox.switch_caption"), Fetch::label);
    let of = lang.to_owned();
    reads(s, lang).then(|| {
        row()
            .key("style-normox")
            .w_full()
            .center_y()
            .gap(10.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        row()
                            .gap(7.0)
                            .center_y()
                            .child(icon(&LOGO, 18.0))
                            .child(text("Normox").font(ty::LABEL).color(p.text)),
                    )
                    .child(text(caption).font(ty::CAPTION).color(p.text_faint).wrap()),
            )
            .child(switch(p, "style-normox-switch", "Normox", s.normox.on, true, move |s| turn(s, &of)))
    })
}

pub(super) fn demo_fetch(s: &mut AppState, pct: u8, first: bool) {
    s.shell.normox_languages = vec!["en".into(), "uk".into()];
    s.normox.fetch = Some(Fetch { pct, first });
}

pub(super) fn demo(s: &mut AppState) {
    s.shell.normox_languages = vec!["en".into()];
    s.speak.text = TextEdit::new("On May 3 she ran 5 km in 24 minutes, and the ticket was $12.50.");
    s.normox.follow(&s.speak.text.text);
    let piece = |(text, was): (&str, &str)| Piece {
        text: text.into(),
        was: (!was.is_empty()).then(|| was.into()),
        sure: (was == "3").then_some(false),
        others: if was == "3" { vec!["three".into()] } else { Vec::new() },
    };
    let pieces = [
        ("On May ", ""),
        ("third", "3"),
        (" she ran ", ""),
        ("five kilometers", "5 km"),
        (" in ", ""),
        ("twenty-four", "24"),
        (" minutes, and the ticket was ", ""),
        ("twelve dollars and fifty cents", "$12.50"),
        (".", ""),
    ];
    s.normox.write(&mut s.speak.text, pieces.map(piece).into());
    s.normox.swap(&mut s.speak.text, &[2], |m| m.was.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pieces(list: &[(&str, &str)]) -> Vec<Piece> {
        list.iter()
            .map(|(text, was)| Piece {
                text: (*text).into(),
                was: (!was.is_empty()).then(|| (*was).into()),
                sure: None,
                others: Vec::new(),
            })
            .collect()
    }

    fn written() -> (Normox, TextEdit) {
        let mut n = Normox { on: false, ..Normox::default() };
        let mut e = TextEdit::new("Це 5 км і 3 дні.");
        n.follow(&e.text);
        let made = n.write(
            &mut e,
            pieces(&[("Це ", ""), ("п'ять кілометрів", "5 км"), (" і ", ""), ("три", "3"), (" дні.", "")]),
        );
        assert_eq!(made, 2);
        (n, e)
    }

    fn marked(n: &Normox) -> Vec<&str> {
        n.marks.iter().map(|m| &n.seen[m.at.clone()]).collect()
    }

    fn typed(n: &mut Normox, e: &mut TextEdit, at: Range<usize>, s: &str) {
        e.set_selection(at.start, at.end);
        e.insert(s);
        n.follow(&e.text);
    }

    #[test]
    fn the_words_take_the_places_in_one_undo_step() {
        let (mut n, mut e) = written();
        assert_eq!(e.text, "Це п'ять кілометрів і три дні.");
        assert_eq!(marked(&n), ["п'ять кілометрів", "три"]);
        e.undo();
        n.follow(&e.text);
        assert_eq!(e.text, "Це 5 км і 3 дні.");
        assert!(n.marks.is_empty());
        e.redo();
        n.follow(&e.text);
        assert_eq!(marked(&n), ["п'ять кілометрів", "три"]);
    }

    #[test]
    fn one_place_goes_back_and_forth() {
        let (mut n, mut e) = written();
        n.swap(&mut e, &[0], |m| m.was.clone());
        assert_eq!(e.text, "Це 5 км і три дні.");
        assert_eq!((n.all(true), n.all(false)), (vec![0], vec![1]));
        n.swap(&mut e, &[0], |m| m.said.clone());
        assert_eq!(e.text, "Це п'ять кілометрів і три дні.");
        assert_eq!(marked(&n), ["п'ять кілометрів", "три"]);
    }

    #[test]
    fn a_place_edited_by_hand_keeps_its_mark_and_comes_back_as_edited() {
        let (mut n, mut e) = written();
        let at = n.marks[1].at.clone();
        typed(&mut n, &mut e, at, "чотири");
        assert_eq!(marked(&n), ["п'ять кілометрів", "чотири"]);
        n.swap(&mut e, &[1], |m| m.was.clone());
        assert_eq!(e.text, "Це п'ять кілометрів і 3 дні.");
        n.swap(&mut e, &[1], |m| m.said.clone());
        assert_eq!(e.text, "Це п'ять кілометрів і чотири дні.");
    }

    #[test]
    fn marks_stay_on_their_words_while_the_text_is_edited() {
        let (mut n, mut e) = written();
        typed(&mut n, &mut e, 0..0, "Ось: ");
        assert_eq!(marked(&n), ["п'ять кілометрів", "три"]);
        let end = n.marks[0].at.end;
        typed(&mut n, &mut e, end..end, " ");
        assert_eq!(marked(&n), ["п'ять кілометрів", "три"]);
        typed(&mut n, &mut e, end..end, "х");
        assert_eq!(marked(&n), ["п'ять кілометрівх", "три"]);
        let across = n.marks[0].at.start - 1..n.marks[0].at.start + 2;
        typed(&mut n, &mut e, across, "");
        assert_eq!(marked(&n), ["три"]);
        let all = 0..e.text.len();
        typed(&mut n, &mut e, all, "");
        assert!(n.marks.is_empty());
    }

    #[test]
    fn the_marks_come_back_with_their_text_after_a_restart() {
        let (n, e) = written();
        let saved = n.saved().unwrap();
        let mut next = Normox { on: false, ..Normox::default() };
        next.restore(&saved, "another text");
        assert!(next.marks.is_empty());
        next.restore(&saved, &e.text);
        assert_eq!(next.marks, n.marks);
        assert!(next.lit());
        next.restore(&saved.replace("\"start\":5", "\"start\":6"), &e.text);
        assert_eq!(next.marks, n.marks);
    }

    #[test]
    fn a_second_run_leaves_reverted_places_alone() {
        let (mut n, mut e) = written();
        n.swap(&mut e, &[0], |m| m.was.clone());
        let end = e.text.len();
        typed(&mut n, &mut e, end..end, " 7");
        let again = pieces(&[("Це ", ""), ("п'ять кілометрів", "5 км"), (" і три дні. ", ""), ("Сім", "7")]);
        assert_eq!(n.write(&mut e, again), 1);
        assert_eq!(e.text, "Це 5 км і три дні. Сім");
        assert_eq!(marked(&n), ["5 км", "три", "Сім"]);
    }

    #[test]
    fn undo_after_the_whole_text_went_back_brings_the_marks_too() {
        let (mut n, mut e) = written();
        let words = e.text.clone();
        let all = n.all(false);
        n.swap(&mut e, &all, |m| m.was.clone());
        assert_eq!(e.text, "Це 5 км і 3 дні.");
        e.undo();
        n.follow(&e.text);
        assert_eq!((e.text.as_str(), marked(&n)), (words.as_str(), vec!["п'ять кілометрів", "три"]));
        assert!(n.lit());
        e.redo();
        n.follow(&e.text);
        assert_eq!((n.all(true), n.lit()), (vec![0, 1], false));
    }

    fn event(name: &str, data: serde_json::Value) -> EngineMsg {
        EngineMsg::Event(crate::engine::protocol::Event { event: name.into(), data, job: None })
    }

    fn asked(s: &AppState) -> Vec<&str> {
        s.shell.asked.as_ref().unwrap().iter().map(|(method, _)| method.as_str()).collect()
    }

    #[test]
    fn the_first_press_shows_the_download_and_then_changes_what_was_typed_meanwhile() {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.speak.text = TextEdit::new("Це 5 км");
        press(&mut s);
        assert!(s.speak.text.focused, "the keys still go to the text");
        on_engine(&mut s, &event("normox.progress", json!({ "pct": 40, "first": true })));
        assert_eq!(s.normox.fetch, Some(Fetch { pct: 40, first: true }));
        s.speak.text.insert(".");
        on_engine(&mut s, &event("normox.prepared", json!({ "ok": true })));
        assert_eq!(s.normox.fetch, None);
        let old = json!({ "pieces": [{ "text": "Це " }, { "text": "п'ять", "was": "5" }, { "text": " км" }] });
        let id = s.normox.req.unwrap();
        on_engine(&mut s, &EngineMsg::Response { id, result: Ok(old) });
        assert_eq!(asked(&s), ["text.normox", "text.normox"], "the text of now is asked for");
        assert_eq!(s.shell.asked.as_ref().unwrap()[1].1["text"], s.speak.text.text);
    }

    #[test]
    fn a_failed_download_is_said_once_and_leaves_the_text() {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.speak.text = TextEdit::new("Це 5 км.");
        run(&mut s);
        on_engine(&mut s, &event("normox.progress", json!({ "pct": 3, "first": true })));
        on_engine(&mut s, &event("normox.prepared", json!({ "ok": false, "message": "No internet." })));
        assert!(s.normox.fetch.is_none() && s.shell.toasts.is_empty());
        let error = crate::engine::protocol::EngineError {
            code: "not_ready".into(),
            message: "No internet.".into(),
            detail: None,
            reason: Some("normox_models".into()),
        };
        let id = s.normox.req.unwrap();
        on_engine(&mut s, &EngineMsg::Response { id, result: Err(error) });
        assert_eq!((s.shell.toasts.len(), s.speak.text.text.as_str()), (1, "Це 5 км."));
        assert!(s.normox.req.is_none(), "the button can be pressed again");
    }

    #[test]
    fn turning_the_switch_on_fetches_the_models() {
        let mut s = AppState::default();
        s.shell.asked = Some(Vec::new());
        s.normox.on = false;
        turn(&mut s, "uk");
        assert_eq!(s.shell.asked.as_ref().unwrap()[0], ("normox.prepare".into(), json!({ "language": "uk" })));
        turn(&mut s, "uk");
        assert_eq!(asked(&s), ["normox.prepare"]);
    }

    #[test]
    fn a_late_answer_does_not_touch_a_text_opened_meanwhile() {
        let queued = |s: &mut AppState, text: &str| {
            let item = json!({
                "id": 1, "status": "done", "added": 0.0, "text": text, "voice_id": "me", "voice": "Me", "lang": "uk",
                "preset": "auto", "params": {},
            });
            speak::load_item(s, &serde_json::from_value(item).unwrap());
        };
        for open in [speak::take_text, queued] {
            let mut s = AppState::default();
            s.shell.asked = Some(Vec::new());
            s.speak.text = TextEdit::new("Це 5 км.");
            run(&mut s);
            let id = s.normox.req.unwrap();
            open(&mut s, "Інший текст, 7 км.");
            let answer = json!({ "pieces": [{ "text": "Це " }, { "text": "п'ять", "was": "5" }, { "text": " км." }] });
            on_engine(&mut s, &EngineMsg::Response { id, result: Ok(answer) });
            assert_eq!(s.speak.text.text, "Інший текст, 7 км.");
            assert_eq!(asked(&s).iter().filter(|method| **method == "text.normox").count(), 1);
        }
    }

    fn doubted() -> (Normox, TextEdit) {
        let mut n = Normox { on: false, ..Normox::default() };
        let mut e = TextEdit::new("З 3 по 7.");
        n.follow(&e.text);
        let answer = json!([
            { "text": "З " }, { "text": "третього", "was": "3" }, { "text": " по " },
            { "text": "сьому", "was": "7", "sure": false, "others": ["сьоме"] }, { "text": "." },
        ]);
        n.write(&mut e, Vec::<Piece>::deserialize(&answer).unwrap());
        (n, e)
    }

    fn unsure(n: &Normox) -> Vec<bool> {
        n.marks.iter().map(|m| n.unsure(m)).collect()
    }

    #[test]
    fn an_unsure_place_takes_another_reading() {
        let (mut n, mut e) = doubted();
        assert_eq!(unsure(&n), [false, true]);
        n.choose(&mut e, 1, "сьоме");
        assert_eq!((e.text.as_str(), unsure(&n)), ("З третього по сьоме.", vec![false, false]));
        n.swap(&mut e, &[1], |m| m.was.clone());
        n.swap(&mut e, &[1], |m| m.said.clone());
        assert_eq!(e.text, "З третього по сьоме.");
        n.choose(&mut e, 1, "сьому");
        assert_eq!((e.text.as_str(), unsure(&n)), ("З третього по сьому.", vec![false, false]));
    }

    #[test]
    fn an_unsure_place_is_settled_by_keeping_or_editing_it() {
        let (mut n, mut e) = doubted();
        let before = e.text.clone();
        n.choose(&mut e, 1, "сьому");
        assert_eq!((e.text.as_str(), unsure(&n)), (before.as_str(), vec![false, false]));
        let (mut n, mut e) = doubted();
        let at = n.marks[1].at.clone();
        typed(&mut n, &mut e, at, "восьме");
        assert_eq!(unsure(&n), [false, false]);
    }

    #[test]
    fn doubt_comes_back_after_a_restart_and_marks_saved_without_it_still_load() {
        let (n, e) = doubted();
        let mut next = Normox { on: false, ..Normox::default() };
        next.restore(&n.saved().unwrap(), &e.text);
        assert_eq!(unsure(&next), [false, true]);
        let old = json!({ "text": "7 a", "marks": [{ "at": { "start": 0, "end": 1 }, "was": "7", "said": "сім" }] });
        next.restore(&old.to_string(), "7 a");
        assert_eq!(unsure(&next), [false]);
    }
}
