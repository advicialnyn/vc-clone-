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

    /// The `readings` of a request, for a book in `lang`.
    pub fn readings(&self, lang: &str) -> Value {
        if self.lang == lang { json!(self.picks) } else { json!([]) }
    }

    fn speak(&mut self, lang: &str) {
        if self.lang != lang {
            *self = Unsure { lang: lang.to_owned(), changes: self.changes + 1, ..Default::default() };
        }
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

/// The dialog, and the chapter the engine looks at.
#[derive(Default)]
pub struct Check {
    open: bool,
    /// The request, its chapter and language.
    req: Option<(u64, u64, String)>,
    error: Option<String>,
    typing: Option<(Spot, TextEdit)>,
}

fn chapter_key(c: &book::DraftChapter) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&c.title, c.key()).hash(&mut h);
    h.finish()
}

/// The places of the ticked chapters, each with its chapter; the same words twice are one place.
fn places(s: &AppState) -> Vec<(usize, &Place)> {
    let Some(d) = s.book.draft.as_ref().filter(|d| d.unsure.lang == book::book_language(s)) else { return Vec::new() };
    let mut met = HashSet::new();
    let chapters = d.chapters.iter().enumerate().filter(|(_, c)| c.include);
    chapters
        .flat_map(|(i, c)| d.unsure.of(chapter_key(c)).unwrap_or_default().iter().map(move |p| (i, p)))
        .filter(|(_, p)| (s.book.read_titles || !p.title) && met.insert(&p.spot))
        .collect()
}

/// The ticked chapters checked, and all of them.
fn checked(s: &AppState) -> (usize, usize) {
    let Some(d) = s.book.draft.as_ref() else { return (0, 0) };
    let same = d.unsure.lang == book::book_language(s);
    let ticked = d.chapters.iter().filter(|c| c.include);
    (ticked.clone().filter(|c| same && d.unsure.of(chapter_key(c)).is_some()).count(), ticked.count())
}

/// Asks for the next chapter that was not checked yet; its answer asks for the one after.
fn next(s: &mut AppState) {
    let lang = book::book_language(s);
    if !s.book.unsure.open || s.book.unsure.req.is_some() || !super::normox::wanted(s, &lang) {
        return;
    }
    let Some(d) = s.book.draft.as_mut() else { return };
    d.unsure.speak(&lang);
    let chapter = d.chapters.iter().filter(|c| c.include).find(|c| d.unsure.of(chapter_key(c)).is_none());
    let Some(c) = chapter else { return };
    let (key, params) = (chapter_key(c), json!({ "title": c.title, "text": c.text, "language": lang }));
    match shell::request(s, "book.unsure", params) {
        Some(id) => s.book.unsure.req = Some((id, key, lang)),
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

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Response { id, result } if s.book.unsure.req.as_ref().is_some_and(|r| r.0 == *id) => {
            let Some((_, key, lang)) = s.book.unsure.req.take() else { return };
            let found = match result {
                Ok(v) => Vec::<Place>::deserialize(&v["places"]).unwrap_or_default(),
                Err(e) => {
                    s.book.unsure.error = Some(super::errors::say_or(e, &t("normox.failed")));
                    return;
                }
            };
            if let Some(d) = s.book.draft.as_mut().filter(|d| d.unsure.lang == lang) {
                let now: Vec<u64> = d.chapters.iter().map(chapter_key).collect();
                d.unsure.found.retain(|(k, _)| now.contains(k) && *k != key);
                if now.contains(&key) {
                    d.unsure.found.push((key, found));
                }
                d.unsure.changes += 1;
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
        card = card.child(
            col()
                .key("unsure-progress")
                .w_full()
                .gap(6.0)
                .child(caption(tf("unsure.checking", &[("seen", &seen), ("all", &all)]), p.text_dim).role("status"))
                .child(progress_bar(p, Some(seen as f32 / all.max(1) as f32))),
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
    let read_again = book::has_read(s).then(|| caption(t("unsure.read_again"), p.text_faint).grow(1.0).min_w(0.0));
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
    s.book.unsure = Check { open: true, req: Some((7, 0, String::new())), ..Default::default() };
    let place = |before: &str, was: &str, after: &str, said: &str, others: &[&str]| Place {
        spot: Spot { before: before.into(), was: was.into(), after: after.into() },
        said: said.into(),
        others: others.iter().map(|o| (*o).into()).collect(),
        title: false,
    };
    let lang = book::book_language(s);
    let Some(d) = s.book.draft.as_mut() else { return };
    d.unsure.speak(&lang);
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
    fn a_failure_is_said_and_can_be_tried_again() {
        let mut s = state();
        open(&mut s);
        on_engine(&mut s, &EngineMsg::Exited { code: None, stderr_tail: String::new() });
        assert!(s.book.unsure.req.is_none() && s.book.unsure.error.is_some());
        open(&mut s);
        assert!(s.book.unsure.req.is_some() && s.book.unsure.error.is_none());
    }
}
