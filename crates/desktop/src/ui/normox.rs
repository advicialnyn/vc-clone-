//! Normox writes numbers, dates and units as words. In Speak it changes the text or only highlights the places, whose
//! words are then spoken; Book and Edit have a switch, and the engine changes only what is spoken.

use super::components::{Tone, glass_edge, glass_panel, icon_el, icons, menu_panel, segmented_fill, switch};
use super::shell::{self, EngineStatus};
use super::speak;
use super::theme::{Palette, motion, ty};
use crate::engine::EngineMsg;
use crate::i18n::{t, tf, tn};
use crate::state::{AppState, Screen};
use rune::{Align, Cx, El, Icon, Link, Side, Span, TextEdit, Transition, col, el, icon, row, text};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::ops::Range;

const SETTING: &str = "normox";
const LIVE_SETTING: &str = "normox_live";
/// How long the text rests before what was typed is read.
const REST_S: f64 = 1.0;
/// How long a selection rests before its buttons show.
const SELECTED_S: f64 = 0.25;
/// Texts whose marks undo and redo can bring back.
const PAST: usize = 32;
static LOGO: Icon = Icon::svg("normox", include_str!("../../assets/normox.svg"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Replace,
    Highlight,
}

/// A place in the text. It holds `said` or an edit of it, or `was`: then it is highlighted and `said` is spoken, or
/// was brought back and is left alone.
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
    #[serde(default)]
    lit: bool,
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

struct Ask {
    id: u64,
    how: How,
    /// The whole lines that were sent.
    lines: Range<usize>,
    /// Only the places in this part are changed.
    part: Option<Range<usize>>,
    /// Asked while typing, not by a press.
    live: bool,
    /// Generate was pressed and waits for the answer.
    then: bool,
}

/// A change that left the text as it was, for undo and redo.
struct Step {
    text: String,
    before: Vec<Mark>,
    after: Vec<Mark>,
}

#[derive(Default)]
struct Selected {
    range: (usize, usize),
    since: f64,
    /// Closed with Escape.
    closed: bool,
    /// Asked for with a right click.
    pressed: bool,
    rested: bool,
}

pub struct Normox {
    /// For Book and Edit.
    pub on: bool,
    /// What happens to a text while it is typed.
    live: Option<How>,
    marks: Vec<Mark>,
    /// The text that `marks` are places of.
    seen: String,
    /// The text that was read last, and when it changed.
    read: String,
    changed: f64,
    past: Vec<(String, Vec<Mark>)>,
    done: Vec<Step>,
    undone: Vec<Step>,
    /// Marks changed that the file beside the text does not have yet.
    unsaved: bool,
    ask: Option<Ask>,
    menu: Option<Menu>,
    selected: Selected,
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

impl Default for Normox {
    fn default() -> Self {
        let live = super::onboarding::setting(LIVE_SETTING);
        Normox {
            on: super::onboarding::setting(SETTING).and_then(|v| v.as_bool()).unwrap_or(false),
            live: match live.as_ref().and_then(|v| v.as_str()) {
                Some("replace") => Some(How::Replace),
                Some("highlight") => Some(How::Highlight),
                _ => None,
            },
            marks: Vec::new(),
            seen: String::new(),
            read: String::new(),
            changed: 0.0,
            past: Vec::new(),
            done: Vec::new(),
            undone: Vec::new(),
            unsaved: false,
            ask: None,
            menu: None,
            selected: Selected::default(),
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
/// it; one across its edge removes the mark, and so does any edit of a place that holds what was typed.
fn moved(marks: &[Mark], old: &Range<usize>, new: &Range<usize>, before: &str, text: &str) -> Vec<Mark> {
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
            let kept = before[m.at.clone()] != m.was || text[at.clone()] == m.was;
            (!at.is_empty() && kept).then(|| Mark { at, ..m.clone() })
        })
        .collect()
}

fn meet(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// The whole lines around a part.
fn lines(text: &str, part: &Range<usize>) -> Range<usize> {
    let start = text[..part.start].rfind('\n').map_or(0, |i| i + 1);
    start..text[part.end..].find('\n').map_or(text.len(), |i| part.end + i)
}

impl Normox {
    /// Keeps the marks on their words while the text is edited.
    fn follow(&mut self, text: &str) -> bool {
        let followed = self.track(text);
        if followed {
            self.undone.clear();
        }
        followed
    }

    fn track(&mut self, text: &str) -> bool {
        if self.seen == text {
            return false;
        }
        let before = std::mem::replace(&mut self.seen, text.to_owned());
        let (old, new) = edit(&before, text);
        if let Some(part) = self.ask.as_mut().and_then(|ask| ask.part.as_mut()) {
            let at = |x: usize| if x >= old.end { x + new.end - old.end } else { x.min(new.end) };
            *part = at(part.start)..at(part.end);
        }
        let marks = match self.past.iter().find(|(kept, _)| kept == text) {
            Some((_, marks)) => marks.clone(),
            None => moved(&self.marks, &old, &new, &before, text),
        };
        if marks.len() < self.marks.len() {
            self.keep(before, self.marks.clone());
        }
        self.marks = marks;
        self.menu = None;
        true
    }

    fn keep(&mut self, text: String, marks: Vec<Mark>) {
        self.past.retain(|(kept, _)| *kept != text);
        if self.past.len() == PAST {
            self.past.remove(0);
        }
        self.past.push((text, marks));
    }

    /// The marks with their text, kept beside the text for the next start.
    pub fn saved(&self) -> Option<String> {
        (!self.marks.is_empty()).then(|| json!({ "text": self.seen, "marks": self.marks }).to_string())
    }

    pub fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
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
        self.ask = None;
    }

    /// The place holds what was typed and is spoken so.
    fn back(&self, m: &Mark) -> bool {
        !m.lit && self.seen[m.at.clone()] == m.was
    }

    fn unsure(&self, m: &Mark) -> bool {
        let own = m.readings.first().is_some_and(|own| m.lit || self.seen[m.at.clone()] == *own);
        own && !m.settled
    }

    /// Nobody has touched the place since Normox changed it: it may be read again with what is typed after it.
    fn open(&self, m: &Mark) -> bool {
        !m.settled && (m.lit || self.seen[m.at.clone()] == m.said)
    }

    /// The lines as they were typed, with the places of the marks in them and of each mark's number.
    fn source(&self, lines: &Range<usize>) -> (String, Vec<(Range<usize>, usize)>) {
        let (mut out, mut places, mut from) = (String::new(), Vec::new(), lines.start);
        for (i, m) in self.marks.iter().enumerate().filter(|(_, m)| meet(&m.at, lines)) {
            out.push_str(&self.seen[from..m.at.start]);
            let start = out.len();
            out.push_str(if self.open(m) { &m.was } else { &self.seen[m.at.clone()] });
            places.push((start..out.len(), i));
            from = m.at.end;
        }
        out.push_str(&self.seen[from..lines.end]);
        (out, places)
    }

    fn in_part(&self, part: Option<&Range<usize>>) -> Vec<Mark> {
        self.marks.iter().filter(|m| part.is_none_or(|part| meet(&m.at, part))).cloned().collect()
    }

    /// Puts the marks into the text as one undo step: `at` is where each goes now, and the words go there unless it
    /// is highlighted. `back` brings back what was typed instead. Marks they lie on go away.
    fn put(&mut self, edit: &mut TextEdit, mut marks: Vec<Mark>, back: bool) {
        if marks.is_empty() {
            return;
        }
        marks.sort_by_key(|m| m.at.start);
        let (text, before) = (self.seen.clone(), self.marks.clone());
        let mut undone = before.clone();
        if self.live.is_some() {
            // What is undone is not changed again by itself.
            undone.extend(
                marks
                    .iter()
                    .filter(|m| !before.iter().any(|b| meet(&b.at, &m.at)))
                    .map(|m| Mark { lit: false, ..m.clone() }),
            );
            undone.sort_by_key(|m| m.at.start);
        }
        let words = |m: &Mark| if back || m.lit { m.was.clone() } else { m.said.clone() };
        let moves: Vec<(Range<usize>, usize)> = marks.iter().map(|m| (m.at.clone(), words(m).len())).collect();
        let to = |x: usize, inside_end: bool| {
            let (mut at, mut inside) = (x, None);
            for (r, len) in &moves {
                if x >= r.end {
                    at = at + len - r.len();
                } else if x > r.start {
                    inside = Some((r.start, *len));
                }
            }
            match inside {
                Some((start, len)) => {
                    let start = moves.iter().filter(|(r, _)| r.end <= start).fold(start, |at, (r, l)| at + l - r.len());
                    if inside_end { start + len } else { start }
                }
                None => at,
            }
        };
        let (anchor, focus) = (edit.anchor, edit.focus);
        if marks.iter().any(|m| self.seen[m.at.clone()] != words(m)) {
            edit.undo_group(|edit| {
                for m in marks.iter().rev() {
                    edit.set_selection(m.at.start, m.at.end);
                    edit.insert(&words(m));
                }
            });
            edit.set_selection(to(anchor, anchor >= focus), to(focus, focus >= anchor));
        }
        let mut now: Vec<Mark> = before
            .into_iter()
            .filter(|b| !marks.iter().any(|m| meet(&b.at, &m.at)))
            .map(|b| Mark { at: to(b.at.start, false)..to(b.at.end, false), ..b })
            .collect();
        // A place brought back is left alone only by what changes the text while it is typed.
        if !back || self.live.is_some() {
            now.extend(marks.iter().map(|m| {
                let start = to(m.at.start, false);
                Mark { at: start..start + words(m).len(), lit: m.lit && !back, ..m.clone() }
            }));
            now.sort_by_key(|m| m.at.start);
        }
        self.seen.clone_from(&edit.text);
        self.keep(text.clone(), undone.clone());
        self.keep(self.seen.clone(), now.clone());
        if self.seen == text {
            self.done.push(Step { text, before: undone, after: now.clone() });
        }
        self.undone.clear();
        self.marks = now;
        self.menu = None;
        self.unsaved = true;
    }

    /// What an answer about `lines` changes. A place that has a mark already is changed only when it is read
    /// differently now, or by a press.
    fn found(&self, lines: &Range<usize>, pieces: Vec<Piece>, ask: &Ask) -> Vec<Mark> {
        let (source, places) = self.source(lines);
        let now = |x: usize| {
            let mut at = lines.start + x;
            for (was, i) in places.iter().filter(|(was, _)| was.end <= x) {
                at = at + self.marks[*i].at.len() - was.len();
            }
            at
        };
        let lit = ask.how == How::Highlight;
        let mut out = Vec::new();
        if !ask.live {
            out = self.in_part(ask.part.as_ref());
            out.retain(|m| m.lit != lit || self.back(m));
            for m in &mut out {
                if self.seen[m.at.clone()] != m.was {
                    m.said = self.seen[m.at.clone()].to_owned();
                }
                m.lit = lit;
            }
        }
        let mut end = 0;
        for p in pieces {
            let start = end;
            end += p.was.as_ref().unwrap_or(&p.text).len();
            let Some(was) = p.was else { continue };
            let there: Vec<_> = places.iter().filter(|(at, _)| meet(at, &(start..end))).collect();
            let known = there.iter().any(|(at, i)| *at == (start..end) && self.marks[*i].said == p.text);
            let fixed = there.iter().any(|(at, i)| !self.open(&self.marks[*i]) || at.start < start || at.end > end);
            let at = now(start)..now(end);
            if known || fixed || ask.part.as_ref().is_some_and(|part| !meet(part, &at)) {
                continue;
            }
            let readings = if p.sure == Some(false) { [vec![p.text.clone()], p.others].concat() } else { Vec::new() };
            out.retain(|m| !meet(&m.at, &at));
            debug_assert_eq!(source[start..end], was);
            out.push(Mark { at, was, said: p.text, readings, settled: false, lit });
        }
        out
    }

    /// Takes a reading for a place, also the one that stands there.
    fn choose(&mut self, edit: &mut TextEdit, i: usize, reading: &str) {
        let m = Mark { said: reading.to_owned(), settled: true, ..self.marks[i].clone() };
        self.put(edit, vec![m], false);
    }

    /// The text with the words of the highlighted places, when there are any.
    pub fn spoken(&self, text: &str) -> Option<String> {
        let mut out = String::new();
        let mut from = 0;
        for m in self.marks.iter().filter(|m| m.lit && self.seen == text) {
            out = out + &text[from..m.at.start] + &m.said;
            from = m.at.end;
        }
        (from > 0).then(|| out + &text[from..])
    }

    fn step(&mut self, back: bool) -> bool {
        let (from, to) = if back { (&mut self.done, &mut self.undone) } else { (&mut self.undone, &mut self.done) };
        let Some(i) = from.iter().rposition(|step| step.text == self.seen) else { return false };
        from.truncate(i + 1);
        let Some(step) = from.pop() else { return false };
        let marks = if back { step.before.clone() } else { step.after.clone() };
        to.push(step);
        self.keep(self.seen.clone(), marks.clone());
        self.marks = marks;
        self.menu = None;
        self.unsaved = true;
        true
    }

    /// Undo has a step here that did not change the text.
    pub fn can_step(&self, back: bool) -> bool {
        let steps = if back { &self.done } else { &self.undone };
        steps.iter().any(|step| step.text == self.seen)
    }
}

/// Undo and redo of the text and of what is highlighted in it.
pub fn step(s: &mut AppState, back: bool) {
    s.normox.follow(&s.speak.text.text);
    if !s.normox.step(back) {
        if back {
            s.speak.text.undo();
        } else {
            s.speak.text.redo();
        }
        s.normox.track(&s.speak.text.text);
    }
    s.normox.changed = shell::clock_now(s);
    s.speak.text.focused = true;
}

fn ready(s: &AppState) -> bool {
    matches!(s.shell.engine, EngineStatus::Ready { .. }) && reads(s, &speak::language(s))
}

fn unread(s: &AppState) -> bool {
    s.normox.live.is_some() && s.normox.read != s.speak.text.text && ready(s)
}

/// Once a frame. Whether something changed, and when to look again.
pub fn settle(s: &mut AppState) -> (bool, Option<f64>) {
    let now = shell::clock_now(s);
    let mut changed = s.normox.follow(&s.speak.text.text);
    if changed {
        s.normox.changed = now;
    }
    let caret = (s.speak.text.anchor, s.speak.text.focus);
    let left = !s.speak.text.focused && !s.shell.scripted();
    if let Some(menu) = &mut s.normox.menu
        && (*menu.caret.get_or_insert(caret) != caret || left)
    {
        s.normox.menu = None;
        changed = true;
    }
    let mut due = None;
    let range = s.speak.text.range();
    if s.normox.selected.range != range {
        s.normox.selected = Selected { range, since: now, ..Selected::default() };
    }
    let rested = s.normox.selected.since + SELECTED_S;
    if range.0 < range.1 && !s.normox.selected.rested {
        s.normox.selected.rested = now + 1e-3 >= rested;
        changed |= s.normox.selected.rested;
        due = (!s.normox.selected.rested).then_some(rested);
    }
    if s.normox.ask.is_none() && s.speak.text.preedit().is_none() && unread(s) {
        let at = s.normox.changed + REST_S;
        if now + 1e-3 >= at {
            live(s, false);
        } else {
            due = Some(due.map_or(at, |due| due.min(at)));
        }
    }
    (changed, due)
}

fn send(s: &mut AppState, ask: Ask) -> bool {
    s.normox.menu = None;
    let params = json!({ "text": s.normox.source(&ask.lines).0, "language": speak::language(s) });
    let id = shell::request(s, "text.normox", params);
    s.normox.ask = id.map(|id| Ask { id, ..ask });
    id.is_some()
}

/// Reads the lines that changed since they were read last.
fn live(s: &mut AppState, then: bool) {
    let Some(how) = s.normox.live else { return };
    s.normox.follow(&s.speak.text.text);
    let (_, new) = edit(&s.normox.read, &s.normox.seen);
    let lines = lines(&s.normox.seen, &new);
    if s.normox.seen[lines.clone()].trim().is_empty() {
        s.normox.read.clone_from(&s.normox.seen);
        return;
    }
    if !send(s, Ask { id: 0, how, lines, part: None, live: true, then }) {
        s.normox.read.clone_from(&s.normox.seen);
    }
}

/// Generate waits until the text is read, so that what was just typed is said right too.
pub fn first(s: &mut AppState) -> bool {
    if let Some(ask) = &mut s.normox.ask {
        ask.then = true;
        return true;
    }
    if unread(s) {
        live(s, true);
    }
    s.normox.ask.is_some()
}

fn press(s: &mut AppState, how: How, part: Option<Range<usize>>) {
    s.normox.follow(&s.speak.text.text);
    let whole = 0..s.normox.seen.len();
    let lines = lines(&s.normox.seen, part.as_ref().unwrap_or(&whole));
    if !send(s, Ask { id: 0, how, lines, part, live: false, then: false }) {
        let down = shell::engine_down(s, t("normox.failed"));
        shell::toast(s, Tone::Danger, down);
    }
    s.speak.text.focused = true;
}

fn bring_back(s: &mut AppState, part: Option<Range<usize>>) {
    s.normox.follow(&s.speak.text.text);
    let mut marks = s.normox.in_part(part.as_ref());
    marks.retain(|m| !s.normox.back(m));
    s.normox.put(&mut s.speak.text, marks, true);
    s.speak.text.focused = true;
}

fn answered(s: &mut AppState, ask: Ask, pieces: Vec<Piece>) {
    let sent: String = pieces.iter().map(|p| p.was.as_deref().unwrap_or(&p.text)).collect();
    let fits = s.normox.seen.get(ask.lines.clone()).is_some() && s.normox.source(&ask.lines).0 == sent;
    if !fits {
        // Edited meanwhile.
        if ask.live && ask.then {
            live(s, true);
        } else if !ask.live {
            press(s, ask.how, ask.part);
            if let Some(again) = &mut s.normox.ask {
                again.then = ask.then;
            }
        }
        return;
    }
    let found = s.normox.found(&ask.lines, pieces, &ask);
    if !found.is_empty() {
        s.normox.put(&mut s.speak.text, found, false);
    } else if !ask.live && s.normox.in_part(ask.part.as_ref()).is_empty() {
        shell::toast(s, Tone::Accent, t("normox.nothing"));
    }
    if ask.live || ask.part.is_none() {
        s.normox.read.clone_from(&s.normox.seen);
    }
    if ask.then {
        speak::generate(s);
    }
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.normox.ask.as_ref().is_some_and(|ask| ask.id == *id) => {
            // While the request is still there, so that its part moves with an edit.
            s.normox.follow(&s.speak.text.text);
            let Some(ask) = s.normox.ask.take() else { return };
            match result {
                Ok(v) => answered(s, ask, Vec::<Piece>::deserialize(&v["pieces"]).unwrap_or_default()),
                Err(e) => {
                    // The next edit tries again.
                    s.normox.read.clone_from(&s.speak.text.text);
                    let why = super::errors::say_or(e, &t("normox.failed"));
                    shell::toast(s, Tone::Danger, why);
                    if ask.then {
                        speak::generate(s);
                    }
                }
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
            (s.normox.ask, s.normox.fetch, s.normox.fetch_req) = (None, None, None);
        }
        _ => {}
    }
}

fn prepare(s: &mut AppState, lang: &str) {
    s.normox.fetch_req = shell::request(s, "normox.prepare", json!({ "language": lang }));
}

fn turn(s: &mut AppState, lang: &str) {
    s.normox.on = !s.normox.on;
    if s.normox.on {
        prepare(s, lang);
    }
    if !s.shell.scripted() {
        super::onboarding::save_setting(SETTING, json!(s.normox.on));
    }
}

fn set_live(s: &mut AppState, live: Option<How>) {
    let begins = s.normox.live.is_none() && live.is_some();
    s.normox.live = live;
    if begins {
        s.normox.read.clear();
        let lang = speak::language(s);
        prepare(s, &lang);
    }
    if !s.shell.scripted() {
        let name = match live {
            Some(How::Replace) => "replace",
            Some(How::Highlight) => "highlight",
            None => "off",
        };
        super::onboarding::save_setting(LIVE_SETTING, json!(name));
    }
}

fn shown(s: &AppState) -> &[Mark] {
    if s.normox.seen == s.speak.text.text { &s.normox.marks } else { &[] }
}

pub fn spans(s: &AppState, p: Palette) -> Vec<Span> {
    shown(s)
        .iter()
        .map(|m| {
            let span = Span::new(m.at.start, m.at.end);
            if s.normox.back(m) {
                span.bg(p.text_faint.alpha(0.16), 3.0)
            } else if s.normox.unsure(m) {
                span.color(p.warn).bg(p.warn.alpha(0.14), 3.0).underline(p.warn.alpha(0.7))
            } else if m.lit {
                span.bg(p.accent.alpha(0.13), 3.0).underline(p.accent.alpha(0.55))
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

fn other(s: &AppState, m: &Mark) -> String {
    if s.normox.unsure(m) {
        t("normox.unsure")
    } else if m.lit || s.normox.back(m) {
        tf("normox.words", &[("text", &m.said)])
    } else {
        tf("normox.before", &[("text", &m.was)])
    }
}

fn button(
    p: Palette,
    key: &str,
    glyph: &'static Icon,
    label: String,
    enabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .h(32.0)
        .px(12.0)
        .radius(16.0)
        .gap(8.0)
        .center_y()
        .motion(motion::UI)
        .child(icon_el(glyph, 14.0, p.text_dim))
        .child(text(label).font(ty::LABEL).color(p.text).a11y_hidden())
        .preserve_focus_on_press(true);
    if enabled {
        button.hover(p.glass_hover).press(p.glass_press).on_press(on_press)
    } else {
        button.disabled(true).opacity(0.42)
    }
}

/// All that can be done with a place or with the selected part; what would change nothing there is greyed.
fn choices(p: Palette, key: &str, part: Range<usize>, now: [bool; 3]) -> [El; 3] {
    let (a, b, c) = (part.clone(), part.clone(), part);
    let key = |name: &str| format!("{key}-{name}");
    let [replace, highlight, back] = now;
    [
        button(p, &key("replace"), &icons::SWAP, t("normox.replace"), replace, move |s| {
            press(s, How::Replace, Some(a.clone()));
        }),
        button(p, &key("highlight"), &icons::UNDERLINE, t("normox.highlight"), highlight, move |s| {
            press(s, How::Highlight, Some(b.clone()));
        }),
        button(p, &key("back"), &icons::UNDO, t("normox.bring_back"), back, move |s| bring_back(s, Some(c.clone()))),
    ]
    .map(El::w_full)
}

fn text_shown(s: &AppState) -> bool {
    s.screen == Screen::Speak && !s.book.shown
}

/// Lies over the text without taking the keys or presses from it: typing there edits the word and closes this.
pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let menu = s.normox.menu.filter(|_| text_shown(s))?;
    let (i, [x, y, w, h]) = (menu.mark, menu.rect);
    let m = shown(s).get(i)?;
    let back = s.normox.back(m);
    let ask = s.normox.unsure(m).then(|| {
        text(t("normox.unsure_ask")).key("speak-normox-ask").font(ty::CAPTION).color(p.warn).px(12.0).pt(8.0).pb(4.0)
    });
    let now = if m.lit { m.said.clone() } else { s.normox.seen[m.at.clone()].to_owned() };
    let list = if m.readings.is_empty() && m.lit { vec![m.said.clone()] } else { m.readings.clone() };
    let readings: Vec<El> = list
        .into_iter()
        .enumerate()
        .map(|(n, reading)| {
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
                .child(text(reading).font(ty::LABEL).color(p.text).min_w(0.0).truncate())
                .hover(p.glass_hover)
                .press(p.glass_press)
                .preserve_focus_on_press(true)
                .on_press(move |s: &mut AppState| {
                    s.normox.choose(&mut s.speak.text, i, &taken);
                    s.speak.text.focused = true;
                })
        })
        .collect();
    let line = (!readings.is_empty()).then(|| separator(p));
    let panel = menu_panel(p)
        .key("speak-normox-menu")
        // A press on a greyed choice stays here instead of moving the caret below.
        .preserve_focus_on_press(true)
        .on_press(|_: &mut AppState| {})
        .padding(3.0)
        .radius(19.0)
        .children(ask)
        .children(readings)
        .children(line)
        .children(choices(p, "speak-normox", m.at.clone(), [back || m.lit, !m.lit, !back]))
        .anchored_fit("speak-normox-word", Side::Bottom, Align::Start, 4.0)
        .transition(Transition::scale(0.98))
        .on_escape(|s: &mut AppState, _| s.normox.menu = None);
    Some(over(p, "speak-normox", [x, y, w, h], panel))
}

fn separator(p: Palette) -> El {
    let ends = p.text_dim.alpha(0.0);
    let line = [(0.0, ends), (0.15, p.text_dim.alpha(0.45)), (0.85, p.text_dim.alpha(0.45)), (1.0, ends)];
    el().h(1.0).mx(2.0).my(4.0).linear_gradient(std::f32::consts::FRAC_PI_2, line)
}

fn over(p: Palette, key: &str, [x, y, w, h]: [f32; 4], panel: El) -> El {
    el().key(format!("{key}-layer"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().key(format!("{key}-word")).absolute(x, y).size(w, h).inert())
        .child(glass_edge(p, panel))
}

/// A right click on the selected text.
pub fn ask_selected(s: &mut AppState) {
    s.normox.selected.pressed = true;
    s.normox.selected.closed = false;
}

/// The buttons beside the selected text: by themselves where there is something for them, else with a right click.
pub fn selection(s: &AppState, p: Palette, cx: &mut Cx<AppState>) -> Option<El> {
    let (start, end) = s.speak.text.range();
    let chosen = &s.normox.selected;
    let asked = chosen.rested || chosen.pressed;
    if !text_shown(s) || start == end || chosen.range != (start, end) || chosen.closed || !asked {
        return None;
    }
    if s.normox.menu.is_some() || !s.speak.text.focused || !ready(s) {
        return None;
    }
    let marks: Vec<&Mark> = shown(s).iter().filter(|m| meet(&m.at, &(start..end))).collect();
    let sign = |c: char| c.is_numeric() || "%‰°№$€£¥₴₽₹₩₺".contains(c);
    if marks.is_empty() && !chosen.pressed && !s.speak.text.text[start..end].contains(sign) {
        return None;
    }
    let [_, top, _, tall] = cx.layout_with("speak-text-scroll", |r| r)?;
    let seen = |r: &&[f32; 4]| r[1] + r[3] > top && r[1] < top + tall;
    let word = *cx.field_selection_rects("speak-text").iter().rfind(seen)?;
    let all = |of: fn(&Normox, &Mark) -> bool| !marks.is_empty() && marks.iter().all(|m| of(&s.normox, m));
    let now = [
        !all(|n, m| !m.lit && !n.back(m)) || has_more(s, start..end),
        !all(|_, m| m.lit) || has_more(s, start..end),
        marks.iter().any(|m| !s.normox.back(m)),
    ];
    let title = row()
        .h(28.0)
        .pl(10.0)
        .pr(12.0)
        .gap(6.0)
        .center_y()
        .child(icon(&LOGO, 18.0))
        .child(text("Normox").font(ty::CAPTION).color(p.text_dim));
    let panel = menu_panel(p)
        .key("speak-selected-menu")
        // A press on a greyed choice stays here instead of moving the caret below.
        .preserve_focus_on_press(true)
        .on_press(|_: &mut AppState| {})
        .padding(3.0)
        .radius(19.0)
        .child(title)
        .child(separator(p))
        .children(choices(p, "speak-selected", start..end, now))
        .anchored_fit("speak-selected-word", Side::Bottom, Align::Center, 6.0)
        .transition(Transition::scale(0.98))
        .on_escape(|s: &mut AppState, _| s.normox.selected.closed = true);
    Some(over(p, "speak-selected", word, panel))
}

/// A number outside the marked places.
fn has_more(s: &AppState, part: Range<usize>) -> bool {
    let marks = shown(s);
    s.speak.text.text[part.clone()]
        .char_indices()
        .any(|(i, c)| c.is_numeric() && !marks.iter().any(|m| m.at.contains(&(part.start + i))))
}

fn show_unsure(s: &mut AppState) {
    let caret = s.speak.text.focus;
    let unsure: Vec<Range<usize>> = shown(s).iter().filter(|m| s.normox.unsure(m)).map(|m| m.at.clone()).collect();
    if let Some(at) = unsure.iter().find(|at| at.end > caret).or(unsure.first()) {
        s.speak.text.set_caret(at.end);
        s.speak.text.focused = true;
    }
}

/// The panel in Speak, only for a language Normox reads. Book has only its switch there.
pub fn panel(s: &AppState, p: Palette, lang: &str) -> Option<El> {
    if !reads(s, lang) {
        return None;
    }
    let title = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(icon(&LOGO, 22.0))
        .child(text("Normox").font(ty::TITLE).color(p.text).grow(1.0));
    let panel = glass_panel(p).key("normox-panel").w_full().padding(22.0).gap(14.0);
    if s.book.shown {
        let of = lang.to_owned();
        let caption = s.normox.fetch.map_or_else(|| t("normox.switch_caption"), Fetch::label);
        return Some(
            panel
                .child(
                    title.child(switch(p, "style-normox-switch", "Normox", s.normox.on, true, move |s| turn(s, &of))),
                )
                .child(text(caption).font(ty::CAPTION).color(p.text_faint).wrap()),
        );
    }
    let changed = shown(s).iter().filter(|m| !s.normox.back(m)).count();
    let unsure = shown(s).iter().filter(|m| s.normox.unsure(m)).count();
    let note = |line: String| text(line).font(ty::CAPTION);
    let title = match s.normox.fetch {
        Some(fetch) => title.child(note(fetch.label()).color(p.text_dim)),
        None => title
            .children((changed > 0).then(|| note(tn("normox.places", changed as u64, &[])).color(p.text_dim)))
            .children((unsure > 0).then(|| {
                let line = tn("normox.to_check", unsure as u64, &[]);
                row()
                    .key("normox-to-check")
                    .role("button")
                    .label(line.clone())
                    .focusable(true)
                    .on_press(show_unsure)
                    .child(note(line).color(p.warn).a11y_hidden())
            })),
    };
    let can = ready(s) && s.normox.ask.is_none() && !s.speak.text.text.trim().is_empty();
    let grey = |line: String| text(line).font(ty::CAPTION).color(p.text_faint).wrap();
    let head = |name: String, caption: String| {
        col().gap(1.0).child(text(name).font(ty::LABEL).color(p.text)).child(grey(caption))
    };
    let whole = |key: &str, glyph, name: String, how| {
        let b = button(p, key, glyph, name, can, move |s| press(s, how, None))
            .center()
            .grow(1.0)
            .min_w(0.0)
            .fill(p.text_faint.alpha(0.1))
            .border(1.0, p.text_faint.alpha(0.3));
        b.focusable(can)
    };
    let all = col().w_full().gap(8.0).child(head(t("normox.whole"), t("normox.whole_caption"))).child(
        row()
            .w_full()
            .gap(8.0)
            .child(whole("normox-replace", &icons::SWAP, t("normox.replace"), How::Replace))
            .child(whole("normox-highlight", &icons::UNDERLINE, t("normox.highlight"), How::Highlight)),
    );
    let ways = [None, Some(How::Replace), Some(How::Highlight)];
    let names = [t("normox.off"), t("normox.replace"), t("normox.highlight")];
    let live = segmented_fill(
        p,
        "normox-live",
        &names.each_ref().map(String::as_str),
        &[],
        ways.iter().position(|way| *way == s.normox.live).unwrap_or(0),
        true,
        move |s, i| set_live(s, ways[i]),
    );
    let live = col().w_full().gap(8.0).child(head(t("normox.live"), t("normox.live_caption"))).child(live);
    let top = col().w_full().gap(8.0).child(title).child(grey(t("normox.about")));
    Some(panel.child(top).child(all).child(live))
}

/// The switch in Edit's Style, where the text is not at hand to change.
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
    s.normox.live = None;
    s.speak.text =
        TextEdit::new("On May 3 she ran 5 km in 24 minutes. The ticket was $12.50, and the train left at 10:30.");
    s.normox.follow(&s.speak.text.text);
    let mark = |was: &str, said: &str, other: &str, lit: bool| {
        let start = s.speak.text.text.find(was).unwrap_or(0);
        let readings = if other.is_empty() { Vec::new() } else { vec![said.to_owned(), other.to_owned()] };
        let (was, said) = (was.to_owned(), said.to_owned());
        Mark { at: start..start + was.len(), was, said, readings, settled: false, lit }
    };
    let marks = vec![
        mark("3", "third", "three", false),
        mark("5 km", "five kilometers", "", false),
        mark("24", "twenty-four", "", false),
        mark("$12.50", "twelve dollars and fifty cents", "", true),
        mark("10:30", "ten thirty", "half past ten", true),
    ];
    s.normox.put(&mut s.speak.text, marks, false);
}

pub(super) fn demo_selected(s: &mut AppState) {
    demo(s);
    let start = s.speak.text.text.find("The ticket").unwrap_or(0);
    s.speak.text.set_selection(start, s.speak.text.text.len());
    s.speak.text.focused = true;
    s.normox.selected = Selected { range: s.speak.text.range(), rested: true, ..Selected::default() };
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// What Normox says here, the longer first; an unsure one has another reading.
    const SAYS: [(&str, &str, &str); 5] = [
        ("5 км", "п'ять кілометрів", ""),
        ("24 хв", "двадцять чотири хвилини", ""),
        ("5", "п'ять", ""),
        ("3", "три", ""),
        ("7", "сьому", "сьоме"),
    ];

    fn answer(text: &str) -> Value {
        let (mut pieces, mut plain, mut at) = (Vec::new(), String::new(), 0);
        while at < text.len() {
            if let Some((was, said, other)) = SAYS.iter().find(|(was, ..)| text[at..].starts_with(was)) {
                pieces.push(json!({ "text": std::mem::take(&mut plain) }));
                pieces.push(if other.is_empty() {
                    json!({ "text": said, "was": was })
                } else {
                    json!({ "text": said, "was": was, "sure": false, "others": [other] })
                });
                at += was.len();
            } else {
                let c = text[at..].chars().next().unwrap();
                plain.push(c);
                at += c.len_utf8();
            }
        }
        pieces.push(json!({ "text": plain }));
        json!({ "pieces": pieces })
    }

    fn app(text: &str) -> AppState {
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let mut s = AppState::default();
        speak::scene_typed(&mut s);
        s.shell.asked = Some(Vec::new());
        s.shell.normox_languages = vec![speak::language(&s)];
        (s.normox, s.speak.text) = (Normox { on: false, live: None, ..Normox::default() }, TextEdit::new(text));
        s.speak.text.set_caret(text.len());
        s.speak.text.focused = true;
        settle(&mut s);
        s
    }

    fn asked(s: &AppState) -> Vec<&str> {
        s.shell.asked.as_ref().unwrap().iter().map(|(method, _)| method.as_str()).collect()
    }

    fn sent(s: &AppState) -> String {
        s.shell.asked.as_ref().unwrap().last().unwrap().1["text"].as_str().unwrap().to_owned()
    }

    fn reply(s: &mut AppState) {
        let (id, text) = (s.normox.ask.as_ref().unwrap().id, sent(s));
        on_engine(s, &EngineMsg::Response { id, result: Ok(answer(&text)) });
    }

    fn part(s: &AppState, of: &str) -> Option<Range<usize>> {
        let start = s.speak.text.text.find(of).unwrap();
        Some(start..start + of.len())
    }

    fn change(s: &mut AppState, how: How, of: Option<&str>) {
        let part = of.and_then(|of| part(s, of));
        press(s, how, part);
        reply(s);
    }

    fn wait(s: &mut AppState, seconds: f64) {
        settle(s);
        s.shell.now += seconds;
        settle(s);
    }

    fn write(s: &mut AppState, typed: &str) {
        s.speak.text.insert(typed);
        settle(s);
    }

    /// Each place: `+` replaced, `_` highlighted, `-` brought back, `?` not sure.
    fn places(s: &AppState) -> Vec<String> {
        let sign = |m: &Mark| {
            if s.normox.back(m) {
                "-"
            } else if m.lit {
                "_"
            } else {
                "+"
            }
        };
        let doubt = |m: &Mark| if s.normox.unsure(m) { "?" } else { "" };
        shown(s).iter().map(|m| format!("{}{}{}", sign(m), doubt(m), &s.normox.seen[m.at.clone()])).collect()
    }

    #[test]
    fn a_part_is_replaced_and_another_only_highlighted() {
        let mut s = app("Це 5 км. За 24 хв. І 3 дні.");
        change(&mut s, How::Replace, Some("Це 5 км"));
        assert_eq!(s.speak.text.text, "Це п'ять кілометрів. За 24 хв. І 3 дні.");
        change(&mut s, How::Highlight, Some("24"));
        assert_eq!(s.speak.text.text, "Це п'ять кілометрів. За 24 хв. І 3 дні.");
        assert_eq!(places(&s), ["+п'ять кілометрів", "_24 хв"]);
        let spoken = s.normox.spoken(&s.speak.text.text);
        assert_eq!(spoken.as_deref(), Some("Це п'ять кілометрів. За двадцять чотири хвилини. І 3 дні."));
    }

    #[test]
    fn the_selected_part_offers_all_three_and_greys_what_changes_nothing() {
        let _alone = super::super::CPU_HEAVY.write().unwrap_or_else(|e| e.into_inner());
        let offered = |how: Option<How>| {
            let mut s = app("Це 5 км і 3 дні.");
            if let Some(how) = how {
                change(&mut s, how, None);
            }
            s.speak.text.set_selection(0, s.speak.text.text.len());
            s.normox.selected = Selected { range: s.speak.text.range(), rested: true, ..Selected::default() };
            let noto =
                rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
            let env = rune::runtime::Env::new(true, 1.0);
            let mut rt = rune::runtime::Runtime::with_text(s, super::super::view, (1320.0, 820.0), env, noto);
            for _ in 0..4 {
                rt.frame(0.1);
            }
            let all = rt.elements();
            let find = |name| all.iter().find(|e| e.key.as_deref() == Some(name)).expect(name);
            let items = ["speak-selected-replace", "speak-selected-highlight", "speak-selected-back"].map(find);
            assert!(items.windows(2).all(|two| {
                let ([x, y, w, h], next) = (two[0].rect, two[1].rect);
                (next[0], next[2]) == (x, w) && next[1] >= y + h
            }));
            items.map(|e| e.opacity > 0.9)
        };
        assert_eq!(offered(None), [true, true, false]);
        assert_eq!(offered(Some(How::Replace)), [false, true, true]);
        assert_eq!(offered(Some(How::Highlight)), [true, false, true]);
    }

    #[test]
    fn a_place_goes_from_one_way_to_the_other_and_back() {
        let mut s = app("Це 5 км і 3 дні.");
        change(&mut s, How::Replace, None);
        change(&mut s, How::Highlight, None);
        assert_eq!((s.speak.text.text.as_str(), places(&s)), ("Це 5 км і 3 дні.", vec!["_5 км".into(), "_3".into()]));
        change(&mut s, How::Replace, Some("3"));
        assert_eq!(s.speak.text.text, "Це 5 км і три дні.");
        bring_back(&mut s, None);
        assert_eq!((s.speak.text.text.as_str(), places(&s).len()), ("Це 5 км і 3 дні.", 0));
        assert_eq!(s.normox.spoken(&s.speak.text.text), None);
    }

    #[test]
    fn undo_and_redo_go_through_replacing_highlighting_and_typing() {
        let mut s = app("Це 5 км і 3 дні.");
        change(&mut s, How::Highlight, Some("5 км"));
        change(&mut s, How::Replace, Some("3"));
        write(&mut s, " Так");
        let states = [
            ("Це 5 км і 3 дні.", vec![]),
            ("Це 5 км і 3 дні.", vec!["_5 км"]),
            ("Це 5 км і три дні.", vec!["_5 км", "+три"]),
            ("Це 5 км і три дні. Так", vec!["_5 км", "+три"]),
        ];
        let check = |s: &AppState, i: usize| {
            let (text, marks) = &states[i];
            assert_eq!(
                (s.speak.text.text.as_str(), places(s)),
                (*text, marks.iter().map(|m| (*m).into()).collect()),
                "{i}"
            );
        };
        for _ in 0..2 {
            check(&s, 3);
            for i in [2, 1, 0] {
                step(&mut s, true);
                check(&s, i);
            }
            assert!(!s.normox.can_step(true));
            for i in [1, 2, 3] {
                step(&mut s, false);
                check(&s, i);
            }
        }
    }

    #[test]
    fn what_is_typed_changes_after_a_pause_and_again_when_more_belongs_to_it() {
        let mut s = app("");
        s.normox.live = Some(How::Replace);
        write(&mut s, "Це 5");
        wait(&mut s, 0.5);
        assert!(asked(&s).is_empty(), "still typing");
        wait(&mut s, 0.6);
        reply(&mut s);
        assert_eq!((s.speak.text.text.as_str(), s.speak.text.focus), ("Це п'ять", "Це п'ять".len()));
        write(&mut s, " км");
        wait(&mut s, 1.1);
        assert_eq!(sent(&s), "Це 5 км");
        reply(&mut s);
        assert_eq!((s.speak.text.text.as_str(), places(&s)), ("Це п'ять кілометрів", vec!["+п'ять кілометрів".into()]));
        let before = asked(&s).len();
        wait(&mut s, 5.0);
        assert_eq!(asked(&s).len(), before, "nothing new to read");
    }

    #[test]
    fn typing_can_only_highlight_and_reads_just_the_changed_lines() {
        let mut s = app("Перший рядок, 3 дні.\n");
        s.normox.live = Some(How::Highlight);
        wait(&mut s, 1.1);
        reply(&mut s);
        write(&mut s, "За 24 хв");
        wait(&mut s, 1.1);
        assert_eq!(sent(&s), "За 24 хв");
        reply(&mut s);
        assert_eq!(s.speak.text.text, "Перший рядок, 3 дні.\nЗа 24 хв");
        assert_eq!(places(&s), ["_3", "_24 хв"]);
    }

    #[test]
    fn what_is_undone_or_brought_back_is_left_alone_while_typing() {
        for undo in [true, false] {
            let mut s = app("Це 5 км");
            s.normox.live = Some(How::Replace);
            wait(&mut s, 1.1);
            reply(&mut s);
            if undo {
                step(&mut s, true)
            } else {
                bring_back(&mut s, None)
            }
            assert_eq!((s.speak.text.text.as_str(), places(&s)), ("Це 5 км", vec!["-5 км".into()]));
            s.speak.text.set_caret("Це 5 км".len());
            write(&mut s, " і 3 дні");
            wait(&mut s, 1.1);
            reply(&mut s);
            assert_eq!(
                (s.speak.text.text.as_str(), places(&s)),
                ("Це 5 км і три дні", vec!["-5 км".into(), "+три".into()])
            );
        }
    }

    #[test]
    fn an_answer_for_a_text_edited_meanwhile_is_asked_for_again() {
        let mut s = app("Це 5 км. І 3 дні.");
        let part = part(&s, "3 дні");
        press(&mut s, How::Replace, part);
        let (id, old) = (s.normox.ask.as_ref().unwrap().id, answer(&sent(&s)));
        s.speak.text.set_caret(0);
        s.speak.text.insert("Ось: ");
        on_engine(&mut s, &EngineMsg::Response { id, result: Ok(old) });
        assert_eq!(s.speak.text.text, "Ось: Це 5 км. І 3 дні.");
        reply(&mut s);
        assert_eq!(s.speak.text.text, "Ось: Це 5 км. І три дні.");
    }

    #[test]
    fn generate_waits_for_what_was_just_typed() {
        let mut s = app("Це 5 км");
        s.normox.live = Some(How::Highlight);
        speak::generate(&mut s);
        speak::generate(&mut s);
        assert_eq!((asked(&s), s.queue.items.len()), (vec!["text.normox"], 0));
        reply(&mut s);
        let item = &s.queue.items[0];
        assert_eq!((item.text.as_str(), &item.params["text"]), ("Це 5 км", &json!("Це 5 км")));
        assert_eq!(item.params["spoken"], "Це п'ять кілометрів");
        assert_eq!(s.queue.items.len(), 1);
    }

    #[test]
    fn a_failure_is_said_once_and_the_text_is_still_generated() {
        let mut s = app("Це 5 км");
        s.normox.live = Some(How::Replace);
        speak::generate(&mut s);
        let error = crate::engine::protocol::EngineError {
            code: "not_ready".into(),
            message: "No internet.".into(),
            detail: None,
            reason: Some("normox_models".into()),
        };
        let id = s.normox.ask.as_ref().unwrap().id;
        on_engine(&mut s, &EngineMsg::Response { id, result: Err(error) });
        assert_eq!((s.shell.toasts.len(), s.queue.items.len()), (1, 1));
        wait(&mut s, 5.0);
        assert_eq!(asked(&s).iter().filter(|method| **method == "text.normox").count(), 1);
    }

    #[test]
    fn a_highlighted_place_that_is_edited_is_read_again_and_a_replaced_one_keeps_the_edit() {
        let mut s = app("Це 5 км і 3 дні.");
        change(&mut s, How::Highlight, Some("5 км"));
        change(&mut s, How::Replace, Some("3"));
        s.speak.text.set_caret("Це 5".len());
        write(&mut s, "0");
        assert_eq!(places(&s), ["+три"]);
        let at = part(&s, "три").unwrap();
        s.speak.text.set_selection(at.start, at.end);
        write(&mut s, "чотири");
        change(&mut s, How::Replace, None);
        assert_eq!(places(&s).last().unwrap(), "+чотири");
        change(&mut s, How::Highlight, Some("чотири"));
        assert!(s.normox.spoken(&s.speak.text.text).unwrap().ends_with("чотири дні."), "the edit is what is said");
    }

    #[test]
    fn another_reading_settles_an_unsure_place_both_ways() {
        for (how, text) in [(How::Replace, "По сьоме."), (How::Highlight, "По 7.")] {
            let mut s = app("По 7.");
            change(&mut s, how, None);
            assert!(places(&s)[0].contains('?'));
            s.normox.choose(&mut s.speak.text, 0, "сьоме");
            assert_eq!(s.speak.text.text, text);
            assert!(!places(&s)[0].contains('?'));
            assert_eq!(s.normox.spoken(text).unwrap_or(text.into()), "По сьоме.");
            step(&mut s, true);
            assert!(places(&s)[0].contains('?'));
        }
    }

    #[test]
    fn the_marks_come_back_with_their_text_after_a_restart() {
        let mut s = app("Це 5 км, по 7.");
        change(&mut s, How::Replace, Some("5"));
        change(&mut s, How::Highlight, Some("7"));
        assert!(s.normox.take_unsaved() && !s.normox.take_unsaved());
        let (saved, text) = (s.normox.saved().unwrap(), s.speak.text.text.clone());
        let mut next = Normox { live: None, ..Normox::default() };
        next.restore(&saved, "another text");
        assert!(next.marks.is_empty());
        next.restore(&saved, &text);
        assert_eq!((&next.marks, next.spoken(&text)), (&s.normox.marks, s.normox.spoken(&text)));
        let old = json!({ "text": "7 a", "marks": [{ "at": { "start": 0, "end": 1 }, "was": "7", "said": "сім" }] });
        next.restore(&old.to_string(), "7 a");
        assert_eq!(next.marks.len(), 1);
    }

    #[test]
    fn a_late_answer_does_not_touch_a_text_opened_meanwhile() {
        let mut s = app("Це 5 км.");
        press(&mut s, How::Replace, None);
        let (id, old) = (s.normox.ask.as_ref().unwrap().id, answer("Це 5 км."));
        speak::take_text(&mut s, "Інший текст, 7 км.");
        on_engine(&mut s, &EngineMsg::Response { id, result: Ok(old) });
        assert_eq!(s.speak.text.text, "Інший текст, 7 км.");
        assert_eq!(asked(&s), ["text.normox"]);
    }

    #[test]
    fn turning_a_switch_on_fetches_the_models() {
        let mut s = app("");
        turn(&mut s, "uk");
        assert_eq!(s.shell.asked.as_ref().unwrap()[0], ("normox.prepare".into(), json!({ "language": "uk" })));
        turn(&mut s, "uk");
        set_live(&mut s, Some(How::Highlight));
        set_live(&mut s, Some(How::Replace));
        assert_eq!(asked(&s), ["normox.prepare", "normox.prepare"]);
    }
}
