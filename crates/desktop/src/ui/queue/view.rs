use super::books::{NewBook, Step};
use super::jobs::Question;
use super::{Ask, Item, Kind, Made, New, Status, jobs, listen, models};
use crate::i18n::{Said, t, tf};
use crate::state::{AppState, Screen};
use crate::ui::components::{
    Button, Tone, badge, empty_state, glass_card, glass_panel, icon_button, icon_el, icons, play_button, progress_bar,
};
use crate::ui::onboarding::DeviceInfo;
use crate::ui::shell::{self, EngineStatus};
use crate::ui::speak::{self, fmt_time, one_line};
use crate::ui::theme::{self, Palette, ty};
use crate::ui::{book, design, formats, lang, licence, modules, playbar, receivers, redub, train};
use rune::{Cx, El, GrowthSpec, ScrollSpec, col, el, row, text};
use serde_json::json;
use std::borrow::Cow;

pub static ICON: rune::Icon = rune::Icon {
    name: "queue",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M6.4 4H13.4M6.4 8H13.4M6.4 12H13.4M2.8 4V4.01M2.8 8V8.01M2.8 12V12.01"/>"#,
        "</g>"
    ),
};

static NEXT: rune::Icon = rune::Icon {
    name: "make-next",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M3.2 2.8H12.8M8 13.2V6M4.8 9.2L8 6L11.2 9.2"/>"#,
        "</g>"
    ),
};

/// The height of a whole text before it scrolls.
const WHOLE_H: f32 = 200.0;
const SLOT: f32 = 36.0;
const PROGRESS_W: f32 = 160.0;
const BOOK_BAR_W: f32 = 120.0;
const ROW_H: f32 = 64.0;

#[derive(Clone, Copy)]
enum Line {
    Now,
    Paused,
    Waiting(usize),
    Finished,
    Item(u64),
}

fn lines(s: &AppState) -> Vec<Line> {
    let ids = |of: fn(Status) -> bool| s.queue.items.iter().filter(move |i| of(i.status)).map(|i| Line::Item(i.id));
    let now: Vec<Line> = ids(|st| st == Status::Running).collect();
    let waiting: Vec<Line> = ids(|st| st == Status::Waiting).collect();
    let finished: Vec<Line> = ids(Status::finished).rev().collect();
    let paused: Vec<Line> = ids(|st| st == Status::Paused).collect();
    [(Line::Now, now), (Line::Paused, paused), (Line::Waiting(waiting.len()), waiting), (Line::Finished, finished)]
        .into_iter()
        .filter(|(_, items)| !items.is_empty())
        .flat_map(|(head, items)| std::iter::once(head).chain(items))
        .collect()
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = theme::palette(s, cx);
    let note = |key: &str, said: String| text(said).key(key.to_owned()).font(ty::CAPTION).color(p.warn).wrap();
    let clearable = s.queue.items.iter().any(Item::can_go);
    let panel = glass_panel(p)
        .key("queue-panel")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(22.0)
        .gap(14.0)
        .child(header(s, p, clearable))
        .children((clearable && s.queue.asks == Some(Ask::Clear)).then(|| confirm_clear(s, p)))
        .children(paused_note(s).map(|said| note("queue-paused", said)))
        .children(waits_for(s).map(|why| note("queue-waits", tf("queue.waits_for", &[("why", &why)]))))
        .child(if s.queue.items.is_empty() { empty(p) } else { list(s, p) });
    col().key("queue").w_full().h_full().px(16.0).pb(16.0).child(panel)
}

pub(in crate::ui) fn paused_note(s: &AppState) -> Option<String> {
    s.queue.paused.then(|| match s.queue.paused_why() {
        Some(why) => tf("queue.paused_why", &[("why", &why)]),
        None => t("queue.paused_note"),
    })
}

pub(in crate::ui) fn why_it_waits(s: &AppState) -> Option<String> {
    paused_note(s).or_else(|| held_by(s).map(|why| tf("queue.waits_for", &[("why", &why)])))
}

/// Why what is added now would not start.
pub(in crate::ui) fn why_it_would_wait(s: &AppState) -> Option<String> {
    paused_note(s).or_else(|| held_by(s).map(|why| tf("queue.starts_after", &[("why", &why)])))
}

/// "In the queue", how many are made before the item, and why nothing starts.
pub(in crate::ui) fn where_it_waits(s: &AppState, id: u64) -> String {
    let at = s.queue.items.iter().position(|i| i.id == id).unwrap_or(0);
    let goes_first = |(n, i): &(usize, &Item)| i.status == Status::Running || i.status == Status::Waiting && *n < at;
    let before = s.queue.items.iter().enumerate().filter(goes_first).count();
    let place = if before > 0 { tf("queue.in_line", &[("n", &before)]) } else { t("book.in_queue") };
    // The reason for a book asks to pause it, and an item of the queue needs no pause.
    let book = s.queue.running().and_then(|id| s.queue.get(id)).is_some_and(|i| i.kind == Kind::Book);
    let why = if book { paused_note(s) } else { why_it_waits(s) };
    std::iter::once(place).chain(why).collect::<Vec<_>>().join(" · ")
}

fn held_by(s: &AppState) -> Option<String> {
    let away = || shell::models_away(s).or_else(|| s.queue.waits_for_loading().then(|| t("engine.loading")));
    modules::busy_job(s).or_else(away).or_else(|| train::turn::no_voices(s))
}

fn waits_for(s: &AppState) -> Option<String> {
    let ready = matches!(s.shell.engine, EngineStatus::Ready { .. });
    let waits = ready && !s.queue.paused && s.queue.running().is_none() && s.queue.first_waiting().is_some();
    waits.then(|| held_by(s)).flatten()
}

fn left(s: &AppState) -> Option<String> {
    let waiting = s.queue.items.iter().filter(|i| i.status == Status::Waiting).count();
    let count = (waiting > 0).then(|| tf("queue.count_waiting", &[("n", &waiting)]))?;
    let time = speak::queue_time(s).map(|time| tf("book.left", &[("len", &time)]));
    Some(std::iter::once(count).chain(time).collect::<Vec<_>>().join(" · "))
}

fn header(s: &AppState, p: Palette, clearable: bool) -> El {
    let paused = s.queue.paused;
    let pause = Button::new(if paused { t("queue.resume") } else { t("queue.pause") })
        .small()
        .icon(if paused { &icons::PLAY } else { &icons::PAUSE })
        .key("queue-pause")
        .on_press(|s| s.queue.set_paused(!s.queue.paused));
    let pause = if paused { pause } else { pause.help(t("queue.pause_help")) };
    let failed = s.queue.items.iter().any(|i| i.status == Status::Failed && jobs::not_again(s, i).is_none());
    let again = Button::new(t("queue.retry_failed")).small().key("queue-try-failed").on_press(|s| {
        s.queue.asks = None;
        super::retry_failed(s);
    });
    let clear = Button::new(t("queue.clear"))
        .small()
        .icon(&icons::TRASH)
        .key("queue-clear")
        .disabled(!clearable || s.queue.asks == Some(Ask::Clear))
        .on_press(|s| {
            redub::turn::keep_lines(s);
            s.queue.asks = s.queue.items.iter().any(Item::can_go).then_some(Ask::Clear);
        });
    let only_needed = !clearable && s.queue.items.iter().any(Item::needed);
    let clear = if only_needed { clear.help(t("queue.clear_keeps")) } else { clear };
    row()
        .key("queue-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col().grow(1.0).min_w(0.0).gap(1.0).child(text(t("queue.title")).font(ty::TITLE).color(p.text)).children(
                left(s).map(|said| text(said).key("queue-left").font(ty::CAPTION).color(p.text_faint).wrap()),
            ),
        )
        .child(playbar::autoplay_button(s, p))
        .children(failed.then(|| again.build(p)))
        .child(pause.build(p))
        .child(clear.build(p))
}

fn confirm_clear(s: &AppState, p: Palette) -> El {
    let stays = s.queue.items.iter().any(Item::needed).then(|| t("queue.clear_keeps"));
    let said = std::iter::once(t("queue.clear_confirm")).chain(stays).collect::<Vec<_>>().join(" ");
    confirm(p, "queue-clear", Question::remove(said), |s| {
        redub::turn::keep_lines(s);
        s.queue.clear_finished();
    })
}

fn confirm(p: Palette, key: &str, asks: Question, yes: impl Fn(&mut AppState) + 'static) -> El {
    row()
        .key(format!("{key}-confirm"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(asks.said).font(ty::CAPTION).color(p.bad).grow(1.0).min_w(0.0).wrap())
        .child(
            Button::new(asks.yes)
                .danger()
                .small()
                .key(format!("{key}-yes"))
                .on_press(move |s| {
                    s.queue.asks = None;
                    yes(s);
                })
                .build(p),
        )
        .child(Button::new(asks.no).ghost().small().key(format!("{key}-no")).on_press(|s| s.queue.asks = None).build(p))
}

fn empty(p: Palette) -> El {
    col().key("queue-empty").w_full().grow(1.0).justify_center().child(empty_state(
        p,
        &ICON,
        &t("queue.empty_title"),
        &t("queue.empty_sub"),
    ))
}

fn list(s: &AppState, p: Palette) -> El {
    let lines = lines(s);
    let keys = lines.clone();
    let rows = col().key("queue-rows").w_full().gap(8.0).growth(GrowthSpec::default()).virtual_rows(
        lines.len(),
        ROW_H,
        move |_: &AppState, i| match keys[i] {
            Line::Now => Cow::Borrowed("queue-now"),
            Line::Paused => Cow::Borrowed("queue-paused-items"),
            Line::Waiting(_) => Cow::Borrowed("queue-waiting"),
            Line::Finished => Cow::Borrowed("queue-finished"),
            Line::Item(id) => Cow::Owned(format!("queue-item-{id}")),
        },
        move |s: &AppState, i| match lines[i] {
            Line::Now => heading(p, t("queue.now")),
            Line::Paused => heading(p, t("book.status_paused")),
            Line::Waiting(n) => heading(p, tf("queue.waiting", &[("n", &n)])),
            Line::Finished => heading(p, t("queue.finished")),
            Line::Item(id) => s.queue.get(id).map_or_else(el, |item| match item.kind {
                Kind::Speak => item_row(s, p, item),
                Kind::Book => book_row(s, p, item),
                kind => jobs::maker(kind).map_or_else(el, |maker| job_row(s, p, item, maker)),
            }),
        },
    );
    col()
        .key("queue-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(14.0)
        .child(rows)
}

fn heading(p: Palette, said: String) -> El {
    row().w_full().pt(4.0).child(text(said).font(ty::LABEL).color(p.text_dim))
}

fn meta(s: &AppState, item: &Item) -> String {
    let mut parts = vec![item.voice.clone()];
    if !models::has_chip(s, item) {
        parts.push(models::name(s, item));
    }
    match item.status {
        Status::Waiting => {
            parts.push(lang::name(&item.lang));
            parts.extend(item.error.clone());
        }
        Status::Running => {
            parts.push(lang::name(&item.lang));
            parts.extend(receivers::computers(s));
        }
        Status::Done => {
            parts.push(fmt_time(item.duration_s));
            parts.extend(item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &fmt_time(e))])));
        }
        Status::Failed => parts.extend(item.error.clone()),
        Status::Stopped => parts.push(t("queue.stopped")),
        Status::Paused => {}
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

fn item_row(s: &AppState, p: Palette, item: &Item) -> El {
    let id = item.id;
    let loaded = player_item(s).filter(|(of, _)| *of == id);
    let mark = |glyph, ink| el().size(SLOT, SLOT).center().child(icon_el(glyph, 16.0, ink).a11y_hidden());
    let has_sound = item.status == Status::Done || listen::has_live_sound(s, id);
    let lead = match item.status {
        Status::Running | Status::Done if has_sound => {
            let on = loaded.is_some_and(|(_, playing)| playing);
            let label = if on { t("speak.pause") } else { t("speak.play") };
            play_button(p, format!("queue-play-{id}"), label, on, move |s| play(s, id))
        }
        Status::Waiting | Status::Running | Status::Done | Status::Paused => el().size(SLOT, SLOT),
        Status::Failed => mark(&icons::ALERT, p.bad),
        Status::Stopped => mark(&icons::STOP, p.text_faint),
    };
    let why = licence::personal_only(s, licence::Item::Result { personal: item.personal });
    let open = s.queue.open_row == Some(id);
    let says_error = item.status == Status::Failed || item.status == Status::Waiting && item.error.is_some();
    let said = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(said_text(p, item, open).opacity(if why.is_some() { licence::GREYED } else { 1.0 }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(meta(s, item))
                        .font(ty::CAPTION)
                        .color(if says_error { p.bad } else { p.text_faint })
                        .wrap()
                        .shrink(),
                )
                .children(why.clone().map(|why| licence::personal_note(p, format!("queue-personal{id}"), why))),
        );
    let can_be_next = item.status == Status::Waiting && s.queue.first_waiting() != Some(id);
    let card = glass_card(p).w_full().padding(10.0);
    let card = if loaded.is_some() { card.border(1.5, p.accent) } else { card };
    card.child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(lead)
            .child(said)
            .children((item.status == Status::Running).then(|| progress(s)).flatten().map(|made| part(p, made)))
            .children(models::has_chip(s, item).then(|| models::chip(s, p, item)))
            .children(if item.status == Status::Done { done_buttons(s, p, item, why) } else { Vec::new() })
            .children(can_be_next.then(|| next_button(p, id)))
            .child(speak_button(p, id))
            .children(matches!(item.status, Status::Failed | Status::Stopped).then(|| retry_button(p, id, None)))
            .child(if item.status == Status::Running {
                stop_button(p, speak::cancel)
            } else {
                remove_button(p, id, t("queue.remove_help"))
            }),
    )
}

pub(in crate::ui) fn book_meta(s: &AppState, item: &Item) -> String {
    let (state, left) = book::turn::state(s, item);
    let mut parts = vec![state];
    match item.status {
        Status::Running => parts.extend(left),
        Status::Done => {
            parts.push(book::fmt_len(item.duration_s));
            parts.extend(item.elapsed_s.map(|e| tf("queue.made_in", &[("time", &book::fmt_len(e))])));
        }
        _ => {}
    }
    let narrator = item.book.as_ref().and_then(|b| b.awaits.get("narrator"));
    let to_make = narrator.is_some_and(|awaited| awaited.voice.is_none());
    let voice = if to_make { String::new() } else { item.voice.clone() };
    parts.extend([voice, lang::name(&item.lang)]);
    match item.status {
        Status::Running => parts.extend(book::turn::computers(s)),
        Status::Waiting => {
            parts.extend(book::turn::cannot_go_on(s, item).or_else(|| book::turn::waits_for(item)));
        }
        Status::Paused => parts.extend(book::turn::cannot_resume(s, item).or_else(|| book::turn::notice(s, item))),
        Status::Failed => {
            parts.truncate(1);
            parts.extend(item.error.clone());
        }
        _ => {}
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" · ")
}

fn book_row(s: &AppState, p: Palette, item: &Item) -> El {
    let id = item.id;
    let mark = |glyph, ink| el().size(SLOT, SLOT).center().child(icon_el(glyph, 16.0, ink).a11y_hidden());
    let lead = match item.status {
        Status::Failed => mark(&icons::ALERT, p.bad),
        Status::Stopped => mark(&icons::STOP, p.text_faint),
        Status::Paused => mark(&icons::PAUSE, p.warn),
        Status::Done => mark(&icons::CHECK, p.ok),
        Status::Waiting | Status::Running => el().size(SLOT, SLOT),
    };
    let why = match item.status {
        Status::Paused => book::turn::cannot_resume(s, item),
        _ => book::turn::cannot_go_on(s, item),
    };
    let blocked = why.is_some() && matches!(item.status, Status::Waiting | Status::Paused);
    // Cancel asks the engine.
    let can_cancel =
        book::turn::cannot_go_on(s, item).is_none() && matches!(s.shell.engine, EngineStatus::Ready { .. });
    let ink = match item.status {
        Status::Failed => p.bad,
        _ if blocked || book::turn::notice(s, item).is_some() => p.warn,
        _ => p.text_faint,
    };
    let title =
        row().w_full().gap(8.0).center_y().child(badge(p, &t("book.mode_book"), Tone::Neutral)).child(
            text(item.text.clone()).key("queue-name").font(ty::LABEL).color(p.text).truncate().shrink().min_w(0.0),
        );
    let said = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(title)
        .child(text(book_meta(s, item)).key(format!("queue-book-{id}")).font(ty::CAPTION).color(ink).wrap());
    let can_be_next = item.status == Status::Waiting && s.queue.first_waiting() != Some(id);
    let made = (item.status == Status::Running).then(|| book::turn::fraction(s, item)).flatten();
    let opens = icon_button(
        p,
        &format!("queue-book-open-{id}"),
        &icons::OPEN,
        &tf("book.open_entry", &[("title", &item.text)]),
        move |s| {
            s.queue.asks = None;
            if let Some(item) = s.queue.get(id).cloned() {
                book::turn::open(s, &item);
            }
        },
    );
    let ends = match item.status {
        Status::Running => vec![pause_book(s, p, item), cancel_book(s, p, item)],
        Status::Paused if can_cancel && !item.reads_more() => {
            vec![resume_book(s, p, id, why), cancel_book(s, p, item)]
        }
        Status::Paused => vec![resume_book(s, p, id, why), remove_button(p, id, t("queue.remove_book_help"))],
        Status::Failed | Status::Stopped => {
            vec![retry_button(p, id, why), remove_button(p, id, t("queue.remove_book_help"))]
        }
        Status::Waiting | Status::Done => vec![remove_button(p, id, t("queue.remove_book_help"))],
    };
    glass_card(p).w_full().padding(10.0).child(
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(lead)
            .child(said)
            .children(made.map(|part| el().w(BOOK_BAR_W).child(progress_bar(p, Some(part)))))
            .children(can_be_next.then(|| next_button(p, id)))
            .child(opens)
            .children(ends),
    )
}

fn job_row(s: &AppState, p: Palette, item: &Item, maker: &jobs::Maker) -> El {
    let id = item.id;
    let jobs::Row { said, part, play, buttons } = (maker.row)(s, p, item);
    let said = if item.is_interrupted() { format!("{} · {said}", t("queue.interrupted")) } else { said };
    let mark = |glyph, ink| el().size(SLOT, SLOT).center().child(icon_el(glyph, 16.0, ink).a11y_hidden());
    let lead = play.unwrap_or_else(|| match item.status {
        Status::Failed => mark(&icons::ALERT, p.bad),
        Status::Stopped => mark(&icons::STOP, p.text_faint),
        Status::Done => mark(&icons::CHECK, p.ok),
        Status::Paused => mark(&icons::PAUSE, p.warn),
        Status::Waiting | Status::Running => el().size(SLOT, SLOT),
    });
    let name = text(item.text.clone()).key("queue-name").font(ty::LABEL).color(p.text).truncate().shrink().min_w(0.0);
    let ink = if item.status == Status::Failed { p.bad } else { p.text_faint };
    let why = licence::personal_only(s, licence::Item::Result { personal: item.personal });
    let said = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(row().w_full().gap(8.0).center_y().child(badge(p, &(maker.label)(), Tone::Neutral)).child(name))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(said).key(format!("queue-job-{id}")).font(ty::CAPTION).color(ink).wrap().shrink())
                .children(why.map(|why| licence::personal_note(p, format!("queue-personal{id}"), why))),
        );
    let can_be_next = item.status == Status::Waiting && s.queue.first_waiting() != Some(id);
    let again = matches!(item.status, Status::Failed | Status::Stopped) || item.is_interrupted();
    let end = match item.status {
        Status::Running => stop_button(p, move |s| ask_or_end(s, id)),
        _ => {
            let help = (maker.asks)(item).map_or_else(|| t("queue.remove_help"), |asks| asks.help);
            remove_button(p, id, help)
        }
    };
    let asks = (s.queue.asks == Some(Ask::Remove(id))).then(|| (maker.asks)(item)).flatten();
    let asks = asks.map(|asks| confirm(p, "queue-remove-ask", asks, move |s| jobs::stop_or_remove(s, id)));
    glass_card(p)
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(lead)
                .child(said)
                .children(part.map(|part| el().w(BOOK_BAR_W).child(progress_bar(p, Some(part)))))
                .children(can_be_next.then(|| next_button(p, id)))
                .children(buttons)
                .children(again.then(|| retry_button(p, id, (maker.not_again)(s, item))))
                .children(maker.pauses.as_ref().and_then(|pauses| pause_or_resume(s, p, item, pauses)))
                .child(end),
        )
        .children(asks)
}

fn pause_or_resume(s: &AppState, p: Palette, item: &Item, pauses: &jobs::Pauses) -> Option<El> {
    let id = item.id;
    let running = item.status == Status::Running;
    if running || item.status == Status::Waiting && item.goes_on() {
        let pausing = running && (pauses.pausing)(s);
        let pause = Button::new(if pausing { t("book.pausing") } else { t("book.pause") })
            .small()
            .icon(&icons::PAUSE)
            .key(format!("queue-job-pause-{id}"))
            .disabled(running && !(pauses.can_pause)(s))
            .on_press(move |s| {
                s.queue.asks = None;
                jobs::pause(s, id);
            });
        return Some(pause.build(p));
    }
    let why = (pauses.blocked)(s, item);
    (item.status == Status::Paused && !item.is_interrupted()).then(|| {
        resume_button(s, p, format!("queue-job-resume-{id}"), why, move |s| {
            s.queue.asks = None;
            jobs::resume(s, id);
        })
    })
}

fn resume_button(
    s: &AppState,
    p: Palette,
    key: String,
    why: Option<String>,
    resume: impl Fn(&mut AppState) + 'static,
) -> El {
    let button = Button::new(t("book.resume")).small().icon(&icons::PLAY).key(key).disabled(why.is_some());
    let help = why.or_else(|| super::waits_turn(s).then(|| t("queue.resume_in_line")));
    let button = button.on_press(resume);
    match help {
        Some(help) => button.help(help).build(p),
        None => button.build(p),
    }
}

/// The engine's id of the item's book.
fn book_id(s: &AppState, id: u64) -> Option<String> {
    s.queue.get(id)?.book.as_ref()?.id.clone()
}

fn stop_book(s: &mut AppState, id: u64, how: &'static str) {
    s.queue.asks = None;
    if let Some(book) = book_id(s, id) {
        book::stop_book(s, &book, how);
    }
}

fn pause_book(s: &AppState, p: Palette, item: &Item) -> El {
    let id = item.id;
    Button::new(t("book.pause"))
        .small()
        .icon(&icons::PAUSE)
        .key(format!("queue-book-pause-{id}"))
        .disabled(!book::turn::can_stop(s, item))
        .on_press(move |s| stop_book(s, id, "pause"))
        .build(p)
}

fn resume_book(s: &AppState, p: Palette, id: u64, why: Option<String>) -> El {
    resume_button(s, p, format!("queue-book-resume-{id}"), why, move |s| {
        s.queue.asks = None;
        if let Some(item) = s.queue.get(id).cloned() {
            book::turn::resume(s, &item);
        }
    })
}

fn cancel_book(s: &AppState, p: Palette, item: &Item) -> El {
    let id = item.id;
    Button::new(t("book.cancel"))
        .ghost()
        .small()
        .key(format!("queue-book-cancel-{id}"))
        .help(book_id(s, id).map_or_else(|| t("book.cancel_help"), |book| book::turn::cancel_help(s, &book)))
        .disabled(item.status == Status::Running && !book::turn::can_stop(s, item))
        .on_press(move |s| stop_book(s, id, "cancel"))
        .build(p)
}

/// The item's text: one line, or all of it once it is pressed.
fn said_text(p: Palette, item: &Item, open: bool) -> El {
    let id = item.id;
    let line = one_line(&item.text);
    let shown = if open {
        let whole = text(item.text.clone()).font(ty::LABEL).color(p.text).wrap();
        col()
            .key("queue-whole")
            .w_full()
            .max_h(WHOLE_H)
            .scroll(ScrollSpec { stick_bottom: false })
            .scroll_edge_fade(14.0)
            .child(whole)
    } else {
        text(line.clone()).key("queue-name").font(ty::LABEL).color(p.text).truncate()
    };
    col()
        .key(format!("queue-text-{id}"))
        .role("button")
        .label(line)
        .expanded(open)
        .w_full()
        .min_w(0.0)
        .focusable(true)
        .on_press(move |s: &mut AppState| {
            s.queue.open_row = Some(id).filter(|id| s.queue.open_row != Some(*id));
        })
        .child(shown)
}

fn next_button(p: Palette, id: u64) -> El {
    icon_button(p, &format!("queue-next-{id}"), &NEXT, &t("queue.make_next"), move |s| {
        s.queue.asks = None;
        s.queue.make_next(id);
    })
}

fn speak_button(p: Palette, id: u64) -> El {
    let help = t("queue.open_in_speak");
    icon_button(p, &format!("queue-speak-{id}"), &icons::VOLUME, &help, move |s| open_in_speak(s, id))
}

fn done_buttons(s: &AppState, p: Palette, item: &Item, refused: Option<String>) -> Vec<El> {
    let id = item.id;
    let anchor = format!("queue-export-{id}");
    let menu = formats::Menu { anchor: anchor.clone(), ..Default::default() };
    let allowed = refused.is_none();
    let mut export = formats::export_button(p, menu, false, refused);
    if allowed {
        export = export.on_press(move |s: &mut AppState| export_menu(s, id, &anchor));
    }
    let reveal = icon_button(p, &format!("queue-reveal-{id}"), &icons::FOLDER, &t("speak.show_in_folder"), move |s| {
        if let Some(Err(e)) = listen::file_or_drop(s, id).map(|path| speak::reveal_file(&path)) {
            shell::toast(s, Tone::Danger, e);
        }
    });
    vec![models::again_button(s, p, item), export, reveal]
}

fn export_menu(s: &mut AppState, id: u64, anchor: &str) {
    let Some(src) = listen::file_or_drop(s, id) else { return };
    let Some(item) = s.queue.get(id) else { return };
    let menu = formats::Menu {
        anchor: anchor.to_owned(),
        audio: item.play.clone().unwrap_or_else(|| src.clone()),
        src,
        duration_s: item.duration_s,
        ..Default::default()
    };
    formats::toggle_menu(s, menu);
}

fn part(p: Palette, (k, total, fraction): (usize, usize, Option<f32>)) -> El {
    col()
        .key("queue-part")
        .w(PROGRESS_W)
        .gap(6.0)
        .child(text(tf("queue.part", &[("k", &k), ("total", &total)])).font(ty::CAPTION).color(p.text_dim).wrap())
        .child(progress_bar(p, fraction))
}

fn stop_button(p: Palette, stop: impl Fn(&mut AppState) + 'static) -> El {
    Button::new(t("queue.stop")).small().icon(&icons::STOP).key("queue-stop").on_press(stop).build(p)
}

fn retry_button(p: Palette, id: u64, why: Option<String>) -> El {
    let retry =
        Button::new(t("queue.retry")).small().key(format!("queue-retry-{id}")).disabled(why.is_some()).on_press(
            move |s| {
                s.queue.asks = None;
                super::retry(s, id);
            },
        );
    match why {
        Some(why) => retry.help(why).build(p),
        None => retry.build(p),
    }
}

fn remove_button(p: Palette, id: u64, help: String) -> El {
    Button::new(t("queue.remove"))
        .ghost()
        .small()
        .key(format!("queue-remove-{id}"))
        .help(help)
        .on_press(move |s| {
            redub::turn::keep_lines(s);
            ask_or_end(s, id);
        })
        .build(p)
}

fn ask_or_end(s: &mut AppState, id: u64) {
    let asks = s.queue.get(id).and_then(jobs::question);
    s.queue.asks = asks.map(|_| Ask::Remove(id));
    if s.queue.asks.is_none() {
        jobs::stop_or_remove(s, id);
    }
}

fn demo(s: &mut AppState, said: &str, voice: &str, lang: &str, model: &str) -> u64 {
    let new = New {
        text: said.into(),
        voice_id: "me".into(),
        voice: voice.into(),
        lang: lang.into(),
        preset: String::new(),
        params: json!({ "model": model, "exact_stress": true }),
        accent: None,
    };
    s.queue.add(new, 0.0)
}

pub(in crate::ui) fn demo_waiting(s: &mut AppState) {
    demo(
        s,
        "The second chapter starts on a cold morning, long before anyone in the house is awake.",
        "Sage",
        "en",
        "zonos",
    );
    demo(s, "Привіт! За хвилину цей абзац прозвучить моїм власним голосом.", "Taras", "uk", "auto");
}

fn scene_empty(s: &mut AppState) {
    speak::demo_voice(s, true);
    speak::demo_models(s);
    s.screen = Screen::Queue;
}

const YESTERDAY: &str = "Yesterday's text, made while the computer had nothing else to do.";

pub(in crate::ui) fn scene_mixed(s: &mut AppState) {
    scene_empty(s);
    let done = demo(s, YESTERDAY, "Sage", "en", "auto");
    s.queue.started(done);
    let made = Made {
        path: "/tmp/queue1.mp3".into(),
        play: "/tmp/queue1.wav".into(),
        duration_s: 151.0,
        elapsed_s: Some(48.0),
        personal: false,
        made_by: Some("omnivoice".into()),
    };
    s.queue.done(done, made);
    let failed = demo(s, "A text that could not be made.", "Sage", "pl", "voxcpm");
    s.queue.started(failed);
    s.queue.failed(
        failed,
        "No installed voice model speaks Polish, and the one that did was removed while this text was waiting. \
         Install one in Settings > Modules, choose it in Speak, and then try this text again."
            .into(),
    );
    let stopped = demo(s, "A text that was stopped half way.", "Sage", "en", "auto");
    s.queue.started(stopped);
    s.queue.stopped(stopped);
    let running = demo(
        s,
        "The first sentence of the text is long enough to be cut at the end of its line, because a queue is made for \
         long texts.\n\nA second paragraph follows it.",
        "Sage",
        "en",
        "chatterbox",
    );
    s.queue.started(running);
    speak::demo_part(s, running, 12, 47);
    demo_waiting(s);
    let what = Said::key("playbar.speak_result");
    let (source, status) = (playbar::Source::Speak, playbar::Status::Playing);
    playbar::scene_now(s, "/tmp/queue1.wav", one_line(YESTERDAY), what, source, status, 42.0, 151.0);
    s.playbar.now.as_mut().unwrap().item = Some(done);
}

/// One queue with results of both modes, in Commercial mode.
pub(in crate::ui) fn scene_both_modes(s: &mut AppState) {
    scene_mixed(s);
    licence::demo(s, true, true);
    let voice = "The narrator of the long winter evenings by the fire. ".repeat(3);
    let personal = Item { id: 100, personal: true, voice, ..s.queue.items[0].clone() };
    s.queue.items.truncate(1);
    s.queue.items.push(personal);
}

fn demo_book(s: &mut AppState, title: &str, voice: &str, id: Option<&str>) -> u64 {
    let new = NewBook {
        step: Step::Start,
        id: id.map(str::to_owned),
        source: Some(format!("/home/me/Books/{title}.epub").into()),
        title: title.into(),
        voice_id: "me".into(),
        voice: voice.into(),
        lang: "en".into(),
        preset: String::new(),
        params: json!({ "speed": 1.0 }),
        chapters: Some(json!([])),
        audio_s: 5400.0,
        awaits: Default::default(),
        numbers: Vec::new(),
    };
    s.queue.put_book(new, 0.0)
}

/// A book in every state among texts, one of them being read.
fn scene_books(s: &mut AppState) {
    book::scene_generating(s);
    s.screen = Screen::Queue;
    let read = s.book.project.clone().unwrap_or_default();
    let done = demo_book(s, "The Time Machine", "Sage", Some("time-machine"));
    s.queue.started(done);
    s.queue.book_done(done, 14_400.0, 4_300.0);
    let failed = demo_book(s, "Dracula", "Sage", Some("dracula"));
    s.queue.started(failed);
    s.queue.failed(failed, "There is not enough free space on the disk to go on with this book.".into());
    let cancelled = demo_book(s, "Emma", "Sage", Some("emma"));
    s.queue.started(cancelled);
    s.queue.stopped(cancelled);
    let paused = demo_book(s, "Around the World in Eighty Days", "Sage", Some("eighty-days"));
    s.queue.started(paused);
    s.queue.book_paused(paused, false);
    let mut stopped = read.clone();
    (stopped.id, stopped.status, stopped.licence) = ("eighty-days".into(), "paused".into(), None);
    s.book.recent.push(stopped);
    let running = demo_book(s, &read.title, "Sage", Some(&read.id));
    s.queue.started(running);
    demo_waiting(s);
    demo_book(s, "The Count of Monte Cristo, in five volumes with the notes of every edition", "Taras", None);
}

/// Jobs of the Edit tab in every state, with a text and a book that wait.
fn scene_edits(s: &mut AppState) {
    redub::turn::scene_queue(s);
    demo_waiting(s);
    s.queue.items.pop();
    demo_book(s, "The Time Machine", "Sage", None);
}

pub(in crate::ui) fn demo_text(s: &mut AppState) {
    demo_waiting(s);
    let last = s.queue.items.last().map(|i| i.id);
    s.queue.items.retain(|i| i.kind != Kind::Speak || Some(i.id) == last);
}

fn scene_trainings(s: &mut AppState) {
    train::turn::scene_queue(s);
    s.screen = Screen::Queue;
}

/// The jobs of Design and of the Book screen beside a training, a text and a book.
fn scene_side_jobs(s: &mut AppState) {
    scene_trainings(s);
    s.queue.items.retain(|i| matches!(i.status, Status::Running));
    design::turn::demo_queue(s);
    let queue = std::mem::take(&mut s.queue);
    book::scene_cast_found(s);
    s.queue = queue;
    book::side_jobs(s);
    s.shell.toasts.clear();
    s.screen = Screen::Queue;
    demo_waiting(s);
    s.queue.items.pop();
    demo_book(s, "The Time Machine", "Sage", None);
    let again = demo_book(s, "Dracula", "Sage", Some("dracula"));
    let item = s.queue.items.iter_mut().find(|i| i.id == again).expect("added");
    item.params = serde_json::json!({ "chapters": [2, 5] });
    item.book.as_mut().expect("a book").step = Step::Reread;
}

/// The app was closed while a job was made, one of each kind that begins again.
fn scene_interrupted(s: &mut AppState) {
    scene_edits(s);
    let edit = s.queue.running().and_then(|id| s.queue.get(id)).cloned().expect("an edit job");
    scene_side_jobs(s);
    (s.redub, s.train, s.design, s.book) = Default::default();
    s.queue.items.insert(0, Item { id: s.queue.next_id, ..edit });
    s.queue.next_id += 1;
    let mut kinds = Vec::new();
    s.queue.items.retain_mut(|i| {
        let job = i.job.is_some() && !i.goes_on() && i.status != Status::Done;
        if job && !kinds.contains(&i.kind) {
            kinds.push(i.kind);
            i.status = Status::Paused;
        }
        i.status != Status::Running && (i.job.is_none() || i.status == Status::Paused)
    });
}

fn scene_discard(s: &mut AppState) {
    scene_trainings(s);
    s.queue.asks = s.queue.items.iter().find(|i| i.goes_on()).map(|i| Ask::Remove(i.id));
}

fn scene_remove_lines(s: &mut AppState) {
    scene_edits(s);
    s.queue.asks = s.queue.items.iter().find(|i| i.needed()).map(|i| Ask::Remove(i.id));
}

/// The paused book was begun in Personal mode, and Commercial mode is on.
fn scene_books_commercial(s: &mut AppState) {
    scene_books(s);
    s.queue.items.retain(|i| i.status == Status::Paused);
    licence::demo(s, true, true);
}

/// The paused book is open on the Book screen, with another voice picked since.
fn scene_books_other_voice(s: &mut AppState) {
    scene_books(s);
    s.queue.items.retain(|i| i.status == Status::Running);
    let id = s.queue.items[0].id;
    s.queue.book_paused(id, false);
    let read = s.book.project.as_mut().expect("the book");
    (read.status, read.voice_id) = ("paused".into(), Some("sage".into()));
}

/// A pause of the book holds its new chapters too, beside a chapter that an earlier Cancel stopped.
fn scene_book_held(s: &mut AppState) {
    scene_books_other_voice(s);
    let read = s.book.project.as_mut().expect("the book");
    read.voice_id = Some("me".into());
    let id = read.id.clone();
    let rows = [
        (Step::Reread, Status::Stopped, vec![3]),
        (Step::Reread, Status::Paused, vec![6]),
        (Step::Add, Status::Paused, vec![7, 8, 9]),
    ];
    for (step, status, numbers) in rows {
        let new = s.queue.next_id;
        let mut item = s.queue.items[0].clone();
        (item.id, item.status) = (new, status);
        item.params = json!({ "id": id, "chapters": numbers.iter().map(|n| n - 1).collect::<Vec<u32>>() });
        let book = item.book.as_mut().expect("a book");
        (book.step, book.begun, book.numbers) = (step, false, numbers);
        s.queue.items.push(item);
        s.queue.next_id += 1;
    }
    demo_waiting(s);
    s.queue.items.pop();
}

fn scene_paused(s: &mut AppState) {
    scene_empty(s);
    demo_waiting(s);
    s.queue.set_paused(true);
}

/// Each item of the mixed scene alone, with its whole text.
fn scene_open(s: &mut AppState, id: u64) {
    scene_mixed(s);
    s.queue.items.retain(|i| i.id == id);
    s.queue.items[0].text = "A paragraph of a long text, as it was typed in Speak.\n\n".repeat(20);
    s.queue.open_row = Some(id);
}

const NO_MEMORY: &str =
    "ZONOS3-Mini cannot run now: there is not enough free RAM. Close other apps, or choose a smaller model.";

fn scene_put_back(s: &mut AppState) {
    scene_mixed(s);
    s.queue.items[4..].iter_mut().for_each(|i| i.error = Some(NO_MEMORY.into()));
}

fn scene_model_menu(s: &mut AppState) {
    scene_mixed(s);
    s.queue.menu = Some(models::Menu::Change(6));
}

fn scene_again_menu(s: &mut AppState) {
    scene_mixed(s);
    s.queue.items.truncate(1);
    s.queue.menu = Some(models::Menu::Again(1));
}

fn scene_model_menu_commercial(s: &mut AppState) {
    scene_model_menu(s);
    licence::demo(s, true, true);
}

pub(in crate::ui) fn scene_paused_memory(s: &mut AppState) {
    scene_empty(s);
    demo_waiting(s);
    s.queue.items[1].params["model"] = json!("zonos");
    s.queue.started(1);
    let why = "ZONOS3-Mini cannot run now: the graphics card does not have enough free memory for it (1.5 of the card's \
               4.0 GB were free). Close programs that use the graphics card, or pick another model.";
    s.queue.out_of_memory(1, why.into());
}

fn scene_failed(s: &mut AppState) {
    scene_empty(s);
    for (said, failed) in [("The first text.", true), ("The second text.", false), ("The third text.", true)] {
        let id = demo(s, said, "Sage", "en", "auto");
        s.queue.started(id);
        if failed {
            s.queue.failed(id, "The voice model stopped while it was speaking.".into());
        } else {
            s.queue.stopped(id);
        }
    }
}

fn scene_left(s: &mut AppState) {
    scene_empty(s);
    s.onboarding.device = Some(DeviceInfo {
        backend: Some("cuda".into()),
        name: Some("NVIDIA GeForce RTX 4070".into()),
        vram_gb: Some(12.0),
        version: None,
        vendor: Some("nvidia".into()),
        cpu_fallback: Vec::new(),
    });
    for _ in 0..2 {
        demo(s, &"A long text that waits for its turn. ".repeat(400), "Sage", "en", "omnivoice");
    }
    s.queue.items.iter_mut().for_each(|i| i.preset = "speak omnivoice Best me en 1".into());
}

fn scene_left_failed(s: &mut AppState) {
    scene_left(s);
    let failed = demo(s, "A text that could not be made.", "Sage", "en", "auto");
    s.queue.started(failed);
    s.queue.failed(failed, "The voice model stopped while it was speaking.".into());
}

/// The whole tab in the smallest window: the header, and a row of each kind but the one being made.
fn scene_whole(s: &mut AppState) {
    scene_mixed(s);
    playbar::close(s);
    s.queue.items.retain(|i| !matches!(i.status, Status::Running | Status::Stopped));
    let rows = [
        (5, "speak zonos Best me+rvc en 1", "The second chapter starts on a cold morning. ".repeat(200)),
        (6, "speak holos Best me+rvc uk 1", "Привіт! Це перший абзац.\n\nА це другий абзац того самого тексту.".into()),
    ];
    for (id, preset, text) in rows {
        book::note_speed(s, preset.into(), 0.3);
        s.queue.change(id, |i| (i.preset, i.text) = (preset.into(), text));
    }
    s.queue.set_paused(true);
    s.queue.open_row = Some(6);
}

fn scene_clear_confirm(s: &mut AppState) {
    scene_mixed(s);
    s.queue.asks = Some(Ask::Clear);
}

fn scene_waits(s: &mut AppState) {
    train::scene_running(s);
    s.screen = Screen::Queue;
    demo_waiting(s);
}

pub fn scenes() -> &'static [crate::ui::Scene] {
    &[
        ("queue_empty", scene_empty),
        ("queue_mixed", scene_mixed),
        ("queue_both_modes", scene_both_modes),
        ("queue_books", scene_books),
        ("queue_edits", scene_edits),
        ("queue_remove_lines", scene_remove_lines),
        ("queue_trainings", scene_trainings),
        ("queue_side_jobs", scene_side_jobs),
        ("queue_interrupted", scene_interrupted),
        ("queue_discard_training", scene_discard),
        ("queue_books_commercial", scene_books_commercial),
        ("queue_books_other_voice", scene_books_other_voice),
        ("queue_book_held", scene_book_held),
        ("queue_paused", scene_paused),
        ("queue_open_done", |s| scene_open(s, 1)),
        ("queue_open_failed", |s| scene_open(s, 2)),
        ("queue_open_stopped", |s| scene_open(s, 3)),
        ("queue_open_running", |s| scene_open(s, 4)),
        ("queue_open_waiting", |s| {
            scene_open(s, 5);
            demo_waiting(s);
            s.queue.open_row = Some(7);
        }),
        ("queue_put_back", scene_put_back),
        ("queue_model_menu", scene_model_menu),
        ("queue_again_menu", scene_again_menu),
        ("queue_model_menu_commercial", scene_model_menu_commercial),
        ("queue_paused_memory", scene_paused_memory),
        ("queue_failed", scene_failed),
        ("queue_left", scene_left),
        ("queue_left_failed", scene_left_failed),
        ("queue_whole", scene_whole),
        ("queue_clear_confirm", scene_clear_confirm),
        ("queue_waits", scene_waits),
    ]
}

fn play(s: &mut AppState, id: u64) {
    listen::pick(s, id);
}

fn player_item(s: &AppState) -> Option<(u64, bool)> {
    let now = s.playbar.now.as_ref()?;
    let id = now.item.filter(|id| listen::in_player(s, *id))?;
    Some((id, now.status == playbar::Status::Playing))
}

fn progress(s: &AppState) -> Option<(usize, usize, Option<f32>)> {
    speak::item_made(s).filter(|item| s.queue.running() == Some(*item)).and_then(|_| speak::progress(s))
}

fn open_in_speak(s: &mut AppState, id: u64) {
    s.queue.asks = None;
    if let Some(item) = s.queue.get(id).cloned() {
        speak::load_item(s, &item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineMsg;
    use crate::engine::protocol::Event;
    use crate::i18n::Lang;
    use crate::ui::queue::listen::tests::Made;
    use crate::ui::{CPU_HEAVY, queue, settings};
    use rune::runtime::{Env, Runtime};
    use std::path::Path;

    fn drawn(scene: impl FnOnce(&mut AppState)) -> Runtime<AppState> {
        crate::i18n::set_for_thread(Lang::En);
        let mut s = AppState::default();
        scene(&mut s);
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let mut rt = Runtime::with_text(s, crate::ui::view, (1320.0, 1200.0), Env::new(true, 1.0), text);
        rt.frame(0.1);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        rt.click(key);
        rt.frame(0.1);
    }

    fn keys(rt: &Runtime<AppState>, prefix: &str) -> Vec<String> {
        rt.elements().iter().filter_map(|e| e.key.as_deref()?.strip_prefix(prefix).map(str::to_owned)).collect()
    }

    #[test]
    fn the_tab_counts_what_is_not_finished() {
        let mut s = AppState::default();
        assert_eq!(shell::tab_name(Screen::Queue, &s), t("tab.queue"));
        scene_mixed(&mut s);
        assert_eq!(shell::tab_name(Screen::Queue, &s), tf("tab.queue_count", &[("n", &3)]));
    }

    #[test]
    fn the_queue_tab_is_remembered_like_the_others() {
        assert_eq!(Screen::from_key("queue"), Some(Screen::Queue));
        assert_eq!(Screen::Queue.key(), Some("queue"));
    }

    #[test]
    fn a_job_cut_off_by_closing_the_app_says_so_and_can_be_tried_again() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_interrupted);
        let cut: Vec<(Kind, String)> = rt
            .state
            .queue
            .items
            .iter()
            .filter(|i| i.status == Status::Paused)
            .map(|i| (i.kind, i.id.to_string()))
            .collect();
        assert_eq!(cut.len(), 5, "{cut:?}");
        for (kind, id) in &cut {
            let key = format!("queue-job-{id}");
            let said = rt.elements().into_iter().find(|e| e.key.as_ref() == Some(&key)).and_then(|e| e.text).unwrap();
            assert!(said.starts_with(&format!("{} · ", t("queue.interrupted"))), "{kind:?}: {said}");
        }
        let ids: Vec<String> = cut.into_iter().map(|(_, id)| id).collect();
        assert_eq!((keys(&rt, "queue-retry-"), keys(&rt, "queue-job-resume-")), (ids.clone(), vec![]));
        assert!(!keys(&rt, "queue-clear").is_empty() && !rt.state.queue.items.iter().any(Item::can_go));
        click(&mut rt, &format!("queue-retry-{}", ids[0]));
        let first = rt.state.queue.running().or(rt.state.queue.first_waiting());
        assert_eq!(first.map(|id| id.to_string()), Some(ids[0].clone()), "before all others that wait");
    }

    #[test]
    fn an_edit_job_has_the_buttons_of_its_status() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_edits);
        let id = |rt: &Runtime<AppState>, status| {
            let of = |i: &&Item| i.kind == Kind::Dub && i.status == status;
            rt.state.queue.items.iter().find(of).unwrap().id.to_string()
        };
        let [running, waiting, failed] = [Status::Running, Status::Waiting, Status::Failed].map(|s| id(&rt, s));
        assert_eq!(keys(&rt, "queue-stop"), [""]);
        assert_eq!(keys(&rt, "queue-retry-"), std::slice::from_ref(&failed));
        let opens = keys(&rt, "queue-edit-open-");
        assert!([&running, &waiting, &failed].iter().all(|id| opens.contains(id)), "{opens:?}");
        assert!(!keys(&rt, "queue-remove-").contains(&running));
        click(&mut rt, "queue-stop");
        assert_eq!(rt.state.queue.get(running.parse().unwrap()).unwrap().status, Status::Stopped);
        assert!(!rt.state.redub.busy());
        click(&mut rt, &format!("queue-retry-{failed}"));
        let again = rt.state.queue.items.iter().rfind(|i| i.kind == Kind::Dub).unwrap();
        assert_eq!((again.id.to_string(), again.error.as_ref()), (failed, None));
    }

    #[test]
    fn each_item_has_the_buttons_of_its_status_and_finished_is_newest_first() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_mixed);
        assert_eq!(keys(&rt, "queue-item-"), ["4", "5", "6", "3", "2", "1"]);
        assert_eq!(keys(&rt, "queue-play-"), ["4", "1"]);
        assert_eq!(keys(&rt, "queue-stop"), [""]);
        assert_eq!(keys(&rt, "queue-retry-"), ["3", "2"]);
        assert_eq!(keys(&rt, "queue-remove-"), ["5", "6", "3", "2", "1"]);
    }

    #[test]
    fn the_row_of_what_is_being_read_says_how_many_computers_read_it() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let computers = crate::i18n::tn("receivers.computers", 3, &[]);
        let rows = |rt: Runtime<AppState>| {
            let said =
                |e: &rune::runtime::ElementInfo| e.text.as_deref().is_some_and(|said| said.ends_with(&computers));
            rt.elements().iter().filter(|e| said(e)).count()
        };
        assert_eq!((rows(drawn(scene_mixed)), rows(drawn(receivers::scene_queue))), (0, 1));
        assert_eq!((rows(drawn(scene_books)), rows(drawn(receivers::scene_queue_books))), (0, 1));
        assert_eq!((rows(drawn(scene_edits)), rows(drawn(receivers::scene_queue_edits))), (0, 1));
    }

    #[test]
    fn a_waiting_item_says_that_the_models_are_not_back() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let said = |tts: &str, rvc: &str, scene: fn(&mut AppState)| {
            let rt = drawn(|s| {
                scene(s);
                let engine = EngineStatus::Ready { device: None, tts: Some(tts.into()), rvc: Some(rvc.into()) };
                s.shell.set_engine(engine);
            });
            (keys(&rt, "queue-waits"), why_it_waits(&rt.state))
        };
        let waits = |s: &mut AppState| {
            demo_waiting(s);
            s.screen = Screen::Queue;
        };
        let line = |key: &str| Some(tf("queue.waits_for", &[("why", &t(key))]));
        assert_eq!(said("paused", "paused", waits), (vec![String::new()], line("engine.training")));
        assert_eq!(said("loading", "loading", waits), (vec![String::new()], line("engine.loading")));
        assert_eq!(said("ready", "paused", waits), (vec![String::new()], line("engine.training")));
        assert_eq!(said("ready", "missing", waits), (vec![], None));
        assert!(said("paused", "paused", scene_empty).0.is_empty());
    }

    #[test]
    fn the_buttons_change_the_queue() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_mixed);
        click(&mut rt, "queue-pause");
        assert!(rt.state.queue.paused);
        click(&mut rt, "queue-pause");
        assert!(!rt.state.queue.paused);
        click(&mut rt, "queue-retry-2");
        assert_eq!(rt.state.queue.get(2).unwrap().status, Status::Waiting);
        click(&mut rt, "queue-remove-5");
        assert!(rt.state.queue.get(5).is_none());
    }

    #[test]
    fn stop_ends_the_running_item_and_the_next_one_can_start() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_empty(s);
            s.shell.asked = Some(Vec::new());
            demo_waiting(s);
            assert!(queue::pump(s));
            speak::on_engine(s, &EngineMsg::Response { id: 1, result: Ok(json!({ "job": "job-1" })) });
        });
        assert_eq!(rt.state.queue.running(), Some(1));
        click(&mut rt, "queue-stop");
        assert_eq!(rt.state.queue.get(1).unwrap().status, Status::Stopped);
        queue::pump(&mut rt.state);
        assert_eq!(rt.state.queue.running(), Some(2));
        let asked: Vec<_> = rt.state.shell.asked.iter().flatten().map(|(method, _)| method.as_str()).collect();
        assert_eq!(asked, ["tts.generate", "tts.cancel", "tts.generate"]);
    }

    #[test]
    fn clearing_asks_first() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_mixed);
        click(&mut rt, "queue-clear");
        click(&mut rt, "queue-clear-no");
        assert_eq!((rt.state.queue.items.len(), keys(&rt, "queue-clear-yes").len()), (6, 0));
        click(&mut rt, "queue-clear");
        click(&mut rt, "queue-clear-yes");
        assert_eq!(keys(&rt, "queue-item-"), ["4", "5", "6"]);
    }

    #[test]
    fn every_row_names_its_model_after_the_voice() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_mixed);
        let line = |parts: &[&str]| parts.join(" · ");
        let made = tf("queue.made_in", &[("time", &fmt_time(48.0))]);
        assert!(says(&rt, &line(&["Sage", "OmniVoice", &fmt_time(151.0), &made])), "made as Auto");
        assert!(says(&rt, &line(&["Sage", "Chatterbox", &lang::name("en")])), "being made");
        for (lang, model) in [("en", t("speak.model_auto")), ("uk", "HolosTTS".into())] {
            let rt = drawn(|s| {
                scene_mixed(s);
                (s.queue.items[0].made_by, s.queue.items[0].lang) = (None, lang.into());
            });
            assert!(says(&rt, &line(&["Sage", &model, &fmt_time(151.0), &made])), "the engine did not say: {lang}");
        }
    }

    #[test]
    fn the_model_of_a_waiting_failed_or_stopped_item_is_changed_in_its_menu() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_mixed);
        assert_eq!(keys(&rt, "queue-model-"), ["5", "5-name", "6", "6-name", "3", "3-name", "2", "2-name"]);
        for id in [5, 3, 2] {
            let was = rt.state.queue.get(id).unwrap().clone();
            click(&mut rt, &format!("queue-model-{id}"));
            click(&mut rt, "queue-pick-dots");
            let item = rt.state.queue.get(id).unwrap();
            assert_eq!((&item.params["model"], item.status), (&json!("dots"), was.status), "{id}");
            assert_eq!(label(&rt, &format!("queue-model-{id}")), tf("speak.model_chip", &[("model", &"dots.tts")]));
            assert_eq!(keys(&rt, "queue-pick-").len(), 0, "the menu closed");
        }
        assert_eq!(rt.state.queue.items.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn the_menu_offers_what_speak_offers_and_dims_what_cannot_read_the_item() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for (commercial, cannot) in
            [(false, vec!["voxcpm", "chatterbox", "qwen"]), (true, vec!["omnivoice", "holos", "voxcpm"])]
        {
            let setup = move |s: &mut AppState| {
                scene_mixed(s);
                s.queue.items[5].params = json!({ "model": "zonos", "exact_stress": false });
                licence::demo(s, true, commercial);
            };
            let mut rt = drawn(setup);
            click(&mut rt, "queue-model-6");
            let mut speak = drawn(|s| {
                setup(s);
                s.screen = Screen::Speak;
                speak::set_language(s, "uk");
                s.speak.model_menu = true;
            });
            speak.frame(0.1);
            let offered = keys(&speak, "speak-model-");
            let ours = keys(&rt, "queue-pick-");
            assert!(ours.len() == 8 && ours.iter().all(|id| offered.contains(id)), "{ours:?} {offered:?}");
            let order: Vec<_> = offered.into_iter().filter(|id| ours.contains(id)).collect();
            assert_eq!(ours, order);
            let was = rt.state.queue.get(6).unwrap().clone();
            for id in cannot {
                assert!(ours.iter().any(|offered| offered == id), "{id}");
                click(&mut rt, &format!("queue-pick-{id}"));
                assert_eq!(rt.state.queue.get(6), Some(&was), "{id}");
                assert!(!keys(&rt, "queue-pick-").is_empty(), "the menu stays");
            }
            let why = tf("queue.model_language", &[("model", &"VoxCPM2"), ("lang", &lang::name("uk"))]);
            assert!(says(&rt, &why));
            assert_eq!(says(&rt, &t("licence.why_stress")), commercial);
            if !commercial {
                click(&mut rt, "queue-pick-holos");
                let params = &rt.state.queue.get(6).unwrap().params;
                assert_eq!((&params["model"], &params["exact_stress"]), (&json!("omnivoice"), &json!(true)));
                assert_eq!(label(&rt, "queue-model-6"), tf("speak.model_chip", &[("model", &"HolosTTS")]));
            }
        }
    }

    fn off_and_label(rt: &Runtime<AppState>, key: &str) -> (bool, String) {
        let e = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap();
        (!e.focusable, e.label.unwrap())
    }

    #[test]
    fn a_finished_item_is_made_again_with_the_model_picked_in_its_menu() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_mixed);
        assert_eq!(keys(&rt, "queue-again-"), ["1"]);
        assert_eq!(off_and_label(&rt, "queue-again-1"), (false, t("queue.make_again")));
        let was = rt.state.queue.items.clone();
        for (at, model) in ["omnivoice", "zonos"].into_iter().enumerate() {
            click(&mut rt, "queue-again-1");
            click(&mut rt, &format!("queue-pick-{model}"));
            let items = &rt.state.queue.items;
            assert_eq!((items.len(), &items[..6]), (7 + at, &was[..]));
            let new = items.last().unwrap();
            assert_eq!((new.status, &new.params["model"], &new.text), (Status::Waiting, &json!(model), &was[0].text));
            assert_eq!((&new.made_by, &new.path, new.starts), (&None, &None, 0));
            assert_eq!(keys(&rt, "queue-pick-").len(), 0);
        }
    }

    #[test]
    fn an_item_that_cannot_be_made_again_says_why() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let gone: fn(&mut AppState) = |s| s.shell.voices.remove(0).name.clear();
        let personal: fn(&mut AppState) = |s| {
            licence::demo(s, true, true);
            s.shell.voices[0].not_commercial = true;
        };
        for (cause, why) in [(gone, t("queue.voice_gone")), (personal, t("licence.why_voice"))] {
            let mut rt = drawn(|s| {
                scene_mixed(s);
                cause(s);
            });
            assert_eq!(off_and_label(&rt, "queue-again-1"), (true, why));
            let _ = rt.try_click("queue-again-1");
            rt.frame(0.1);
            assert_eq!(keys(&rt, "queue-pick-").len(), 0);
        }
    }

    #[test]
    fn a_finished_item_is_exported_as_on_its_results_card() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let made = Made::new("view-export.wav");
        let mut rt = mixed(&made.0);
        rt.state.queue.items[0].path = Some(made.0.clone());
        assert_eq!((keys(&rt, "queue-export-"), keys(&rt, "queue-reveal-")), (vec!["1".into()], vec!["1".into()]));
        assert_eq!(label(&rt, "queue-reveal-1"), t("speak.show_in_folder"));
        click(&mut rt, "queue-export-1");
        let menu = rt.state.formats.menu.as_ref().unwrap();
        assert_eq!((menu.anchor.as_str(), &menu.src, &menu.audio), ("queue-export-1", &made.0, &made.0));
        assert_eq!((menu.duration_s, keys(&rt, "export-menu").len()), (151.0, 2));
        let personal = drawn(scene_both_modes);
        assert!(off_and_label(&personal, "queue-export-100").0, "greyed as in Results");
        assert!(!off_and_label(&personal, "queue-export-1").0);
    }

    #[test]
    fn export_and_show_in_folder_remove_an_item_whose_file_is_gone() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for key in ["queue-export-1", "queue-reveal-1"] {
            let mut rt = mixed(Path::new("/nowhere/a.wav"));
            rt.state.queue.items[0].path = Some("/nowhere/a.mp3".into());
            click(&mut rt, key);
            assert!(rt.state.queue.get(1).is_none() && rt.state.formats.menu.is_none(), "{key}");
            assert!(says(&rt, &t("history.file_deleted")));
        }
    }

    #[test]
    fn a_click_on_the_text_shows_it_whole_and_the_next_click_hides_it() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_mixed(s);
            s.queue.items[4].text = "A long text.\n\n".repeat(400);
        });
        let whole = |rt: &Runtime<AppState>, id| says(rt, &rt.state.queue.get(id).unwrap().text);
        assert_eq!((whole(&rt, 4), whole(&rt, 5)), (false, false));
        click(&mut rt, "queue-text-4");
        assert_eq!((whole(&rt, 4), whole(&rt, 5)), (true, false));
        click(&mut rt, "queue-text-5");
        assert_eq!((whole(&rt, 4), whole(&rt, 5)), (false, true), "one row at a time");
        let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("queue-item-5")).unwrap();
        assert!((200.0..300.0).contains(&row.rect[3]), "{:?}", row.rect);
        click(&mut rt, "queue-model-5");
        click(&mut rt, "queue-pick-dots");
        assert!(whole(&rt, 5), "a button does not close it");
        click(&mut rt, "queue-text-5");
        assert!(!whole(&rt, 5));
    }

    #[test]
    fn a_waiting_item_that_is_not_the_first_can_be_made_next() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_mixed);
        assert_eq!(keys(&rt, "queue-next-"), ["6"]);
        assert_eq!(label(&rt, "queue-next-6"), t("queue.make_next"));
        click(&mut rt, "queue-next-6");
        assert_eq!(keys(&rt, "queue-item-"), ["4", "6", "5", "3", "2", "1"]);
        assert_eq!(keys(&rt, "queue-next-"), ["5"]);
    }

    #[test]
    fn every_row_has_the_button_for_speak() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_mixed);
        assert_eq!(keys(&rt, "queue-speak-"), ["4", "5", "6", "3", "2", "1"]);
        assert_eq!(label(&rt, "queue-speak-1"), t("queue.open_in_speak"));
    }

    #[test]
    fn the_button_of_a_row_opens_its_text_and_settings_in_speak() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_mixed(s);
            s.speak.model = "zonos".into();
            s.queue.items[1].params = json!({ "model": "voxcpm", "speed": 1.2, "quality": "fast" });
        });
        let was = rt.state.queue.items.clone();
        click(&mut rt, "queue-speak-2");
        let s = &rt.state;
        assert_eq!((s.screen, s.speak.text.text.as_str()), (Screen::Speak, "A text that could not be made."));
        assert_eq!((s.speak.model.as_str(), speak::language(s).as_str()), ("voxcpm", "pl"));
        assert_eq!((s.speak.speed, s.speak.quality), (1.2, crate::engine::protocol::Quality::Fast));
        assert_eq!(s.queue.items, was);
        assert!(keys(&rt, "queue-item-").is_empty() && !keys(&rt, "speak-model-chip").is_empty(), "Speak shows");
    }

    #[test]
    fn a_text_opened_in_speak_takes_the_question_about_clearing_away() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_clear_confirm);
        assert_eq!(keys(&rt, "queue-clear-yes").len(), 1);
        click(&mut rt, "queue-speak-5");
        shell::set_screen(&mut rt.state, Screen::Queue);
        rt.invalidate();
        rt.frame(0.1);
        assert_eq!((keys(&rt, "queue-item-").len(), keys(&rt, "queue-clear-yes").len()), (6, 0));
    }

    #[test]
    fn a_waiting_item_says_why_it_went_back_until_its_model_changes() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_put_back);
        let line = ["Sage", &lang::name("en"), NO_MEMORY].join(" · ");
        assert!(says(&rt, &line));
        click(&mut rt, "queue-model-5");
        click(&mut rt, "queue-pick-dots");
        assert!(rt.state.queue.get(5).unwrap().error.is_none() && !says(&rt, &line));
    }

    /// The first of two texts for one model did not fit in memory while it was made.
    fn out_of_memory(paused_by_user: bool) -> Runtime<AppState> {
        drawn(|s| {
            scene_empty(s);
            s.shell.asked = Some(Vec::new());
            demo_waiting(s);
            s.queue.items[1].params["model"] = json!("zonos");
            assert!(queue::pump(s));
            speak::on_engine(s, &EngineMsg::Response { id: 1, result: Ok(json!({ "job": "job-1" })) });
            s.queue.set_paused(paused_by_user);
            let data = json!({ "code": "no_memory", "message": NO_MEMORY });
            speak::on_engine(
                s,
                &EngineMsg::Event(Event { event: "tts.error".into(), job: Some("job-1".into()), data }),
            );
        })
    }

    #[test]
    fn a_text_that_did_not_fit_in_memory_says_so_in_its_row_whoever_paused_the_queue() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for by_user in [false, true] {
            let mut rt = out_of_memory(by_user);
            assert_eq!(rt.state.queue.paused_why().is_none(), by_user);
            let line = |why: &str| ["Sage", &lang::name("en"), why].join(" · ");
            assert!(says(&rt, &line(NO_MEMORY)), "{by_user}");
            crate::i18n::set_for_thread(Lang::Uk);
            shell::language_changed(&mut rt.state);
            rt.invalidate();
            rt.frame(0.1);
            let said = says(&rt, &line(&t("errors.no_memory")));
            crate::i18n::set_for_thread(Lang::En);
            assert!(said, "{by_user}: in the language the app has now");
        }
    }

    #[test]
    fn changing_the_model_of_the_text_the_queue_paused_at_lets_the_queue_go_on() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for by_user in [false, true] {
            let mut rt = out_of_memory(by_user);
            let mut pick_dots = |id: u64| {
                click(&mut rt, &format!("queue-model-{id}"));
                click(&mut rt, "queue-pick-dots");
                (rt.state.queue.paused, rt.state.queue.get(1).unwrap().error.is_some())
            };
            assert_eq!(pick_dots(2), (true, true), "another text's model");
            assert_eq!(pick_dots(1), (by_user, false));
            assert_eq!(queue::pump(&mut rt.state), !by_user);
            if !by_user {
                assert_eq!(rt.state.queue.running(), Some(1));
                let asked = rt.state.shell.asked.as_ref().unwrap();
                assert_eq!((asked.len(), &asked[1].1["model"]), (2, &json!("dots")));
            }
        }
    }

    #[test]
    fn the_smallest_window_shows_the_header_and_a_row_of_each_kind() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_whole);
        rt.set_viewport((1040.0, 620.0), 1.0);
        rt.frame(0.1);
        let all = rt.elements();
        let rect = |key: &str| all.iter().find(|e| e.key.as_deref() == Some(key)).expect(key).rect;
        let list = rect("queue-list");
        for key in ["queue-next-6", "queue-model-6", "queue-retry-2", "queue-export-1", "queue-item-1"] {
            assert!(rect(key)[1] + rect(key)[3] <= list[1] + list[3], "{key}");
        }
        assert_eq!((keys(&rt, "queue-try-failed").len(), keys(&rt, "queue-whole").len()), (1, 1));
        assert!(left_in(&rt).unwrap().starts_with("2 waiting · about "));
    }

    #[test]
    fn the_headers_time_follows_the_model_picked_for_a_waiting_text() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        // 260 words are 100 s of speech.
        let mut rt = drawn(|s| {
            scene_empty(s);
            let id = demo(s, &"word ".repeat(260), "Sage", "en", "zonos");
            s.queue.change(id, |i| i.preset = "speak zonos Best me+rvc en 1".into());
            book::note_speed(s, "speak zonos Best me+rvc en 1".into(), 1.2);
            book::note_speed(s, "speak dots Best me+rvc en 1".into(), 6.0);
        });
        assert_eq!(left_in(&rt).as_deref(), Some("1 waiting · about 2\u{a0}min left"));
        for (model, said) in [
            ("dots", "1 waiting · about 10\u{a0}min left"),
            ("chatterbox", "1 waiting"),
            ("zonos", "1 waiting · about 2\u{a0}min left"),
        ] {
            click(&mut rt, "queue-model-1");
            click(&mut rt, &format!("queue-pick-{model}"));
            assert_eq!(left_in(&rt).as_deref(), Some(said), "{model}");
        }
    }

    #[test]
    fn the_menu_closes_when_the_item_starts() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_paused);
        click(&mut rt, "queue-model-1");
        assert!(!keys(&rt, "queue-pick-").is_empty());
        rt.state.queue.started(1);
        rt.state.queue.failed(1, "no".into());
        assert!(rt.state.queue.menu.is_none());
    }

    #[test]
    fn without_a_choice_of_models_only_a_removed_model_has_a_button() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_mixed(s);
            s.shell.speech_models.truncate(1);
        });
        let mut there = keys(&rt, "queue-model-");
        there.retain(|key| !key.ends_with("-name"));
        assert_eq!(there, ["5", "6", "2"], "HolosTTS is a choice in Ukrainian");
        assert!(says(&rt, &["Sage", &t("speak.model_auto"), &t("queue.stopped")].join(" · ")));
        let chip = |model: String| tf("speak.model_chip", &[("model", &model)]);
        assert_eq!(label(&rt, "queue-model-5"), chip("ZONOS3-Mini".into()));
        assert_eq!(label(&rt, "queue-model-2"), chip("VoxCPM2".into()));
        click(&mut rt, "queue-model-5");
        assert_eq!(keys(&rt, "queue-pick-"), ["auto", "omnivoice"]);
        click(&mut rt, "queue-pick-omnivoice");
        assert_eq!(rt.state.queue.get(5).unwrap().params["model"], "omnivoice");
        assert!(!keys(&rt, "queue-model-").contains(&"5".to_owned()), "an installed model is plain text");
        assert!(says(&rt, &["Sage", "OmniVoice", &lang::name("en")].join(" · ")));
    }

    #[test]
    fn a_model_is_not_called_removed_before_the_engine_names_its_models() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(|s| {
            scene_mixed(s);
            s.shell.speech_models.clear();
        });
        assert!(!keys(&rt, "queue-model-").contains(&"5".to_owned()));
        assert!(says(&rt, &["Sage", "ZONOS3-Mini", &lang::name("en")].join(" · ")));
    }

    #[test]
    fn an_item_whose_voice_is_gone_says_so_and_keeps_its_model() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_mixed(s);
            s.queue.items.iter_mut().for_each(|i| i.voice_id = "gone".into());
        });
        let was = rt.state.queue.items.clone();
        for id in [5, 6, 3, 2] {
            let key = format!("queue-model-{id}");
            let help = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(&key)).expect(&key).help;
            assert_eq!(help, Some(t("queue.voice_gone")), "{key}");
            click(&mut rt, &key);
            assert_eq!(keys(&rt, "queue-pick-").len(), 0, "{key}");
        }
        assert_eq!(rt.state.queue.items, was);
    }

    #[test]
    fn a_row_names_holostts_in_commercial_mode_too_until_another_model_is_picked() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let chip = |model| tf("speak.model_chip", &[("model", &model)]);
        for model in ["auto", "omnivoice"] {
            let params = json!({ "model": model, "exact_stress": true });
            let mut rt = drawn(|s| {
                scene_mixed(s);
                s.queue.items[5].params = params.clone();
                licence::demo(s, true, true);
            });
            assert_eq!(label(&rt, "queue-model-6"), chip("HolosTTS".to_owned()), "{model}");
            click(&mut rt, "queue-model-6");
            click(&mut rt, "queue-pick-holos");
            assert_eq!(rt.state.queue.get(6).unwrap().params, params, "{model}: it cannot be picked");
            click(&mut rt, "queue-pick-auto");
            let picked = rt.state.queue.get(6).unwrap().params.clone();
            assert_eq!((&picked["model"], &picked["exact_stress"]), (&json!("auto"), &json!(false)), "{model}");
            assert_eq!(label(&rt, "queue-model-6"), chip(t("speak.model_auto")), "{model}");
        }
    }

    fn says(rt: &Runtime<AppState>, line: &str) -> bool {
        rt.elements().iter().any(|e| e.text.as_deref() == Some(line))
    }

    #[test]
    fn the_running_item_shows_its_part_and_the_bar() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_mixed);
        assert!(says(&rt, &tf("queue.part", &[("k", &12), ("total", &47)])));
        assert_eq!((keys(&rt, "queue-part").len(), keys(&rt, "bar").len()), (1, 1));
        let other_job = drawn(|s| {
            scene_mixed(s);
            speak::demo_part(s, 0, 12, 47);
        });
        assert_eq!(keys(&other_job, "queue-part").len(), 0);
    }

    #[test]
    fn a_waiting_queue_says_what_it_waits_for_unless_it_is_paused() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let waits = |scene: fn(&mut AppState)| {
            let rt = drawn(scene);
            says(&rt, &tf("queue.waits_for", &[("why", &t("modules.busy_training"))]))
        };
        let paused: fn(&mut AppState) = |s| {
            scene_waits(s);
            s.queue.set_paused(true);
        };
        assert_eq!([waits(scene_waits), waits(scene_mixed), waits(paused)], [true, false, false]);
        assert!(says(&drawn(paused), &t("queue.paused_note")));
    }

    #[test]
    fn a_pause_for_memory_says_why_in_the_queue_and_in_speak_until_it_is_resumed() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_paused_memory);
        let line = tf("queue.paused_why", &[("why", &rt.state.queue.paused_why().unwrap())]);
        assert!(says(&rt, &line) && !says(&rt, &t("queue.paused_note")));
        assert!(says(&drawn(speak::scene_paused_memory), &line));
        click(&mut rt, "queue-pause");
        assert!(!rt.state.queue.paused && !says(&rt, &line));

        let by_the_user = drawn(speak::scene_idle_queue);
        assert_eq!(keys(&by_the_user, "speak-queue-paused").len(), 0);
    }

    #[test]
    fn all_failed_items_are_tried_again_by_one_button() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_failed);
        assert_eq!(keys(&rt, "queue-try-failed").len(), 1);
        click(&mut rt, "queue-try-failed");
        let items: Vec<_> = rt.state.queue.items.iter().map(|i| (i.id, i.status, i.starts)).collect();
        assert_eq!(items, [(2, Status::Stopped, 1), (1, Status::Waiting, 0), (3, Status::Waiting, 0)]);
        assert_eq!(keys(&rt, "queue-try-failed").len(), 0, "a stopped item alone does not show it");
    }

    fn left_in(rt: &Runtime<AppState>) -> Option<String> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some("queue-left")).and_then(|e| e.text)
    }

    /// What the header says of the queue made by `scene`.
    fn summary(scene: impl FnOnce(&mut AppState)) -> Option<String> {
        left_in(&drawn(scene))
    }

    #[test]
    fn the_header_says_how_many_wait_and_how_long_they_take() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        // 260 words are 100 s of speech: 50 s, 100 s at half the speed, and 25 s to make.
        let queue = |s: &mut AppState| {
            scene_empty(s);
            for (preset, speed) in [("speak zonos Best me en 1", 1.0), ("speak voxcpm Best me en 1", 0.5)] {
                let id = demo(s, &"word ".repeat(260), "Sage", "en", "auto");
                let item = s.queue.items.iter_mut().find(|i| i.id == id).unwrap();
                (item.preset, item.params) = (preset.into(), json!({ "speed": speed }));
            }
            book::note_speed(s, "speak zonos Best me en 1".into(), 0.5);
        };
        let left = |n: usize, time: &str| Some(format!("{n} waiting · about {time} left"));
        assert_eq!(summary(queue).as_deref(), Some("2 waiting"), "one model was never timed");
        let timed = |s: &mut AppState| {
            queue(s);
            book::note_speed(s, "speak voxcpm Best me en 1".into(), 0.25);
        };
        assert_eq!(summary(timed), left(2, "2\u{a0}min"));
        let making = |k: usize| {
            move |s: &mut AppState| {
                timed(s);
                s.queue.started(1);
                speak::demo_part(s, 1, k, 5);
            }
        };
        assert_eq!(summary(making(2)), left(1, "2\u{a0}min"));
        assert_eq!(summary(making(5)), left(1, "1\u{a0}min"), "a part arrived");
        assert_eq!(summary(scene_failed), None, "nothing waits");
    }

    #[test]
    fn the_header_counts_text_without_spaces_by_its_characters() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        // Each text is 600 s of speech, or 300 s at double the speed.
        for (text, speed, time) in [
            ("今日は".repeat(1000), 1.0, "10"),
            ("你好".repeat(1500), 2.0, "5"),
            ("word ".repeat(1560), 1.0, "10"),
            ("слово ".repeat(1560), 2.0, "5"),
        ] {
            let said = summary(|s| {
                scene_empty(s);
                let id = demo(s, &text, "Sage", "en", "auto");
                let item = s.queue.items.iter_mut().find(|i| i.id == id).unwrap();
                (item.preset, item.params) = ("speak zonos Best me en 1".into(), json!({ "speed": speed }));
                book::note_speed(s, "speak zonos Best me en 1".into(), 1.0);
            });
            assert_eq!(said, Some(format!("1 waiting · about {time}\u{a0}min left")), "{:.12}", text);
        }
    }

    #[test]
    fn the_header_gives_the_same_guess_as_speak_before_the_first_measurement() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        assert_eq!(summary(scene_left).as_deref(), Some("2 waiting · about 5\u{a0}min – 10\u{a0}min left"));
    }

    #[test]
    fn removing_the_item_that_did_not_fit_ends_the_pause() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_paused_memory);
        click(&mut rt, "queue-remove-1");
        assert_eq!((rt.state.queue.paused, keys(&rt, "queue-paused").len()), (false, 0));
        assert_eq!(rt.state.queue.first_waiting(), Some(2));
    }

    #[test]
    fn a_result_for_personal_use_only_says_so_in_commercial_mode() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_both_modes);
        assert_eq!(keys(&rt, "queue-item-"), ["100", "1"]);
        assert_eq!(keys(&rt, "queue-personal"), ["100"]);
        assert!(says(&rt, &t("licence.personal_only")));
        let personal = drawn(|s| {
            scene_both_modes(s);
            licence::demo(s, true, false);
        });
        assert_eq!(keys(&personal, "queue-personal").len(), 0);
    }

    /// The mixed scene with nothing in the player and `made` as the finished item's file.
    fn mixed(made: &Path) -> Runtime<AppState> {
        drawn(|s| {
            scene_mixed(s);
            playbar::stop(s);
            s.playbar.opened = Some(Vec::new());
            s.queue.items[0].play = Some(made.to_path_buf());
        })
    }

    fn label(rt: &Runtime<AppState>, key: &str) -> String {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label).unwrap()
    }

    fn loaded(rt: &Runtime<AppState>) -> Option<(u64, bool, playbar::Status)> {
        rt.state.playbar.now.as_ref().and_then(|n| Some((n.item?, n.live, n.status)))
    }

    /// The rows with the accent border, once it has faded in.
    fn accented(rt: &mut Runtime<AppState>) -> Vec<String> {
        for _ in 0..20 {
            rt.frame(0.1);
        }
        let accent = Some(Palette::new().accent);
        let rows = rt.elements().into_iter().filter(|e| e.border_color == accent);
        rows.filter_map(|e| e.key?.strip_prefix("queue-item-").map(str::to_owned)).collect()
    }

    #[test]
    fn play_on_a_made_item_loads_it_and_then_pauses_it() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let made = Made::new("view-done.wav");
        let mut rt = mixed(&made.0);
        assert_eq!((label(&rt, "queue-play-1"), accented(&mut rt)), (t("speak.play"), vec![]));
        click(&mut rt, "queue-play-1");
        assert_eq!(loaded(&rt), Some((1, false, playbar::Status::Playing)));
        assert_eq!((label(&rt, "queue-play-1"), label(&rt, "queue-play-4")), (t("speak.pause"), t("speak.play")));
        assert_eq!(accented(&mut rt), ["1"]);
        click(&mut rt, "queue-play-1");
        assert_eq!(loaded(&rt), Some((1, false, playbar::Status::Paused)));
        assert_eq!((label(&rt, "queue-play-1"), accented(&mut rt)), (t("speak.play"), vec!["1".to_owned()]));
    }

    #[test]
    fn play_on_the_running_item_plays_it_live() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let made = Made::new("view-live.wav");
        let mut rt = mixed(&made.0);
        click(&mut rt, "queue-play-1");
        speak::making(&mut rt.state, 4, &["a0".into()]);
        click(&mut rt, "queue-play-4");
        assert_eq!(loaded(&rt), Some((4, true, playbar::Status::Playing)));
        assert_eq!((label(&rt, "queue-play-4"), accented(&mut rt)), (t("speak.pause"), vec!["4".to_owned()]));
    }

    #[test]
    fn every_autoplay_control_starts_and_stops_the_playlist() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let settings: fn(&mut AppState) = |s| {
            s.screen = Screen::Voices;
            s.settings.open = true;
            s.settings.fold = Some(settings::Section::General);
        };
        let places: [fn(&mut AppState); 3] = [settings, |s| s.screen = Screen::Speak, |s| s.screen = Screen::Queue];
        for (n, place) in places.into_iter().enumerate() {
            let mut rt = drawn(|s| {
                scene_mixed(s);
                playbar::stop(s);
                s.playbar.opened = Some(Vec::new());
                (s.playbar.listening, s.settings.autoplay, s.queue.cursor) = (false, false, Some(3));
                speak::making(s, 4, &["a0".into()]);
                place(s);
            });
            click(&mut rt, "autoplay");
            assert!(rt.state.settings.autoplay && listen::follows(&rt.state), "{n}");
            assert_eq!(loaded(&rt), Some((4, true, playbar::Status::Playing)), "{n}");
            (listen::ASKED[0].ask)(&mut rt.state);
            click(&mut rt, "autoplay");
            assert!(!rt.state.settings.autoplay && rt.state.queue.play_req.is_none(), "{n}");
        }
    }

    #[test]
    fn what_a_failed_try_left_in_the_player_is_not_the_item() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(|s| {
            scene_mixed(s);
            s.playbar.now.as_mut().unwrap().item = Some(4);
        });
        assert_eq!((label(&rt, "queue-play-4"), accented(&mut rt)), (t("speak.play"), vec![]));
    }

    #[test]
    fn play_on_an_item_without_its_file_removes_it_and_says_so() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = mixed(Path::new("/nowhere/a.wav"));
        rt.state.queue.items[0].path = Some("/nowhere/a.mp3".into());
        click(&mut rt, "queue-play-1");
        assert!(rt.state.queue.get(1).is_none());
        assert_eq!(loaded(&rt), Some((4, true, playbar::Status::Playing)), "the playlist goes on");
        assert!(says(&rt, &t("history.file_deleted")));
    }

    #[test]
    fn the_running_item_has_a_play_button_once_it_has_sound() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        for (parts, buttons) in [(vec![], vec!["1"]), (vec!["a0".into()], vec!["4", "1"])] {
            for autoplay in [true, false] {
                let rt = drawn(|s| {
                    scene_mixed(s);
                    speak::making(s, 4, &parts);
                    s.settings.autoplay = autoplay;
                });
                assert_eq!(keys(&rt, "queue-play-"), buttons);
            }
        }
    }

    #[test]
    fn a_book_has_the_buttons_of_its_status() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let rt = drawn(scene_books);
        assert_eq!(keys(&rt, "queue-item-"), ["5", "4", "6", "7", "8", "3", "2", "1"]);
        assert_eq!(keys(&rt, "queue-book-pause-"), ["5"]);
        assert_eq!(keys(&rt, "queue-book-resume-"), ["4"]);
        assert_eq!(keys(&rt, "queue-book-cancel-"), ["5", "4"]);
        assert_eq!(keys(&rt, "queue-book-open-"), ["5", "4", "8", "3", "2", "1"]);
        assert_eq!(keys(&rt, "queue-retry-"), ["3", "2"]);
        assert_eq!(keys(&rt, "queue-remove-"), ["6", "7", "8", "3", "2", "1"]);
        assert_eq!(keys(&rt, "queue-speak-"), ["6", "7"]);
        assert_eq!(keys(&rt, "queue-play-"), Vec::<String>::new());
        assert_eq!(keys(&rt, "queue-model-"), ["7", "7-name"], "a book's model is not changed here");
        let all = rt.elements();
        let said = |id: u64| {
            let key = format!("queue-book-{id}");
            all.iter().find(|e| e.key.as_deref() == Some(&key)).and_then(|e| e.text.clone()).unwrap()
        };
        let read = book::turn::state(&rt.state, rt.state.queue.get(5).unwrap());
        assert!(read.0.starts_with("Chapter 4 of 9 · "), "{}", read.0);
        assert!(said(5).starts_with(&format!("{} · {}", read.0, read.1.unwrap())), "{}", said(5));
        assert!(said(4).starts_with(&t("book.status_paused")), "{}", said(4));
        assert!(said(3).starts_with(&t("book.status_cancelled")), "{}", said(3));
        assert_eq!(said(2), "There is not enough free space on the disk to go on with this book.");
    }

    #[test]
    fn a_books_buttons_pause_cancel_resume_and_open_it() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let asked = |rt: &Runtime<AppState>| rt.state.shell.asked.clone().unwrap().pop();
        let scene = |s: &mut AppState| {
            scene_books(s);
            s.shell.asked = Some(Vec::new());
        };
        for (key, method, id) in [
            ("queue-book-pause-5", "book.pause", "under-the-old-lime-tree-20261113-101500"),
            ("queue-book-cancel-5", "book.cancel", "under-the-old-lime-tree-20261113-101500"),
            ("queue-book-cancel-4", "book.cancel", "eighty-days"),
        ] {
            let mut rt = drawn(scene);
            click(&mut rt, key);
            assert_eq!(asked(&rt), Some((method.to_owned(), json!({ "id": id }))));
        }
        let mut rt = drawn(scene);
        click(&mut rt, "queue-book-resume-4");
        assert_eq!(rt.state.queue.first_waiting(), Some(4));
        click(&mut rt, "queue-book-open-5");
        assert!(rt.state.screen == Screen::Speak && rt.state.book.shown);
    }

    #[test]
    fn a_book_of_the_other_mode_says_why_it_does_not_go_on() {
        let _heavy = CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut rt = drawn(scene_books_commercial);
        click(&mut rt, "queue-book-resume-4");
        assert_eq!(rt.state.queue.get(4).unwrap().status, Status::Paused);
        let why = t("licence.why_made");
        assert!(rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|said| said.ends_with(&why))));
        rt.state.shell.asked = Some(Vec::new());
        click(&mut rt, "queue-remove-4");
        assert!(rt.state.queue.get(4).is_none());
        assert!(rt.state.book.recent.iter().any(|b| b.id == "eighty-days"), "it stays in Your books");
        assert_eq!(rt.state.shell.asked, Some(Vec::new()));
    }
}
