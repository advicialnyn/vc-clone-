//! Before a book is read: the numbers and short forms Normox is not sure of, each with its readings to pick from. The
//! picks go to the engine beside the text, which keeps its digits: speakers found and chapters read stay valid.

use super::book;
use super::components::{Button, icon_el, icons, progress_bar, well};
use super::licence::{dialog_card, dialog_layer};
use super::shell;
use super::theme::{Palette, motion, radius, ty};
use super::voices::kit;
use crate::engine::EngineMsg;
use crate::i18n::{t, tf, tn};
use crate::state::{AppState, Screen};
use rune::{El, GrowthSpec, ScrollSpec, Span, TextEdit, col, el, row, text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// The engine cuts what stands around a place to this many characters (`normox._AROUND`).
const AROUND: usize = 40;
/// A chapter is checked in parts of about this many bytes, so that the bar moves and closing the dialog stops it.
const PART: usize = 20_000;

/// A place in the book, known by what stands around it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Spot {
    before: String,
    was: String,
    after: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Place {
    #[serde(flatten)]
    spot: Spot,
    /// What Normox will say.
    said: String,
    #[serde(default)]
    others: Vec<String>,
    #[serde(default)]
    title: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pick {
    #[serde(flatten)]
    spot: Spot,
    said: String,
}

/// What a draft keeps: the places found in its chapters and what was picked for them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Unsure {
    /// The language all of it is in.
    lang: String,
    /// By [`chapter_key`]: a chapter split, joined or renamed is checked again. A list, as a map with number keys
    /// does not come back out of the flattened draft.
    found: Vec<(u64, Vec<Place>)>,
    picks: Vec<Pick>,
    /// The Normox that found them: another one is sure of other places.
    #[serde(default)]
    version: String,
    /// The same for the other languages the book was in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<Unsure>,
    /// Counts the changes, for the draft to be saved.
    #[serde(skip)]
    pub changes: u64,
}

impl Unsure {
    /// The picks a book was started with.
    pub fn of_book(settings: &Value) -> Unsure {
        Unsure {
            lang: settings["language"].as_str().unwrap_or_default().to_owned(),
            picks: Vec::deserialize(&settings["readings"]).unwrap_or_default(),
            ..Default::default()
        }
    }

    /// The picks of a book the engine has, for a draft without any: it may have been started by another program.
    pub fn take(&mut self, settings: &Value) {
        let book = Unsure::of_book(settings);
        if book.picks.is_empty() || !self.picks_in(&book.lang).is_empty() {
            return;
        }
        if self.lang == book.lang || self.lang.is_empty() {
            (self.lang, self.picks) = (book.lang, book.picks);
        } else {
            self.others.retain(|o| o.lang != book.lang);
            self.others.push(book);
        }
        self.changes += 1;
    }

    fn picks_in(&self, lang: &str) -> &[Pick] {
        let here = std::iter::once(self).chain(&self.others).find(|u| u.lang == lang);
        here.map_or(&[], |u| u.picks.as_slice())
    }

    /// The `readings` of a request, for a book in `lang`.
    pub fn readings(&self, lang: &str) -> Value {
        json!(self.picks_in(lang))
    }

    fn speak(&mut self, lang: &str, version: &str) {
        if self.lang != lang {
            let (changes, mut others) = (self.changes + 1, std::mem::take(&mut self.others));
            let was = std::mem::take(self);
            if !was.lang.is_empty() {
                others.push(was);
            }
            let back = others.iter().position(|o| o.lang == lang).map(|i| others.swap_remove(i));
            *self = Unsure { lang: lang.to_owned(), others, changes, ..back.unwrap_or_default() };
        }
        if self.version != version {
            self.version = version.to_owned();
            self.found.clear();
            self.changes += 1;
        }
    }

    /// The places are found anew; the picks stay.
    fn forget(&mut self) {
        self.found.clear();
        self.others.iter_mut().for_each(|o| o.found.clear());
        self.changes += 1;
    }

    fn picked(&self, spot: &Spot) -> Option<&str> {
        self.picks.iter().find(|p| p.spot == *spot).map(|p| p.said.as_str())
    }

    fn pick(&mut self, spot: Spot, said: String) {
        self.picks.retain(|p| p.spot != spot);
        self.picks.push(Pick { spot, said });
        self.changes += 1;
    }

    fn of(&self, key: u64) -> Option<&[Place]> {
        self.found.iter().find(|(k, _)| *k == key).map(|(_, places)| places.as_slice())
    }
}

/// The chapter being checked: `at` is how far, `places` what was found up to there.
#[derive(Default)]
struct Begun {
    key: u64,
    lang: String,
    at: usize,
    places: Vec<Place>,
}

/// The dialog, and the chapter the engine looks at.
#[derive(Default)]
pub struct Check {
    open: bool,
    /// The request for a part of `begun`, and where the part ends.
    req: Option<(u64, usize)>,
    begun: Begun,
    error: Option<String>,
    typing: Option<(Spot, TextEdit)>,
}

fn chapter_key(c: &book::DraftChapter) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&c.title, c.key()).hash(&mut h);
    h.finish()
}

/// Where the part of a chapter that begins at `at` ends: after a paragraph, as Normox reads line by line.
fn part_end(text: &str, at: usize) -> usize {
    if text.len() - at <= PART {
        return text.len();
    }
    let near = text.floor_char_boundary(at + PART);
    let found = text[at..near].rfind("\n\n").filter(|n| *n > 0).map(|n| at + n);
    found.or_else(|| text[near..].find("\n\n").map(|n| near + n)).map_or(text.len(), |n| n + 2)
}

/// The draft's list, when it is for the book's language and by the Normox of now.
fn current(s: &AppState) -> Option<&Unsure> {
    let of_now = |u: &&Unsure| u.lang == book::book_language(s) && u.version == s.shell.normox_version;
    s.book.draft.as_ref().map(|d| &d.unsure).filter(of_now)
}

/// The places of the ticked chapters, each with its chapter; the same words twice are one place.
fn places(s: &AppState) -> Vec<(usize, &Place)> {
    let (Some(d), Some(unsure)) = (s.book.draft.as_ref(), current(s)) else { return Vec::new() };
    let mut met = HashSet::new();
    let chapters = d.chapters.iter().enumerate().filter(|(_, c)| c.include);
    chapters
        .flat_map(|(i, c)| unsure.of(chapter_key(c)).unwrap_or_default().iter().map(move |p| (i, p)))
        .filter(|(_, p)| (s.book.read_titles || !p.title) && met.insert(&p.spot))
        .collect()
}

/// The ticked chapters checked, and all of them.
fn checked(s: &AppState) -> (usize, usize) {
    let Some(d) = s.book.draft.as_ref() else { return (0, 0) };
    let unsure = current(s);
    let ticked = d.chapters.iter().filter(|c| c.include);
    (ticked.clone().filter(|c| unsure.is_some_and(|u| u.of(chapter_key(c)).is_some())).count(), ticked.count())
}

/// The share of the ticked text that is checked.
fn progress(s: &AppState) -> f32 {
    let (Some(d), unsure, begun) = (s.book.draft.as_ref(), current(s), &s.book.unsure.begun) else { return 0.0 };
    let (mut seen, mut all) = (0, 0);
    for c in d.chapters.iter().filter(|c| c.include) {
        let key = chapter_key(c);
        all += c.text.len();
        seen += match unsure.and_then(|u| u.of(key)) {
            Some(_) => c.text.len(),
            None if begun.key == key => begun.at,
            None => 0,
        };
    }
    seen as f32 / all.max(1) as f32
}

/// Asks for the next part of what was not checked yet; its answer asks for the one after.
fn next(s: &mut AppState) {
    let lang = book::book_language(s);
    if !s.book.unsure.open || s.book.unsure.req.is_some() || !super::normox::wanted(s, &lang) {
        return;
    }
    let Some(d) = s.book.draft.as_mut() else { return };
    d.unsure.speak(&lang, &s.shell.normox_version);
    let chapter = d.chapters.iter().filter(|c| c.include).find(|c| d.unsure.of(chapter_key(c)).is_none());
    let Some(c) = chapter else { return };
    let (key, begun) = (chapter_key(c), &mut s.book.unsure.begun);
    if (begun.key, &begun.lang) != (key, &lang) {
        *begun = Begun { key, lang: lang.clone(), ..Default::default() };
    }
    let (at, end) = (begun.at, part_end(&c.text, begun.at));
    let title = if at == 0 { c.title.as_str() } else { "" };
    let params = json!({ "title": title, "text": c.text[at..end], "language": lang });
    match shell::request(s, "book.unsure", params) {
        Some(id) => s.book.unsure.req = Some((id, end)),
        None => s.book.unsure.error = Some(shell::engine_down(s, t("normox.failed"))),
    }
}

fn open(s: &mut AppState) {
    s.book.unsure.open = true;
    s.book.unsure.error = None;
    next(s);
}

fn close(s: &mut AppState) {
    typed(s);
    s.book.unsure.open = false;
}

/// Another draft takes the place of this one: what is typed goes with the old one.
pub fn leave(s: &mut AppState) {
    typed(s);
    s.book.unsure = Check::default();
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.book.unsure.req.as_ref().is_some_and(|r| r.0 == *id) => {
            let Some((_, end)) = s.book.unsure.req.take() else { return };
            let begun = &mut s.book.unsure.begun;
            match result {
                Ok(v) => begun.places.extend(Vec::<Place>::deserialize(&v["places"]).unwrap_or_default()),
                Err(e) => {
                    s.book.unsure.error = Some(super::errors::say_or(e, &t("normox.failed")));
                    return;
                }
            }
            begun.at = end;
            let key = begun.key;
            if let Some(d) = s.book.draft.as_mut().filter(|d| d.unsure.lang == begun.lang) {
                let now: Vec<u64> = d.chapters.iter().map(chapter_key).collect();
                let whole = d.chapters.iter().find(|c| chapter_key(c) == key).is_some_and(|c| c.text.len() <= end);
                if whole {
                    d.unsure.found.retain(|(k, _)| now.contains(k) && *k != key);
                    d.unsure.found.push((key, std::mem::take(begun).places));
                    d.unsure.changes += 1;
                }
            }
            next(s);
        }
        // Other models are there now: what the ones before were unsure of counts no more.
        EngineMsg::Event(ev) if ev.event == "normox.prepared" && ev.data["ok"] == true => {
            if let Some(d) = s.book.draft.as_mut() {
                d.unsure.forget();
            }
            if s.book.unsure.begun.at > 0 {
                (s.book.unsure.begun, s.book.unsure.req) = (Begun::default(), None);
            }
            next(s);
        }
        EngineMsg::Exited { .. } if s.book.unsure.req.take().is_some() => {
            s.book.unsure.error = Some(t("book.engine_stopped"));
        }
        _ => {}
    }
}

/// Once a frame: a reading typed in the field is taken when the field is left.
pub fn settle(s: &mut AppState) -> bool {
    let left = s.book.unsure.typing.as_ref().is_some_and(|(_, edit)| !edit.focused) && !s.shell.scripted();
    if left {
        typed(s);
    }
    left
}

fn typed(s: &mut AppState) {
    let Some((spot, edit)) = s.book.unsure.typing.take() else { return };
    let said = edit.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let now = places(s).into_iter().find(|(_, p)| p.spot == spot).map(|(_, p)| reading(s, p).to_owned());
    if !said.is_empty() && now.is_some_and(|now| now != said) {
        pick(s, spot, said);
    }
}

fn pick(s: &mut AppState, spot: Spot, said: String) {
    if book::reading_locked(s) {
        return;
    }
    if let Some(d) = s.book.draft.as_mut() {
        d.unsure.pick(spot, said);
    }
}

/// What will be said at a place.
fn reading<'a>(s: &'a AppState, p: &'a Place) -> &'a str {
    s.book.draft.as_ref().and_then(|d| d.unsure.picked(&p.spot)).unwrap_or(&p.said)
}

fn settled(s: &AppState, p: &Place) -> bool {
    s.book.draft.as_ref().is_some_and(|d| d.unsure.picked(&p.spot).is_some())
}

/// "12 places, 3 chosen", or that there are none.
fn count(s: &AppState) -> String {
    let all = places(s);
    if all.is_empty() {
        return t("unsure.none");
    }
    let done = all.iter().filter(|(_, p)| settled(s, p)).count();
    tn("unsure.count", all.len() as u64, &[("done", &done)])
}

/// Over the voices of a draft, only while Normox is to read its numbers.
pub fn line(s: &AppState, p: Palette) -> Option<El> {
    super::normox::wanted(s, &book::book_language(s)).then(|| {
        let (seen, all) = checked(s);
        let said = if all > 0 && seen == all { count(s) } else { t("unsure.caption") };
        row()
            .key("book-unsure")
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(t("unsure.title")).font(ty::LABEL).color(p.text))
                    .child(text(said).font(ty::CAPTION).color(p.text_faint).wrap()),
            )
            .child(
                Button::new(t("unsure.check"))
                    .secondary()
                    .small()
                    .key("book-unsure-open")
                    .disabled(all == 0 || book::reading_locked(s) || !shell::engine_ready(s))
                    .on_press(open)
                    .build(p),
            )
    })
}

pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let c = &s.book.unsure;
    if !c.open || s.screen != Screen::Speak || !s.book.shown || s.book.draft.is_none() {
        return None;
    }
    let (seen, all) = checked(s);
    let caption = |said: String, color| text(said).font(ty::CAPTION).color(color).wrap();
    let mut card = dialog_card(p, t("unsure.title"), close)
        .key("unsure-dialog")
        .w(720.0)
        .h(540.0)
        .child(caption(t("unsure.help"), p.text_dim));
    if c.req.is_some() {
        let (said, share) = super::normox::fetching(s)
            .unwrap_or_else(|| (tf("unsure.checking", &[("seen", &seen), ("all", &all)]), progress(s)));
        card = card.child(
            col()
                .key("unsure-progress")
                .w_full()
                .gap(6.0)
                .child(caption(said, p.text_dim).role("status"))
                .child(progress_bar(p, Some(share))),
        );
    } else if let Some(why) = &c.error {
        card = card.child(
            row()
                .key("unsure-error")
                .w_full()
                .gap(12.0)
                .center_y()
                .child(caption(why.clone(), p.warn).grow(1.0).min_w(0.0))
                .child(Button::new(t("unsure.again")).small().key("unsure-again").on_press(open).build(p)),
        );
    } else {
        card = card.child(caption(count(s), p.text_dim).key("unsure-count").role("status"));
    }
    let rows: Rc<Vec<(usize, Place)>> = Rc::new(places(s).into_iter().map(|(i, p)| (i, p.clone())).collect());
    let list = col().key("unsure-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
        rows.len(),
        92.0,
        |_: &AppState, i| Cow::Owned(format!("unsure{i}")),
        move |s: &AppState, i| place_row(s, p, &rows, i),
    );
    let scroll = col()
        .key("unsure-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(14.0)
        .child(list);
    card = card.child(well(p).key("unsure-list").w_full().grow(1.0).min_h(0.0).padding(6.0).child(scroll));
    let read_again = book::has_sound(s).then(|| caption(t("unsure.read_again"), p.text_faint).grow(1.0).min_w(0.0));
    let done = Button::new(t("unsure.done")).primary().key("unsure-done").on_press(close).build(p);
    let foot = row().w_full().gap(12.0).center_y().justify_end().children(read_again).child(done);
    Some(dialog_layer(card.child(foot)).key("unsure-layer"))
}

/// The words around a place, and where it stands in them.
fn context(spot: &Spot) -> (String, usize) {
    let cut = |side: &str| if side.chars().count() >= AROUND { "…" } else { "" };
    let head = format!("{}{}", cut(&spot.before), spot.before);
    (format!("{head}{}{}{}", spot.was, spot.after, cut(&spot.after)), head.len())
}

fn place_row(s: &AppState, p: Palette, rows: &[(usize, Place)], i: usize) -> El {
    let Some((chapter, place)) = rows.get(i) else { return el() };
    let spot = &place.spot;
    let (said, done) = (reading(s, place), settled(s, place));
    let (words, at) = context(spot);
    let tint = if done { p.ok } else { p.warn };
    let mark = Span::new(at, at + spot.was.len()).color(tint).bg(tint.alpha(0.14), 3.0);
    let mut r = col().key(format!("unsure{i}")).w_full().gap(8.0).px(10.0).py(10.0);
    if i > 0 {
        r = r.border_sides([1.0, 0.0, 0.0, 0.0], p.well_rim);
    }
    if i == 0 || rows[i - 1].0 != *chapter {
        let title = s.book.draft.as_ref().and_then(|d| d.chapters.get(*chapter)).map(|c| c.title.clone());
        let title = title.unwrap_or_default();
        r = r
            .child(text(title).key(format!("unsure-chapter-name{i}")).font(ty::CAPTION).color(p.text_faint).truncate());
    }
    r = r.child(text(words).font(ty::BODY).color(p.text_dim).spans(vec![mark]).wrap());
    if s.book.unsure.typing.as_ref().is_some_and(|(at, _)| at == spot) {
        let edit = &s.book.unsure.typing.as_ref().expect("typing").1;
        let field = kit::submit_field(
            &p,
            edit,
            &t("unsure.own"),
            |s: &mut AppState| &mut s.book.unsure.typing.as_mut().expect("typing").1,
            typed,
        );
        return r.child(row().w_full().child(field));
    }
    let own = Some(said).filter(|said| *said != place.said && !place.others.iter().any(|o| o == said));
    let all = std::iter::once(place.said.as_str()).chain(place.others.iter().map(String::as_str)).chain(own);
    let mut chips = row().w_full().gap(8.0).flex_wrap().role("radiogroup").label(spot.was.clone());
    for (n, one) in all.enumerate() {
        let (spot, say) = (spot.clone(), one.to_owned());
        chips = chips.child(chip(p, format!("unsure{i}-{n}"), one, one == said, done, move |s| {
            pick(s, spot.clone(), say.clone());
        }));
    }
    let (spot, start) = (spot.clone(), said.to_owned());
    let type_own = move |s: &mut AppState| {
        typed(s);
        let mut edit = TextEdit::new(start.clone());
        edit.focused = true;
        s.book.unsure.typing = Some((spot.clone(), edit));
    };
    r.child(
        chips.child(
            Button::new(t("unsure.own")).ghost().small().key(format!("unsure{i}-own")).on_press(type_own).build(p),
        ),
    )
}

/// One reading: `on` is what will be said, `done` when it was picked and not only proposed.
fn chip(p: Palette, key: String, said: &str, on: bool, done: bool, press: impl Fn(&mut AppState) + 'static) -> El {
    let tint = if done { p.ok } else { p.warn };
    let b = row()
        .key(key.clone())
        .role("radio")
        .checked(on)
        .label(said.to_owned())
        .max_w(620.0)
        .h(28.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(radius::CONTROL)
        .motion(motion::UI)
        .hover(p.glass_hover)
        .press(p.glass_press)
        .focusable(true)
        .on_press(press);
    let b = if on { b.fill(tint.alpha(0.16)).border(1.0, tint.alpha(0.7)) } else { b.border(1.0, p.well_rim) };
    b.children((on && done).then(|| icon_el(&icons::CHECK, 12.0, tint)))
        .child(text(said.to_owned()).key(format!("{key}-name")).font(ty::LABEL).color(p.text).min_w(0.0).truncate())
}

pub(super) fn scene_checking(s: &mut AppState) {
    book::scene_imported(s);
    (s.normox.on, s.shell.normox_languages) = (true, vec![book::book_language(s)]);
    s.book.unsure = Check { open: true, req: Some((7, 0)), ..Default::default() };
    let place = |before: &str, was: &str, after: &str, said: &str, others: &[&str]| Place {
        spot: Spot { before: before.into(), was: was.into(), after: after.into() },
        said: said.into(),
        others: others.iter().map(|o| (*o).into()).collect(),
        title: false,
    };
    let lang = book::book_language(s);
    let Some(d) = s.book.draft.as_mut() else { return };
    d.unsure.speak(&lang, &s.shell.normox_version);
    let first = vec![
        place(
            "he paid the landlady in the spring of ",
            "1909",
            ", and not a day late.",
            "nineteen oh nine",
            &["one thousand nine hundred nine"],
        ),
        place("The clock over the bar stood at ", "4:30", " when he came in.", "four thirty", &["half past four"]),
    ];
    let second =
        vec![place("It was in vol. ", "II", " of the Britannica, on the lower shelf.", "two", &["the second"])];
    let keys: Vec<u64> = d.chapters.iter().filter(|c| c.include).map(chapter_key).collect();
    d.unsure.found = keys.into_iter().zip([first, second]).collect();
    let picked = d.unsure.found[0].1[1].clone();
    d.unsure.pick(picked.spot, "half past four".into());
}

pub(super) fn scene(s: &mut AppState) {
    scene_checking(s);
    s.book.unsure.req = None;
    let Some(d) = s.book.draft.as_mut() else { return };
    let left: Vec<u64> = d.chapters.iter().map(chapter_key).filter(|k| d.unsure.of(*k).is_none()).collect();
    d.unsure.found.extend(left.into_iter().map(|k| (k, Vec::new())));
    let spot = d.unsure.found[1].1[0].spot.clone();
    s.book.unsure.typing = Some((spot, TextEdit::new("volume two")));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        let mut s = AppState::default();
        book::scene_imported(&mut s);
        s.book.shown = true;
        (s.normox.on, s.shell.normox_languages) = (true, vec![book::book_language(&s)]);
        s.shell.asked = Some(Vec::new());
        let chapters = &mut s.book.draft.as_mut().unwrap().chapters;
        chapters.truncate(3); // the first one is not ticked
        s
    }

    fn answer(s: &mut AppState, places: Value) {
        let id = s.book.unsure.req.as_ref().unwrap().0;
        on_engine(s, &EngineMsg::Response { id, result: Ok(json!({ "places": places })) });
    }

    fn found(was: &str) -> Value {
        json!([{"before": "At ", "was": was, "after": " he left.", "said": "five", "others": ["the fifth"]}])
    }

    #[test]
    fn the_ticked_chapters_are_checked_one_after_another_and_once() {
        let mut s = state();
        open(&mut s);
        assert_eq!(s.shell.asked.as_ref().unwrap().len(), 1);
        answer(&mut s, found("5"));
        assert_eq!(checked(&s), (1, 2));
        answer(&mut s, found("5"));
        assert!(s.book.unsure.req.is_none());
        assert_eq!((checked(&s), s.shell.asked.as_ref().unwrap().len()), ((2, 2), 2));
        assert_eq!(places(&s).len(), 1, "the same words twice are one place");
        close(&mut s);
        open(&mut s);
        assert_eq!(s.shell.asked.as_ref().unwrap().len(), 2, "nothing is asked twice");
        s.book.draft.as_mut().unwrap().chapters[1].title.push('!');
        next(&mut s);
        assert_eq!(s.shell.asked.as_ref().unwrap().len(), 3, "a renamed chapter is checked again");
    }

    #[test]
    fn closing_stops_after_the_chapter_being_checked() {
        let mut s = state();
        open(&mut s);
        close(&mut s);
        answer(&mut s, found("5"));
        assert!(s.book.unsure.req.is_none());
        assert_eq!(checked(&s), (1, 2));
    }

    #[test]
    fn a_pick_is_sent_and_survives_a_restart() {
        let mut s = state();
        open(&mut s);
        answer(&mut s, found("5"));
        let spot = places(&s)[0].1.spot.clone();
        let mut edit = TextEdit::new("  at   five ");
        edit.focused = false;
        s.book.unsure.typing = Some((spot.clone(), edit));
        typed(&mut s);
        let lang = book::book_language(&s);
        let sent = json!([{"before": "At ", "was": "5", "after": " he left.", "said": "at five"}]);
        let d = s.book.draft.as_ref().unwrap();
        assert_eq!(d.unsure.readings(&lang), sent);
        assert_eq!(d.unsure.readings("xx"), json!([]), "another language has other words");
        let back: book::Draft = serde_json::from_str(&serde_json::to_string(d).unwrap()).unwrap();
        assert_eq!(back.unsure.readings(&lang), sent);
        assert_eq!(back.unsure.found, d.unsure.found);
        pick(&mut s, spot, "five".into());
        assert_eq!(s.book.draft.as_ref().unwrap().unsure.picks.len(), 1, "one pick for a place");
        let of_book = Unsure::of_book(&json!({ "language": lang, "readings": sent }));
        assert_eq!(of_book.readings(&lang), sent);
    }

    #[test]
    fn a_long_chapter_is_checked_in_parts_and_goes_on_where_it_was_stopped() {
        let mut s = state();
        let par = format!("{}\n\n", "Слово ".repeat(500));
        let long = par.repeat(12);
        s.book.draft.as_mut().unwrap().chapters.truncate(2);
        let c = &mut s.book.draft.as_mut().unwrap().chapters[1];
        c.text = long.clone();
        open(&mut s);
        answer(&mut s, found("5"));
        assert_eq!(checked(&s), (0, 1));
        assert!(progress(&s) > 0.2 && progress(&s) < 0.5, "{}", progress(&s));
        close(&mut s);
        answer(&mut s, found("6"));
        assert!(s.book.unsure.req.is_none(), "closing stops it inside the chapter");
        open(&mut s);
        while s.book.unsure.req.is_some() {
            answer(&mut s, json!([]));
        }
        let asked = s.shell.asked.as_ref().unwrap();
        assert!(asked.len() > 3);
        assert_eq!(asked.iter().map(|(_, p)| p["text"].as_str().unwrap()).collect::<String>(), long);
        assert!(asked[..asked.len() - 1].iter().all(|(_, p)| p["text"].as_str().unwrap().ends_with("\n\n")));
        let titles: Vec<bool> = asked.iter().map(|(_, p)| p["title"] != "").collect();
        assert_eq!(titles.iter().filter(|t| **t).count(), usize::from(titles[0]), "only the first part has the title");
        assert_eq!((checked(&s), places(&s).len()), ((1, 1), 2));
        assert_eq!(progress(&s), 1.0);
    }

    #[test]
    fn a_text_without_paragraphs_is_one_part() {
        let text = "ї".repeat(PART);
        assert_eq!(part_end(&text, 0), text.len());
        let text = format!("{text}\n\nend");
        assert_eq!(part_end(&text, 0), text.len() - 3);
        assert_eq!(part_end("", 0), 0);
    }

    #[test]
    fn the_picks_of_a_language_come_back_with_it() {
        let mut u = Unsure::default();
        let spot = |was: &str| Spot { before: String::new(), was: was.into(), after: String::new() };
        u.speak("uk", "1");
        u.pick(spot("5"), "п'ять".into());
        u.found.push((1, Vec::new()));
        u.speak("ru", "1");
        assert_eq!(u.readings("ru"), json!([]));
        u.pick(spot("5"), "пять".into());
        assert_eq!(u.readings("uk")[0]["said"], "п'ять");
        let mut u: Unsure = serde_json::from_str(&serde_json::to_string(&u).unwrap()).unwrap();
        u.speak("uk", "1");
        assert_eq!((u.picked(&spot("5")), u.found.len()), (Some("п'ять"), 1));
        u.speak("uk", "2");
        assert_eq!((u.picked(&spot("5")), u.found.len()), (Some("п'ять"), 0), "another Normox looks again");
        assert_eq!(u.readings("ru")[0]["said"], "пять");
    }

    #[test]
    fn a_draft_without_picks_takes_those_of_its_book() {
        let sent = json!([{"before": "", "was": "5", "after": "", "said": "five"}]);
        let book = json!({ "language": "en", "readings": sent });
        let mut u = Unsure::default();
        u.take(&book);
        assert_eq!(u.readings("en"), sent);
        u.pick(Spot { before: String::new(), was: "5".into(), after: String::new() }, "the fifth".into());
        u.take(&book);
        assert_eq!(u.readings("en")[0]["said"], "the fifth", "a pick of the draft stays");
        let mut other = Unsure { lang: "uk".into(), ..Default::default() };
        other.take(&book);
        assert_eq!((other.readings("en"), other.readings("uk")), (sent, json!([])));
    }

    #[test]
    fn newer_models_look_at_the_chapters_again() {
        let mut s = state();
        open(&mut s);
        let ready = |s: &mut AppState| {
            let data = json!({ "ok": true });
            let ev = crate::engine::protocol::Event { event: "normox.prepared".into(), data, job: None };
            on_engine(s, &EngineMsg::Event(ev));
        };
        ready(&mut s);
        answer(&mut s, found("5"));
        assert_eq!(checked(&s).0, 1, "the first request waited for the models");
        ready(&mut s);
        assert_eq!(checked(&s).0, 0);
        s.shell.normox_version = "another".into();
        answer(&mut s, found("5"));
        assert_eq!(checked(&s).0, 0, "found by the one before");
    }

    #[test]
    fn another_file_closes_the_list_and_keeps_what_was_typed() {
        let mut s = state();
        open(&mut s);
        answer(&mut s, found("5"));
        let spot = places(&s)[0].1.spot.clone();
        s.book.unsure.typing = Some((spot, TextEdit::new("at five")));
        leave(&mut s);
        assert!(!s.book.unsure.open && s.book.unsure.req.is_none());
        let lang = book::book_language(&s);
        assert_eq!(s.book.draft.as_ref().unwrap().unsure.readings(&lang)[0]["said"], "at five");
    }

    #[test]
    fn a_failure_is_said_and_can_be_tried_again() {
        let mut s = state();
        open(&mut s);
        on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
        assert!(s.book.unsure.req.is_none() && s.book.unsure.error.is_some());
        open(&mut s);
        assert!(s.book.unsure.req.is_some() && s.book.unsure.error.is_none());
    }
}
