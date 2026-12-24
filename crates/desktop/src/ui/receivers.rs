use super::components::{Button, Tone, badge, glass_card, icon_button, icon_el, icons, switch};
use super::licence;
use super::shell::{self, EngineStatus};
use super::theme::{Palette, radius, ty};
use super::voices::kit;
use crate::engine::EngineMsg;
use crate::engine::protocol::{self, EngineEvent, OtherCard, Receiver, ReceiverModel, Receivers};
use crate::i18n::{Said, t, tf, tn};
use crate::state::AppState;
use rune::{Align, El, TextEdit, TextStyle, col, el, row, text};
use std::collections::{BTreeSet, HashMap};

const CARD: &str = "mimvox-card://";

#[derive(Default)]
pub struct ReceiversState {
    list: Receivers,
    list_req: Option<u64>,
    /// The request and the line it adds.
    add_req: Option<(u64, String)>,
    change_req: Option<u64>,
    address: TextEdit,
    /// Said until the line it is about changes.
    error: Option<(String, Said)>,
    /// The window is too low for the large picture.
    pub(super) short: std::cell::Cell<bool>,
    confirm_remove: Option<String>,
    /// The other computers that have worked on what is being made now.
    helping: BTreeSet<String>,
    /// The other computers and cards that have made a part of what is being made now.
    helped_by: BTreeSet<String>,
    /// The speed reached with help, by `book::preset`, and with whose.
    rates: HashMap<String, (BTreeSet<String>, f32)>,
}

fn is_card(r: &Receiver) -> bool {
    r.address.starts_with(CARD)
}

fn others(s: &AppState) -> impl Iterator<Item = &Receiver> {
    s.receivers.list.receivers.iter().filter(|r| !is_card(r))
}

/// The engine refuses other computers without it, see `receivers.py`. A second card needs none.
fn licensed(s: &AppState) -> bool {
    !licence::makes_personal(s)
}

pub fn offered(s: &AppState) -> bool {
    cfg!(feature = "receivers") && !super::receiver::on(s)
}

/// What is wrong with a pasted line.
#[cfg(feature = "receivers")]
fn wrong(line: &str, code_is_enough: bool) -> Option<Said> {
    use mimvox_receivers::address::{self, Address, AddressError};
    let alone = !line.contains("://");
    match address::parse(line) {
        Ok(Address::Net { .. }) => None,
        Ok(Address::Code(_)) if code_is_enough => None,
        Err(AddressError::BadCode) if alone && code_is_enough => Some(Said::key("receivers.bad_code_alone")),
        Err(AddressError::NotAnAddress) if code_is_enough => Some(Said::key("receivers.not_code_or_address")),
        Ok(_) | Err(AddressError::NotAnAddress) => Some(Said::key("receivers.not_address")),
        Err(AddressError::BadCode) if alone => Some(Said::key("receivers.not_address")),
        Err(AddressError::NoCode) => Some(Said::key("receivers.no_code")),
        Err(AddressError::BadCode) => Some(Said::key("receivers.bad_code")),
    }
}

#[cfg(not(feature = "receivers"))]
fn wrong(_: &str, _: bool) -> Option<Said> {
    None
}

fn making(s: &AppState) -> bool {
    s.speak.is_generating() || s.book.running() || s.redub.busy()
}

/// "3 computers", while others work on what is being made too.
pub fn computers(s: &AppState) -> Option<String> {
    let n = s.receivers.helping.len() as u64;
    (n > 0).then(|| tn("receivers.computers", n + 1, &[]))
}

/// `time`, with the number of computers before it.
pub fn beside(s: &AppState, time: String) -> String {
    computers(s).into_iter().chain([time]).collect::<Vec<_>>().join(" · ")
}

/// Whether others helped, so that `rtf` is not the speed of this computer alone.
pub fn note_speed(s: &mut AppState, preset: &str, rtf: f32) -> bool {
    let by = &s.receivers.helped_by;
    if by.is_empty() {
        return false;
    }
    s.receivers.rates.insert(preset.to_owned(), (by.clone(), rtf));
    true
}

/// The speed with help, while those that helped are there.
pub fn rate(s: &AppState, preset: &str) -> Option<f32> {
    let (by, rtf) = s.receivers.rates.get(preset)?;
    let there = |id: &String| s.receivers.list.receivers.iter().any(|r| r.id == *id && r.on && r.connected);
    by.iter().all(there).then_some(*rtf)
}

/// Something new is being made: nobody has helped with it yet.
pub fn begin(s: &mut AppState) {
    s.receivers.helping.clear();
    s.receivers.helped_by.clear();
}

fn ask(s: &mut AppState, (method, params): protocol::Request) -> Option<u64> {
    shell::request(s, method, params)
}

fn take(s: &mut AppState, list: Receivers) {
    let before = |id: &str| s.receivers.list.receivers.iter().find(|b| b.id == id).map_or(0, |b| b.blocks);
    let made: Vec<_> = list.receivers.iter().filter(|r| r.blocks > before(&r.id)).collect();
    s.receivers.helped_by.extend(made.iter().map(|r| r.id.clone()));
    s.receivers.helping.extend(made.into_iter().filter(|r| !is_card(r)).map(|r| r.id.clone()));
    s.receivers.list = list;
    let asked = s.receivers.confirm_remove.take();
    s.receivers.confirm_remove = asked.filter(|id| others(s).any(|r| r.id == *id));
}

pub fn on_engine(s: &mut AppState, msg: &EngineMsg) {
    hear(s, msg);
    if making(s) {
        let there: BTreeSet<_> = others(s).filter(|r| r.on && r.connected).map(|r| r.id.clone()).collect();
        s.receivers.helping.retain(|id| there.contains(id));
    } else {
        begin(s);
    }
}

fn hear(s: &mut AppState, msg: &EngineMsg) {
    match msg {
        EngineMsg::Ready(_) if offered(s) => {
            s.receivers.list_req = ask(s, protocol::receivers_list());
        }
        EngineMsg::Event(e) if e.event == "receivers" => {
            if let EngineEvent::Receivers(list) = e.parse() {
                take(s, list);
            }
        }
        EngineMsg::Response { id, result } => {
            let r = &mut s.receivers;
            let listed = r.list_req.take_if(|req| req == id).is_some();
            let added = r.add_req.take_if(|(req, _)| req == id);
            let changed = r.change_req.take_if(|req| req == id).is_some();
            if !listed && added.is_none() && !changed {
                return;
            }
            match result.clone().and_then(protocol::parse_result::<Receivers>) {
                Ok(list) => {
                    if added.is_some_and(|(_, line)| line == s.receivers.address.text) {
                        let focused = std::mem::take(&mut s.receivers.address).focused;
                        s.receivers.address.focused = focused;
                    }
                    take(s, list);
                }
                Err(e) => {
                    eprintln!("mimvox: the list of other computers: {}", e.code);
                    if let Some((_, line)) = added {
                        let said = if e.reason_is("address") {
                            Said::key("receivers.not_address")
                        } else {
                            Said::key("receivers.add_failed")
                        };
                        s.receivers.error = Some((line, said));
                    } else if changed {
                        shell::toast(s, Tone::Danger, t("receivers.change_failed"));
                        s.receivers.list_req = ask(s, protocol::receivers_list());
                    }
                }
            }
        }
        EngineMsg::Exited { .. } => gone(s),
        _ => {}
    }
}

/// What is typed stays.
fn gone(s: &mut AppState) {
    let r = &mut s.receivers;
    *r = ReceiversState { address: std::mem::take(&mut r.address), error: r.error.take(), ..Default::default() };
}

pub fn reset(s: &mut AppState) {
    s.receivers.confirm_remove = None;
}

fn ready(s: &AppState) -> bool {
    matches!(s.shell.engine, EngineStatus::Ready { .. })
}

fn waits(s: &AppState) -> Option<String> {
    if super::setuprun::running(s) {
        return Some(t("modules.busy_setup"));
    }
    (!ready(s)).then(|| t("modules.busy_engine"))
}

fn add(s: &mut AppState) {
    let line = s.receivers.address.text.clone();
    if line.trim().is_empty() || !ready(s) || s.receivers.add_req.is_some() {
        return;
    }
    if let Some(said) = wrong(&line, super::receiver::code_is_enough(s)) {
        s.receivers.error = Some((line, said));
        return;
    }
    s.receivers.error = None;
    s.receivers.add_req = ask(s, protocol::receivers_add(line.trim())).map(|id| (id, line));
}

fn set_on(s: &mut AppState, id: &str, on: bool) {
    let Some(req) = ask(s, protocol::receivers_set(id, on)) else { return };
    s.receivers.change_req = Some(req);
    if let Some(r) = s.receivers.list.receivers.iter_mut().find(|r| r.id == id) {
        r.on = on;
    }
}

fn set_trained_voices(s: &mut AppState, id: &str, on: bool) {
    let Some(req) = ask(s, protocol::receivers_trained_voices(id, on)) else { return };
    s.receivers.change_req = Some(req);
    if let Some(r) = s.receivers.list.receivers.iter_mut().find(|r| r.id == id) {
        r.trained_voices = on;
    }
}

fn set_card_on(s: &mut AppState, address: &str, on: bool) {
    match s.receivers.list.receivers.iter().find(|r| r.address == address).map(|r| r.id.clone()) {
        Some(id) => set_on(s, &id, on),
        None => s.receivers.change_req = ask(s, protocol::receivers_add(address)),
    }
}

fn remove(s: &mut AppState, id: &str) {
    s.receivers.confirm_remove = None;
    s.receivers.change_req = ask(s, protocol::receivers_remove(id));
}

struct Look {
    tone: Tone,
    said: String,
    /// What to do about it.
    what: Option<String>,
}

fn look_of(s: &AppState, r: &Receiver) -> Look {
    let look =
        |tone, said: &str, what: Option<&str>| Look { tone, said: said.to_owned(), what: what.map(str::to_owned) };
    if !r.on {
        return look(Tone::Neutral, &t("receivers.off"), None);
    }
    if !licensed(s) && !is_card(r) {
        return look(Tone::Neutral, &t("receivers.not_used"), None);
    }
    if r.connected {
        return if r.busy {
            look(Tone::Accent, &t("receivers.working"), None)
        } else if shares_a_model(s, r) {
            look(Tone::Success, &t("receivers.connected"), None)
        } else {
            let models: Vec<&str> = s.shell.speech_models.iter().map(|m| m.name.as_str()).collect();
            let what = tf("receivers.no_model", &[("models", &models.join(", "))]);
            look(Tone::Warning, &t("receivers.connected"), Some(&what))
        };
    }
    match r.reason.as_deref() {
        None => look(Tone::Neutral, &t("receivers.connecting"), None),
        Some("closed") => {
            let what = tf("receivers.closed_what", &[("switch", &t("receiver.turn_on"))]);
            look(Tone::Warning, &t("receivers.closed"), Some(&what))
        }
        Some("firewall") => {
            let what = tf("receivers.firewall_what", &[("port", &port(r))]);
            look(Tone::Warning, &t("receivers.firewall"), Some(&what))
        }
        Some("silent") => {
            let what = tf("receivers.silent_what", &[("port", &port(r))]);
            look(Tone::Warning, &t("receivers.unreachable"), Some(&what))
        }
        Some("no_way") => {
            let what = tf("receivers.no_way_what", &[("port", &port(r))]);
            look(Tone::Warning, &t("receivers.no_way"), Some(&what))
        }
        Some("no_server") => look(Tone::Warning, &t("receivers.no_server"), Some(&t("receivers.no_server_what"))),
        Some("unreachable") if r.address.is_empty() => {
            look(Tone::Warning, &t("receivers.unreachable"), Some(&t("receivers.unreachable_code")))
        }
        Some("not_allowed") => {
            let mac = cfg!(target_os = "macos");
            let what = if mac { t("receivers.not_allowed_mac") } else { t("receivers.not_allowed_what") };
            look(Tone::Danger, &t("receivers.not_allowed"), Some(&what))
        }
        Some("refused") => look(Tone::Danger, &t("receivers.refused"), Some(&t("receivers.refused_what"))),
        Some("protocol") => look(Tone::Warning, &t("receivers.version"), Some(&t("receivers.version_what"))),
        Some("busy") => {
            let said = match r.by.as_deref().filter(|by| !by.is_empty()) {
                Some(by) => tf("receivers.in_use", &[("name", &by)]),
                None => t("receivers.in_use_other"),
            };
            look(Tone::Warning, &said, Some(&t("receivers.in_use_what")))
        }
        Some(_) => look(Tone::Warning, &t("receivers.unreachable"), Some(&t("receivers.unreachable_what"))),
    }
}

/// One known by its code has no address; its port is then the usual one.
fn port(r: &Receiver) -> &str {
    r.address.rsplit_once(':').map_or("7862", |(_, port)| port)
}

fn called(r: &Receiver) -> String {
    if r.name.is_empty() { t("receiver.other_computer") } else { r.name.clone() }
}

fn shares_a_model(s: &AppState, r: &Receiver) -> bool {
    let own = &s.shell.speech_models;
    own.is_empty() || r.models.iter().any(|m| m.status != "missing" && own.iter().any(|o| o.id == m.id))
}

fn device(r: &Receiver) -> Option<String> {
    match r.device.as_deref()? {
        "" => None,
        "cpu" => Some(t("receivers.no_card")),
        name => Some(name.to_owned()),
    }
}

fn made(r: &Receiver) -> Option<String> {
    (r.speech_s >= 1.0).then(|| tf("receivers.made", &[("len", &super::book::fmt_len(r.speech_s))]))
}

pub fn summary(s: &AppState) -> String {
    if !licensed(s) {
        let none = licence::number(s).is_none();
        return if none { t("receivers.needs_licence") } else { t("receivers.not_used") };
    }
    match others(s).count() {
        0 => t("receivers.none"),
        total => {
            let n = others(s).filter(|r| r.on && r.connected).count();
            tf("receivers.connected_of", &[("n", &n), ("total", &total)])
        }
    }
}

pub fn section(s: &AppState, p: Palette) -> El {
    let caption = |said: String| text(said).font(ty::CAPTION).color(p.text_dim).wrap();
    let body = col().key("receivers-section").w_full().gap(12.0).px(6.0).pb(6.0);
    let cards = || s.receivers.list.cards.iter().map(|card| card_row(s, p, card));
    if !licensed(s) {
        return body.child(offer(s, p)).children(others(s).map(|r| computer_row(s, p, r))).children(cards());
    }
    let empty = others(s).next().is_none();
    let error = s.receivers.error.as_ref().filter(|(line, _)| *line == s.receivers.address.text);
    let typed = !s.receivers.address.text.trim().is_empty();
    let address = col()
        .key("receivers-new")
        .w_full()
        .gap(8.0)
        .children(empty.then(|| {
            let switch = t("receiver.turn_on");
            caption(if super::receiver::code_is_enough(s) {
                tf("receivers.where_code", &[("switch", &switch)])
            } else {
                tf("receivers.where", &[("switch", &switch)])
            })
        }))
        .child(
            row()
                .key("receivers-new-line")
                .w_full()
                .gap(10.0)
                .center_y()
                .child(address_field(s, p, error.is_some()))
                .child(
                    Button::new(t("receivers.add"))
                        .key("receivers-add")
                        .disabled(!ready(s) || s.receivers.add_req.is_some() || !typed)
                        .on_press(add)
                        .build(p),
                ),
        )
        .children(error.map(|(_, said)| {
            text(said.get()).key("receivers-error").role("alert").font(ty::CAPTION).color(p.bad).wrap()
        }));
    body.child(caption(t("receivers.intro")))
        .children(waits(s).map(|why| kit::notice(&p, Tone::Neutral, &why).key("receivers-wait")))
        .child(address)
        .children(others(s).map(|r| computer_row(s, p, r)))
        .children(cards())
}

fn buys(s: &AppState) -> bool {
    licence::available(s) && licence::number(s).is_none()
}

/// What the commercial licence adds here, and the way to it. Shorter for somebody who has one.
fn offer(s: &AppState, p: Palette) -> El {
    if !buys(s) {
        let said = text(t("receivers.offer")).font(ty::BODY).color(p.text).wrap();
        return col().key("receivers-offer").w_full().gap(12.0).pb(4.0).child(said).children(licence::way(s, p));
    }
    let short = s.receivers.short.get();
    let (gap, title) = if short { (10.0, SHORT_TITLE) } else { (16.0, ty::DISPLAY) };
    let centred = |said: String, font, color| text(said).font(font).color(color).align(Align::Center).wrap();
    let point = |said: String| {
        row()
            .w_full()
            .gap(10.0)
            .items_start()
            .child(icon_el(&icons::CHECK, 16.0, p.ok).mt(1.5))
            .child(text(said).font(ty::BODY).color(p.text).wrap().grow(1.0).min_w(0.0))
    };
    let points = [t("receivers.offer_sooner"), t("receivers.offer_one"), t("receivers.offer_safe")].map(point);
    col()
        .key("receivers-offer")
        .w_full()
        .gap(gap)
        .pb(gap / 2.0)
        .items_center()
        .child(together(p, short))
        .child(
            col()
                .w_full()
                .gap(4.0)
                .items_center()
                .child(centred(t("receivers.offer_title"), title, p.text))
                .child(centred(t("receivers.offer"), ty::BODY, p.text_dim)),
        )
        .child(col().w_full().max_w(610.0).gap(if short { 4.0 } else { 8.0 }).children(points))
        .child(centred(t("licence.offer_text"), ty::BODY, p.text))
        .children(licence::way(s, p))
}

const SHORT_TITLE: TextStyle = TextStyle::new(17.0, 650.0).lh(22.0);

/// This computer between two that help it.
fn together(p: Palette, short: bool) -> El {
    const BARS: [f32; 9] = [6.0, 14.0, 22.0, 12.0, 28.0, 12.0, 22.0, 14.0, 6.0];
    let scale = if short { 0.65 } else { 1.0 };
    let side = 62.0 * scale;
    let tile = |glyph, name: String, this: bool| {
        let color = if this { p.accent } else { p.text_dim };
        let tile =
            glass_card(p).size(side, side).radius(18.0 * scale).center().child(icon_el(glyph, 28.0 * scale, color));
        let tile = if this { tile.border(1.0, p.accent.alpha(0.6)) } else { tile };
        let name = text(name).font(ty::CAPTION).color(if this { p.text } else { p.text_dim });
        col().w(130.0).gap(8.0 * scale).items_center().child(tile).child(name.align(Align::Center).wrap())
    };
    let wave = || {
        let bar = |h: &f32| el().size(3.0, h * scale).radius(1.5).fill(p.accent.alpha(0.75));
        row().h(side).gap(4.0).center().children(BARS.iter().map(bar))
    };
    let other = || tile(&icons::LAPTOP, t("receiver.other_computer"), false);
    row()
        .key("receivers-together")
        .a11y_hidden()
        .items_start()
        .child(other())
        .child(wave())
        .child(tile(&icons::COMPUTER, t("receiver.this_computer"), true))
        .child(wave())
        .child(other())
}

fn address_field(s: &AppState, p: Palette, wrong: bool) -> El {
    let edit = &s.receivers.address;
    let (name, hint) = if super::receiver::code_is_enough(s) {
        (t("receivers.code_or_address"), t("receivers.code_or_address"))
    } else {
        (t("receivers.address"), "mimvox://".into())
    };
    let rim = if wrong {
        p.bad.alpha(0.8)
    } else if edit.focused {
        p.accent.alpha(0.8)
    } else {
        p.well_rim
    };
    row()
        .key("receivers-address-well")
        .grow(1.0)
        .min_w(0.0)
        .h(36.0)
        .px(12.0)
        .center_y()
        .radius(radius::CONTROL)
        .fill(p.well)
        .border(1.0, rim)
        .child(
            rune::text_input(edit, ty::BODY)
                .key("receivers-address")
                .label(name)
                .single_line()
                .w_full()
                .color(p.text)
                .placeholder(hint, p.text_faint)
                .caret(p.accent, p.accent.alpha(0.35))
                .on_edit(|s: &mut AppState| &mut s.receivers.address)
                .on_submit(|s: &mut AppState, _| add(s)),
        )
}

fn framed(p: Palette, key: String) -> El {
    row()
        .key(key)
        .w_full()
        .gap(14.0)
        .center_y()
        .padding(12.0)
        .radius(radius::CONTROL)
        .fill(p.well)
        .border(1.0, p.well_rim)
}

fn computer_row(s: &AppState, p: Palette, r: &Receiver) -> El {
    let Look { tone, said, what } = look_of(s, r);
    let id = &r.id;
    let facts = [device(r), made(r)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let line = |said: String| text(said).font(ty::CAPTION).color(p.text_dim).wrap();
    let name = text(called(r)).key(format!("receiver-name-{id}")).font(ty::LABEL).color(p.text);
    let info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row().w_full().gap(8.0).center_y().child(name.min_w(0.0).shrink().truncate()).child(badge(p, &said, tone)),
        )
        .children((!facts.is_empty()).then(|| line(facts)))
        .children(what.map(line))
        .child(trained_voices(s, p, r))
        .children(converts_here(r).map(line));
    let mut actions = row().key(format!("receiver-actions-{id}")).gap(8.0).center_y().instant_changes();
    if s.receivers.confirm_remove.as_ref() == Some(id) {
        let gone = id.clone();
        actions = actions
            .child(text(t("receivers.remove_ask")).font(ty::CAPTION).color(p.text_dim))
            .child(
                Button::new(t("modules.keep"))
                    .key(format!("receiver-keep-{id}"))
                    .on_press(|s| s.receivers.confirm_remove = None)
                    .build(p),
            )
            .child(
                Button::new(t("modules.remove"))
                    .danger()
                    .icon(&icons::TRASH)
                    .key(format!("receiver-remove-yes-{id}"))
                    .on_press(move |s| remove(s, &gone))
                    .build(p),
            );
    } else {
        let (turned, asked, on) = (id.clone(), id.clone(), r.on);
        let label = tf("receivers.switch", &[("name", &called(r))]);
        let bin = tf("receivers.remove", &[("name", &called(r))]);
        actions = actions
            .child(switch(
                p,
                &format!("receiver-on-{id}"),
                &label,
                on && licensed(s),
                ready(s) && licensed(s),
                move |s| set_on(s, &turned, !on),
            ))
            .child(icon_button(p, &format!("receiver-remove-{id}"), &icons::TRASH, &bin, move |s| {
                s.receivers.confirm_remove = Some(asked.clone())
            }));
    }
    framed(p, format!("receiver-{id}")).child(info).child(actions)
}

/// Why the trained voices do not go there although they may.
fn converts_here(r: &Receiver) -> Option<String> {
    if !(r.on && r.connected && r.trained_voices) {
        return None;
    }
    match r.converting.as_deref()? {
        "missing" => Some(tf("receivers.trained_voices_missing", &[("part", &t("components.training.name"))])),
        "old" => Some(t("receivers.trained_voices_old")),
        _ => None,
    }
}

fn trained_voices(s: &AppState, p: Palette, r: &Receiver) -> El {
    let (id, on) = (r.id.clone(), r.trained_voices);
    let label = t("receivers.trained_voices");
    kit::checkbox_if(&p, on, ready(s) && licensed(s), &label, move |s| set_trained_voices(s, &id, !on))
        .key(format!("receiver-trained-{}", r.id))
        .gap(8.0)
        .mt(6.0)
        .items_center()
        .help(tf("receivers.trained_voices_help", &[("part", &t("components.training.name"))]))
}

fn card_row(s: &AppState, p: Palette, card: &OtherCard) -> El {
    let used = s.receivers.list.receivers.iter().find(|r| r.address == card.address);
    let on = used.is_some_and(|r| r.on);
    let state = used.filter(|r| r.on).map(|r| match r.reason {
        Some(_) if !r.connected => t("receivers.card_failed"),
        _ => look_of(s, r).said,
    });
    let facts = [Some(card.name.clone()).filter(|n| !n.is_empty()), state, used.and_then(made)];
    let facts = facts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let address = card.address.clone();
    let info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(t("receivers.card")).font(ty::LABEL).color(p.text))
        .child(text(facts).font(ty::CAPTION).color(p.text_dim).wrap());
    framed(p, address.clone()).child(info).child(switch(
        p,
        &format!("{address}-on"),
        &t("receivers.card"),
        on,
        ready(s),
        move |s| set_card_on(s, &address, !on),
    ))
}

fn demo(s: &mut AppState) {
    let other = |id: &str, name: &str, device: &str, speech_s: f32| Receiver {
        id: id.into(),
        address: format!("mimvox://{id}:7862"),
        name: name.into(),
        on: true,
        trained_voices: true,
        connected: true,
        device: Some(device.into()),
        models: vec![ReceiverModel { id: "omnivoice".into(), status: "ready".into() }],
        busy: true,
        speech_s,
        ..Default::default()
    };
    s.receivers.list.receivers = vec![
        other("192.168.1.31", "Study", "NVIDIA GeForce RTX 3060", 1484.0),
        other("192.168.1.32", "Workshop", "AMD Radeon RX 9070 XT", 2210.0),
    ];
}

fn scene_empty_code(s: &mut AppState) {
    scene_empty(s);
    super::receiver::demo_code(s);
}

fn scene_empty(s: &mut AppState) {
    super::settings::scene_receivers(s);
    licence::demo(s, true, true);
}

fn scene_two(s: &mut AppState) {
    scene_empty(s);
    demo(s);
    s.receivers.list.receivers[1].busy = false;
}

fn scene_trained_voices(s: &mut AppState) {
    scene_two(s);
    s.receivers.list.receivers[0].converting = Some("ready".into());
    s.receivers.list.receivers[1].converting = Some("missing".into());
}

fn scene_working(s: &mut AppState) {
    scene_empty(s);
    demo(s);
}

fn broken(s: &mut AppState, reason: &str) {
    scene_two(s);
    let r = &mut s.receivers.list.receivers[1];
    (r.connected, r.device, r.speech_s, r.reason) = (false, None, 0.0, Some(reason.into()));
}

fn scene_unreachable(s: &mut AppState) {
    broken(s, "unreachable");
}

fn scene_closed(s: &mut AppState) {
    broken(s, "closed");
}

fn scene_firewall(s: &mut AppState) {
    broken(s, "firewall");
}

fn scene_silent(s: &mut AppState) {
    broken(s, "silent");
}

fn scene_no_way(s: &mut AppState) {
    broken(s, "no_way");
}

fn scene_no_server(s: &mut AppState) {
    broken(s, "no_server");
}

/// Added by its code, and never reached yet.
fn scene_code(s: &mut AppState) {
    broken(s, "unreachable");
    super::receiver::demo_code(s);
    let r = &mut s.receivers.list.receivers[1];
    (r.address, r.name) = Default::default();
}

fn scene_not_allowed(s: &mut AppState) {
    broken(s, "not_allowed");
}

fn scene_wrong_code(s: &mut AppState) {
    broken(s, "refused");
}

fn scene_other_version(s: &mut AppState) {
    broken(s, "protocol");
}

fn scene_in_use(s: &mut AppState) {
    broken(s, "busy");
    s.receivers.list.receivers[1].by = Some("Olena's laptop".into());
}

fn scene_bad_address(s: &mut AppState) {
    scene_empty(s);
    s.receivers.address = TextEdit::new("mimvox://192.168.1.31:7862");
    add(s);
}

fn scene_remove(s: &mut AppState) {
    scene_two(s);
    s.receivers.confirm_remove = Some(s.receivers.list.receivers[0].id.clone());
}

fn scene_card(s: &mut AppState) {
    scene_two(s);
    let address = format!("{CARD}1");
    let list = &mut s.receivers.list;
    list.cards = vec![OtherCard { address: address.clone(), name: "NVIDIA GeForce RTX 3060".into() }];
    list.receivers[1].address = address;
}

fn scene_no_model(s: &mut AppState) {
    scene_two(s);
    let own = |id: &str, name: &str| protocol::SpeechModel { id: id.into(), name: name.into(), ..Default::default() };
    s.shell.speech_models = vec![own("voxcpm", "VoxCPM2"), own("zonos", "ZONOS3-Mini")];
    s.receivers.list.receivers[1].models = vec![ReceiverModel { id: "omnivoice".into(), status: "ready".into() }];
}

fn scene_no_licence(s: &mut AppState) {
    super::settings::scene_receivers(s);
    licence::demo_none(s);
}

/// The licence is here, and Commercial mode is off.
fn scene_switched_off(s: &mut AppState) {
    scene_two(s);
    licence::demo(s, true, false);
    for r in &mut s.receivers.list.receivers {
        (r.connected, r.busy, r.reason) = (false, false, Some("needs_licence".into()));
    }
}

fn scene_helped(s: &mut AppState, scene: &str) {
    let (_, apply) = super::all_scenes().iter().find(|(name, _)| *name == scene).unwrap();
    apply(s);
    demo(s);
    s.receivers.helping = others(s).map(|r| r.id.clone()).collect();
}

pub(in crate::ui) fn scene_queue(s: &mut AppState) {
    scene_helped(s, "queue_mixed");
}

pub(in crate::ui) fn scene_queue_books(s: &mut AppState) {
    scene_helped(s, "queue_books");
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("receivers_empty", scene_empty),
        ("receivers_empty_code", scene_empty_code),
        ("receivers_two", scene_two),
        ("receivers_trained_voices", scene_trained_voices),
        ("receivers_working", scene_working),
        ("receivers_unreachable", scene_unreachable),
        ("receivers_closed", scene_closed),
        ("receivers_firewall", scene_firewall),
        ("receivers_silent", scene_silent),
        ("receivers_no_way", scene_no_way),
        ("receivers_no_server", scene_no_server),
        ("receivers_code", scene_code),
        ("receivers_not_allowed", scene_not_allowed),
        ("receivers_wrong_code", scene_wrong_code),
        ("receivers_other_version", scene_other_version),
        ("receivers_in_use", scene_in_use),
        ("receivers_bad_address", scene_bad_address),
        ("receivers_remove", scene_remove),
        ("receivers_card", scene_card),
        ("receivers_no_model", scene_no_model),
        ("receivers_no_licence", scene_no_licence),
        ("receivers_switched_off", scene_switched_off),
        ("receivers_speak", |s| scene_helped(s, "speak_generating")),
        ("receivers_book", |s| scene_helped(s, "book_generating")),
        ("receivers_queue", scene_queue),
        ("receivers_queue_books", scene_queue_books),
        ("receivers_dub", |s| scene_helped(s, "redub_rendering")),
    ]
}

#[cfg(test)]
pub(super) const ASKED: &[shell::Asked] = &[
    shell::Asked {
        what: "the other computers",
        ask: |s| s.receivers.list_req = Some(7),
        asks: |s| s.receivers.list_req.is_some(),
        waits: None,
    },
    shell::Asked {
        what: "a computer to add",
        ask: |s| s.receivers.add_req = Some((7, String::new())),
        asks: |s| s.receivers.add_req.is_some(),
        waits: None,
    },
    shell::Asked {
        what: "a change of the other computers",
        ask: |s| s.receivers.change_req = Some(7),
        asks: |s| s.receivers.change_req.is_some(),
        waits: None,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{queue, speak};
    use serde_json::{Value, json};

    fn running() -> AppState {
        let mut s = AppState::default();
        s.shell.set_engine(EngineStatus::Ready { device: None, tts: None, rvc: None });
        s.shell.asked = Some(Vec::new());
        licence::demo(&mut s, true, true);
        s
    }

    fn list(s: &AppState) -> Value {
        serde_json::to_value(&s.receivers.list).unwrap()
    }

    fn event(s: &mut AppState, data: Value) {
        on_engine(s, &EngineMsg::Event(protocol::Event { event: "receivers".into(), job: None, data }));
    }

    fn refused(id: u64, reason: &str) -> EngineMsg {
        let mut e = protocol::EngineError::new("bad_request", "no");
        e.reason = Some(reason.into());
        EngineMsg::Response { id, result: Err(e) }
    }

    #[test]
    #[cfg(feature = "receivers")]
    fn a_wrong_line_is_told_at_once_and_a_right_one_is_asked_for() {
        let mut s = running();
        for (line, said) in [
            ("http://192.168.1.31", "receivers.not_address"),
            ("mimvox-card://1", "receivers.not_address"),
            ("mimvox://192.168.1.31:7862", "receivers.no_code"),
            ("mimvox://192.168.1.31:7862/01234", "receivers.bad_code"),
        ] {
            s.receivers.address = TextEdit::new(line);
            add(&mut s);
            assert_eq!(s.receivers.error.as_ref().unwrap().1.get(), t(said), "{line}");
        }
        assert!(s.shell.asked.as_ref().unwrap().is_empty());
        let line = "mimvox://192.168.1.31:7862/01234-56789-ABCDE-FGHJK-MNPQRS";
        s.receivers.address = TextEdit::new(format!(" {line} "));
        add(&mut s);
        add(&mut s);
        assert_eq!(s.shell.asked, Some(vec![("receivers.add".into(), json!({ "address": line }))]));
        on_engine(&mut s, &refused(1, "address"));
        assert_eq!(s.receivers.error.as_ref().unwrap().1.get(), t("receivers.not_address"));
        assert!(!s.receivers.address.text.is_empty(), "it can be corrected");
        add(&mut s);
        let answer = json!({ "receivers": [{ "id": "a", "address": "mimvox://192.168.1.31:7862", "on": true }] });
        on_engine(&mut s, &EngineMsg::Response { id: 2, result: Ok(answer) });
        assert_eq!((s.receivers.address.text.as_str(), others(&s).count()), ("", 1));
    }

    #[test]
    #[cfg(feature = "receivers")]
    fn a_code_alone_is_taken_only_when_it_finds_its_computer() {
        let mut s = running();
        let code = "01234-56789-abcde-fghjk-mnpqrs";
        for (enough, line, said) in [
            (false, code, Some("receivers.not_address")),
            (false, &code[3..], Some("receivers.not_address")),
            (true, &code[3..], Some("receivers.bad_code_alone")),
            (true, "my-computer", Some("receivers.not_code_or_address")),
            (true, code, None),
        ] {
            assert_eq!(wrong(line, enough).map(|said| said.get()), said.map(t), "{line}");
        }
        s.receivers.address = TextEdit::new(code);
        add(&mut s);
        assert_eq!(s.receivers.error.as_ref().unwrap().1.get(), t("receivers.not_address"));
        super::super::receiver::demo_code(&mut s);
        add(&mut s);
        assert_eq!(s.shell.asked, Some(vec![("receivers.add".into(), json!({ "address": code }))]));
    }

    #[test]
    fn each_reason_says_what_to_do() {
        let mut s = running();
        let mut seen = BTreeSet::new();
        for (reason, names) in [
            ("unreachable", ""),
            ("closed", ""),
            ("firewall", "7862"),
            ("silent", "7862"),
            ("no_way", "7862"),
            ("no_server", ""),
            ("not_allowed", ""),
        ] {
            broken(&mut s, reason);
            let look = look_of(&s, &s.receivers.list.receivers[1]);
            let what = look.what.unwrap();
            assert!(what.contains(names) && !what.contains('{'), "{reason}: {what}");
            assert!(seen.insert(what), "{reason} says what another does");
        }
        scene_code(&mut s);
        let r = &s.receivers.list.receivers[1];
        assert!(seen.insert(look_of(&s, r).what.unwrap()), "a wrong code is a reason of its own");
        assert_eq!(called(r), t("receiver.other_computer"));
    }

    #[test]
    fn a_change_that_is_refused_goes_back() {
        let mut s = running();
        demo(&mut s);
        let before = list(&s);
        set_on(&mut s, "192.168.1.31", false);
        assert!(!s.receivers.list.receivers[0].on);
        on_engine(&mut s, &refused(1, "disk"));
        assert_eq!(s.shell.toasts.len(), 1);
        on_engine(&mut s, &EngineMsg::Response { id: 2, result: Ok(before) });
        assert!(s.receivers.list.receivers[0].on);
    }

    #[test]
    fn trained_voices_go_to_a_computer_until_it_is_turned_off() {
        let mut s = running();
        let other = json!({ "id": "a", "address": "mimvox://192.168.1.31:7862", "on": true, "trained_voices": true });
        s.receivers.list = serde_json::from_value(json!({ "receivers": [other] })).unwrap();
        assert!(s.receivers.list.receivers[0].trained_voices);
        let r =
            Receiver { connected: true, converting: Some("missing".into()), ..s.receivers.list.receivers[0].clone() };
        assert!(converts_here(&r).is_some());
        assert_eq!(converts_here(&Receiver { trained_voices: false, ..r }), None);
        set_trained_voices(&mut s, "a", false);
        assert!(!s.receivers.list.receivers[0].trained_voices);
        assert_eq!(s.shell.asked, Some(vec![("receivers.set".into(), json!({ "id": "a", "trained_voices": false }))]));
    }

    #[test]
    fn a_card_is_added_once_and_then_switched() {
        let mut s = running();
        set_card_on(&mut s, "mimvox-card://1", true);
        let card = json!({ "id": "c", "address": "mimvox-card://1", "on": true });
        on_engine(&mut s, &EngineMsg::Response { id: 1, result: Ok(json!({ "receivers": [card] })) });
        assert_eq!(others(&s).count(), 0, "it is not another computer");
        set_card_on(&mut s, "mimvox-card://1", false);
        let asked: Vec<_> = s.shell.asked.unwrap().into_iter().map(|(method, _)| method).collect();
        assert_eq!(asked, ["receivers.add", "receivers.set"]);
    }

    #[test]
    fn the_computers_counted_are_those_that_made_a_part_of_this_job() {
        let mut s = running();
        demo(&mut s);
        let state = list(&s);
        let with = |i: usize, blocks: u32| {
            let mut state = state.clone();
            state["receivers"][i]["blocks"] = blocks.into();
            state
        };
        event(&mut s, with(0, 1));
        assert_eq!(computers(&s), None, "nothing is being made");
        super::super::speak::scene_generating(&mut s);
        event(&mut s, with(0, 1));
        assert_eq!(computers(&s), None, "both are busy, with nothing done");
        event(&mut s, with(0, 2));
        assert_eq!(computers(&s), Some(tn("receivers.computers", 2, &[])));
        let mut lost = with(0, 2);
        lost["receivers"][0]["connected"] = false.into();
        event(&mut s, lost);
        assert_eq!(computers(&s), None);
        let mut card = with(1, 1);
        card["receivers"][1]["address"] = "mimvox-card://1".into();
        event(&mut s, card);
        assert_eq!(computers(&s), None, "a card of this computer");
        event(&mut s, with(1, 2));
        assert!(computers(&s).is_some());
        s.speak = Default::default();
        on_engine(&mut s, &EngineMsg::Response { id: 99, result: Ok(json!({})) });
        assert_eq!(computers(&s), None);
    }

    #[test]
    fn a_speed_reached_with_help_is_not_remembered_as_this_computers() {
        for address in ["mimvox://192.168.1.31:7862", "mimvox-card://1"] {
            let mut s = running();
            demo(&mut s);
            let mut state = list(&s);
            state["receivers"][0]["address"] = address.into();
            super::super::speak::scene_generating(&mut s);
            event(&mut s, state.clone());
            super::super::book::note_speed(&mut s, "alone".into(), 0.5);
            state["receivers"][0]["blocks"] = 1.into();
            event(&mut s, state.clone());
            state["receivers"][0]["connected"] = false.into();
            event(&mut s, state);
            super::super::book::note_speed(&mut s, "alone".into(), 0.1);
            super::super::book::note_speed(&mut s, "new".into(), 0.1);
            assert!((s.book.rates["alone"] - 0.5).abs() < 1e-4 && !s.book.rates.contains_key("new"), "{address}");
            s.speak = Default::default();
            on_engine(&mut s, &EngineMsg::Response { id: 99, result: Ok(json!({})) });
            super::super::book::note_speed(&mut s, "new".into(), 0.4);
            assert!(s.book.rates.contains_key("new"), "{address}");
        }
    }

    const PRESET: &str = "speak omnivoice Best v en 1";

    /// Two texts of 100 s of speech in the queue; `Study` has made a part of the first.
    fn queued() -> (AppState, Value) {
        crate::i18n::set_for_thread(crate::i18n::Lang::En);
        let mut s = running();
        demo(&mut s);
        for _ in 0..2 {
            let new = queue::New {
                text: "word ".repeat(260),
                voice_id: "v".into(),
                voice: "V".into(),
                lang: "en".into(),
                preset: PRESET.into(),
                params: json!({}),
                accent: None,
            };
            queue::add(&mut s, new);
        }
        assert!(queue::pump(&mut s));
        shell::engine_says(&mut s, &EngineMsg::Response { id: 1, result: Ok(json!({ "job": "job-1" })) });
        let mut state = list(&s);
        state["receivers"][0]["blocks"] = 1.into();
        event(&mut s, state.clone());
        assert_eq!(computers(&s).as_deref(), Some("2 computers"));
        (s, state)
    }

    fn done(s: &mut AppState, job: &str, elapsed_s: f32) {
        let data = json!({ "path": "/o/a.wav", "duration_s": 100.0, "elapsed_s": elapsed_s });
        let event = protocol::Event { event: "tts.done".into(), job: Some(job.into()), data };
        shell::engine_says(s, &EngineMsg::Event(event));
    }

    #[test]
    fn what_is_left_of_the_queue_follows_the_speed_with_help_while_the_help_is_there() {
        let (mut s, mut state) = queued();
        s.book.rates.insert(PRESET.into(), 6.0);
        done(&mut s, "job-1", 120.0);
        assert_eq!(computers(&s), None);
        assert_eq!(speak::queue_time(&s).as_deref(), Some("2\u{a0}min"));
        state["receivers"][0]["connected"] = false.into();
        event(&mut s, state.clone());
        assert_eq!(speak::queue_time(&s).as_deref(), Some("10\u{a0}min"));
        state["receivers"][0]["connected"] = true.into();
        event(&mut s, state);
        assert_eq!(speak::queue_time(&s).as_deref(), Some("2\u{a0}min"));
        assert_eq!(s.book.rates[PRESET], 6.0);
    }

    #[test]
    fn a_computer_that_goes_away_neither_fails_nor_pauses_the_queue() {
        let (mut s, mut state) = queued();
        state["receivers"][0]["connected"] = false.into();
        state["receivers"][0]["reason"] = "lost".into();
        event(&mut s, state);
        assert_eq!((s.queue.running(), s.queue.paused, computers(&s)), (Some(1), false, None));
        done(&mut s, "job-1", 120.0);
        assert!(queue::pump(&mut s));
        assert_eq!((s.queue.get(1).unwrap().status, s.queue.running()), (queue::Status::Done, Some(2)));
    }

    #[test]
    fn the_help_with_a_stopped_text_is_not_said_of_the_next_one() {
        let (mut s, _) = queued();
        speak::cancel(&mut s);
        assert!(queue::pump(&mut s));
        assert_eq!((s.queue.running(), computers(&s)), (Some(2), None));
        shell::engine_says(&mut s, &EngineMsg::Response { id: 3, result: Ok(json!({ "job": "job-2" })) });
        done(&mut s, "job-2", 50.0);
        assert_eq!(s.book.rates.get(PRESET), Some(&0.5), "it was made here alone");
    }

    #[test]
    fn the_help_with_a_stopped_text_is_not_said_of_the_book_after_it() {
        let (mut s, _) = queued();
        s.queue.remove(2);
        let book = queue::books::NewBook {
            step: queue::books::Step::Resume,
            id: Some("moby-1".into()),
            source: None,
            title: "Moby".into(),
            voice_id: "v".into(),
            voice: "V".into(),
            lang: "en".into(),
            preset: "book".into(),
            params: json!({ "id": "moby-1" }),
            chapters: None,
            audio_s: 100.0,
        };
        let book = s.queue.put_book(book, 0.0);
        speak::cancel(&mut s);
        assert!(queue::pump(&mut s));
        assert_eq!((s.queue.running(), computers(&s)), (Some(book), None));
        super::super::book::note_speed(&mut s, "book".into(), 0.5);
        assert_eq!(s.book.rates.get("book"), Some(&0.5), "it was made here alone");
    }

    #[test]
    fn without_the_licence_the_section_shows_the_way_to_it_and_keeps_what_was_added() {
        let shown = |s: AppState| super::super::language_tests::texts(s);
        for (scene, button) in
            [(scene_no_licence as fn(&mut AppState), "licence.offer_see"), (scene_switched_off, "licence.turn_on")]
        {
            let mut s = AppState::default();
            scene(&mut s);
            s.shell.asked = Some(Vec::new());
            on_engine(&mut s, &EngineMsg::Ready(Box::default()));
            assert_eq!(s.shell.asked.as_ref().unwrap().len(), usize::from(offered(&s)));
            assert_eq!(summary(&s) == t("receivers.needs_licence"), licence::number(&s).is_none());
            let added = others(&s).next().is_some();
            let said = shown(s);
            assert_eq!(said.contains(&t("receivers.offer")) && said.contains(&t(button)), cfg!(feature = "receivers"));
            for sells in ["receivers.offer_title", "licence.offer_text"] {
                assert_eq!(said.contains(&t(sells)), !added && cfg!(feature = "receivers"));
            }
            assert_eq!(said.contains(&"Study".to_owned()), added && cfg!(feature = "receivers"));
            assert!(!said.contains(&t("receivers.add")));
        }
        let mut s = AppState::default();
        scene_empty(&mut s);
        let said = shown(s);
        assert!(!said.contains(&t("receivers.offer")));
        assert_eq!(said.contains(&t("receivers.add")), cfg!(feature = "receivers"));
    }

    #[test]
    fn the_way_to_the_licence_opens_the_dialog_of_the_app() {
        let mut s = AppState::default();
        scene_no_licence(&mut s);
        licence::choose(&mut s, true);
        assert!(licence::overlay(&s, Palette::new()).is_some() && !licensed(&s));
    }
}
