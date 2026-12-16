use super::components::{Button, Tone, badge, glass_card, icon_button, icon_el, icons, segmented_header, status_dot};
use super::modules;
use super::setuprun::SPEECH_MODELS;
use super::shell::{self, EngineStatus};
use super::theme::{Palette, radius, ty};
use super::voices::kit;
use super::{errors, events, onboarding, settings};
use crate::engine::path::FullPath;
use crate::i18n::{Said, t, tf};
use crate::state::{AppState, Screen};
use mimvox_licence::{Licence, Mode, Outcome, Refused, Store};
use rune::{Color, El, Tx, col, el, row, text};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;

const PAGE: &str = "https://hevlich.com/mimvox/commercial";
const RULES_SEEN_KEY: &str = "licence_rules_seen";
const MAX_FILE: u64 = 64 * 1024;

/// One exchange at a time: the receipt of an earlier question must not replace the answer to a later one.
static WORK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    Buy,
    Move,
    First,
    NoModel,
}

#[derive(Clone, Copy)]
pub enum Item<'a> {
    /// An id of a model picker: an engine model, or "holos" for HolosTTS.
    Model(&'a str),
    Module(&'a str),
}

pub struct LicenceState {
    available: bool,
    /// Where the device id lives; `None` in headless runs and tests, which then touch no file and no network.
    config: Option<PathBuf>,
    read: bool,
    licence: Option<Licence>,
    active: bool,
    commercial: bool,
    dialog: Option<Dialog>,
    picking: bool,
    checking: bool,
    confirm_remove: bool,
    rules_seen: bool,
    said: Option<Said>,
    /// The licence is gone from this computer; applied when nothing runs.
    lost: Option<Outcome>,
    notice: Option<Outcome>,
}

impl Default for LicenceState {
    fn default() -> Self {
        let scripted = shell::headless_run() || cfg!(test);
        LicenceState {
            available: mimvox_licence::available(),
            config: (!scripted).then(crate::engine::config_dir).flatten().map(|dir| dir.to_path_buf()),
            read: false,
            licence: None,
            active: false,
            commercial: false,
            dialog: None,
            picking: false,
            checking: false,
            confirm_remove: false,
            rules_seen: !scripted && onboarding::setting(RULES_SEEN_KEY).and_then(|v| v.as_bool()).unwrap_or(false),
            said: None,
            lost: None,
            notice: None,
        }
    }
}

pub fn available(s: &AppState) -> bool {
    s.licence.available
}

pub fn mode(s: &AppState) -> Mode {
    match &s.licence.licence {
        Some(l) if s.licence.available && s.licence.active && s.licence.commercial => {
            Mode::Commercial { number: l.number }
        }
        _ => Mode::Personal,
    }
}

fn commercial(s: &AppState) -> bool {
    mode(s) != Mode::Personal
}

/// Why `item` cannot be used in Commercial mode; `None` in Personal mode and for everything that can.
pub fn personal_only(s: &AppState, item: Item) -> Option<String> {
    (commercial(s) && forbids_commercial(item)).then(|| t("licence.why_model"))
}

fn forbids_commercial(item: Item) -> bool {
    match item {
        Item::Model(id) => matches!(id, "omnivoice" | "holos"),
        Item::Module(id) => matches!(id, "omnivoice" | "ukrainian"),
    }
}

pub fn personal_badge(p: Palette) -> El {
    badge(p, &t("licence.personal_only"), Tone::Neutral)
}

fn usable_model(s: &AppState) -> bool {
    SPEECH_MODELS
        .iter()
        .any(|id| !forbids_commercial(Item::Module(id)) && modules::status(s, id) == modules::Status::On)
}

fn store(s: &AppState) -> Option<Store> {
    Some(Store::new(&s.shell.data_dir, s.licence.config.as_deref()?))
}

/// Nothing runs in an engine that stopped, so only one that starts or works holds the mode.
fn waits(s: &AppState) -> Option<String> {
    match s.shell.engine {
        EngineStatus::Stopped { .. } | EngineStatus::Unavailable { .. } => modules::busy_job(s),
        _ => modules::busy_reason(s),
    }
}

fn choose(s: &mut AppState, on: bool) {
    if on == commercial(s) {
        return;
    }
    if let Some(why) = waits(s) {
        if !s.shell.toasts.iter().any(|shown| shown.text == why) {
            shell::toast(s, Tone::Neutral, why);
        }
        return;
    }
    if !on {
        set_mode(s, false);
        return;
    }
    s.licence.said = None;
    match &s.licence.licence {
        None => s.licence.dialog = Some(Dialog::Buy),
        Some(_) if !s.licence.active => s.licence.dialog = Some(Dialog::Move),
        Some(_) => enter(s),
    }
}

fn enter(s: &mut AppState) {
    s.licence.dialog = if !usable_model(s) {
        Some(Dialog::NoModel)
    } else if !s.licence.rules_seen {
        Some(Dialog::First)
    } else {
        set_mode(s, true);
        // Beside the switch, not before it: switching works without the internet.
        ask(s, false);
        None
    };
}

fn accept_rules(s: &mut AppState) {
    s.licence.rules_seen = true;
    if !s.shell.scripted() {
        onboarding::save_setting(RULES_SEEN_KEY, serde_json::json!(true));
    }
    enter(s);
}

/// The only place that changes the mode: the engine's restart with it (`--commercial`) goes here.
fn set_mode(s: &mut AppState, on: bool) {
    if let Some(Err(e)) = store(s).map(|store| store.set_commercial(on)) {
        shell::toast(s, Tone::Warning, errors::logged(&onboarding::settings_not_saved(&e), e));
        if on {
            return;
        }
    }
    s.licence.commercial = on;
    if on {
        s.licence.notice = None;
    }
}

/// `take`: the licence moves to this computer. Only `load` and `use_here` may ask for that.
fn ask(s: &mut AppState, take: bool) {
    let (Some(store), Some(licence)) = (store(s), &s.licence.licence) else { return };
    let id = licence.id.clone();
    if take {
        s.licence.checking = true;
        s.licence.said = None;
    }
    std::thread::spawn(move || {
        let _one = WORK.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = check(&store, take);
        events::post(move |s| answered(s, &id, take, outcome));
    });
}

fn check(store: &Store, take: bool) -> Outcome {
    mimvox_licence::check(store, &mimvox_licence::keys(), &mimvox_licence::server(), take)
}

fn answered(s: &mut AppState, id: &str, take: bool, outcome: Outcome) {
    if take {
        s.licence.checking = false;
    }
    if s.licence.licence.as_ref().is_none_or(|l| l.id != id) {
        return;
    }
    if let Outcome::Unreachable(why) = &outcome {
        eprintln!("mimvox: the licence was not checked: {why}");
    }
    if take {
        s.licence.said = match &outcome {
            Outcome::Active => None,
            Outcome::Moved => Some(Said::key("licence.moved")),
            Outcome::Revoked => Some(Said::key("licence.revoked")),
            Outcome::NotAccepted => Some(Said::key("licence.not_accepted")),
            Outcome::Unreachable(_) => Some(Said::key("licence.no_server")),
        };
    }
    match outcome {
        Outcome::Active => {
            s.licence.active = true;
            s.licence.lost = None;
            if take {
                taken(s);
            }
        }
        Outcome::Moved | Outcome::Revoked if s.licence.commercial => s.licence.lost = Some(outcome),
        Outcome::Moved | Outcome::Revoked => s.licence.active = false,
        Outcome::NotAccepted | Outcome::Unreachable(_) => {}
    }
}

/// The dialog the licence was taken from was a step on the way to Commercial mode.
fn taken(s: &mut AppState) {
    let Some(dialog) = s.licence.dialog.take() else { return };
    if commercial(s) {
        return;
    }
    if let Some(why) = waits(s) {
        shell::toast(s, Tone::Neutral, why);
    } else if dialog == Dialog::Buy {
        accept_rules(s);
    } else {
        enter(s);
    }
}

fn use_here(s: &mut AppState) {
    if !s.licence.checking {
        ask(s, true);
    }
}

fn load(s: &mut AppState) {
    if s.licence.picking || s.licence.checking {
        return;
    }
    let Some(store) = store(s) else { return };
    s.licence.picking = true;
    s.licence.said = None;
    std::thread::spawn(move || {
        let file = rfd::FileDialog::new()
            .set_title(t("licence.pick_title"))
            .add_filter(t("licence.file_kind"), &["json"])
            .pick_file();
        let Some(file) = file else {
            events::post(|s| s.licence.picking = false);
            return;
        };
        events::post(|s| {
            s.licence.picking = false;
            s.licence.checking = true;
        });
        let _one = WORK.lock().unwrap_or_else(|e| e.into_inner());
        match save_file(&store, file) {
            Ok(licence) => {
                let outcome = check(&store, true);
                events::post(move |s| loaded(s, licence, outcome));
            }
            Err(said) => events::post(move |s| {
                s.licence.checking = false;
                s.licence.said = Some(said);
            }),
        }
    });
}

fn save_file(store: &Store, file: PathBuf) -> Result<Licence, Said> {
    let file = FullPath::input_file(file).map_err(|refused| {
        eprintln!("mimvox: {refused}");
        Said::new(move || errors::cannot_open(&refused))
    })?;
    let mut text = String::new();
    let read = file.open().and_then(|f| f.take(MAX_FILE).read_to_string(&mut text));
    let opened = read.map_err(|_| Refused::NotALicence);
    let opened = opened.and_then(|_| mimvox_licence::open::<Licence>(&text, &mimvox_licence::keys()));
    let licence = opened.map_err(|why| {
        if why == Refused::TooNew { Said::key("licence.too_new") } else { Said::key("licence.bad_file") }
    })?;
    store.save_licence(&text).map_err(|e| {
        let said = onboarding::settings_not_saved(&e);
        Said::from(errors::logged(&said, e))
    })?;
    Ok(licence)
}

fn loaded(s: &mut AppState, licence: Licence, outcome: Outcome) {
    let id = licence.id.clone();
    if s.licence.licence.as_ref().is_none_or(|l| l.id != id) {
        s.licence.active = false;
    }
    s.licence.licence = Some(licence);
    answered(s, &id, true, outcome);
}

fn remove(s: &mut AppState) {
    s.licence.confirm_remove = false;
    if waits(s).is_some() || s.licence.checking {
        return;
    }
    if let Some(Err(e)) = store(s).map(|store| store.forget()) {
        shell::toast(s, Tone::Warning, errors::logged(&onboarding::settings_not_saved(&e), e));
        return;
    }
    set_mode(s, false);
    let l = &mut s.licence;
    (l.licence, l.active, l.lost, l.notice, l.said) = (None, false, None, None, None);
}

pub fn settle(s: &mut AppState) -> bool {
    let mut changed = false;
    if s.licence.lost.is_some() && waits(s).is_none() {
        s.licence.active = false;
        set_mode(s, false);
        s.licence.notice = s.licence.lost.take();
        changed = true;
    }
    if !s.licence.read
        && s.licence.available
        && let Some(store) = store(s)
    {
        s.licence.read = true;
        std::thread::spawn(move || {
            let _one = WORK.lock().unwrap_or_else(|e| e.into_inner());
            let keys = mimvox_licence::keys();
            let (licence, active, wanted) = (store.licence(&keys), store.active(&keys), store.wants_commercial());
            events::post(move |s| {
                s.licence.licence = licence;
                s.licence.active = active;
                s.licence.commercial = wanted;
                if wanted {
                    ask(s, false);
                }
            });
        });
    }
    changed
}

static HOME: rune::Icon = rune::Icon {
    name: "home",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<path d="M2.4 7.6L8 2.8L13.6 7.6M4 6.4V13H12V6.4"/>"#,
        "</g>"
    ),
};

static BRIEFCASE: rune::Icon = rune::Icon {
    name: "briefcase",
    view: 16.0,
    body: concat!(
        r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
        r#"<rect x="2" y="5" width="12" height="8.2" rx="1.6"/>"#,
        r#"<path d="M5.6 5V3.8A1.2 1.2 0 0 1 6.8 2.6H9.2A1.2 1.2 0 0 1 10.4 3.8V5M2 8.6H14"/>"#,
        "</g>"
    ),
};

pub fn switch(s: &AppState, p: Palette, tight: bool) -> Option<El> {
    if !s.licence.available || s.screen == Screen::Onboarding {
        return None;
    }
    let on = commercial(s);
    let names = [t("licence.personal"), t("licence.commercial")];
    let why = waits(s).unwrap_or_default();
    if tight {
        let label = tf("licence.mode_is", &[("mode", &names[usize::from(on)])]);
        let help = if why.is_empty() { label.clone() } else { format!("{label}\n{why}") };
        let button = icon_button(p, "licence-switch", if on { &BRIEFCASE } else { &HOME }, &label, move |s| {
            choose(s, !on);
        });
        return Some(button.checked(on).help(help).fill(if on { p.lens } else { p.glass }));
    }
    let strip =
        segmented_header(p, "licence-switch", &[&names[0], &names[1]], &[&why, &why], usize::from(on), |s, i| {
            choose(s, i == 1);
        });
    Some(strip.role("group").label(t("licence.mode")))
}

pub fn banner(s: &AppState, p: Palette) -> Option<El> {
    let said = match s.licence.notice.as_ref()? {
        Outcome::Revoked => t("licence.revoked"),
        _ => t("licence.moved"),
    };
    let moved = s.licence.notice == Some(Outcome::Moved);
    let row_ = row()
        .key("licence-banner")
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(12.0)
        .center_y()
        .child(icon_el(&icons::ALERT, 16.0, p.warn))
        .child(text(said).font(ty::LABEL).color(p.text).wrap().grow(1.0).min_w(0.0))
        .children(moved.then(|| {
            Button::new(t("licence.use_here")).small().key("licence-banner-use").on_press(|s| choose(s, true)).build(p)
        }))
        .child(icon_button(p, "licence-banner-close", &icons::CLOSE, &t("settings.close"), |s| {
            s.licence.notice = None
        }));
    Some(el().w_full().px(16.0).child(glass_card(p).w_full().child(row_)))
}

fn close(s: &mut AppState) {
    s.licence.dialog = None;
    s.licence.said = None;
}

fn load_button(s: &AppState, p: Palette, key: &str, enabled: bool) -> El {
    Button::new(t("licence.load"))
        .icon(&icons::FILE)
        .key(key)
        .disabled(!enabled || s.licence.picking || s.licence.checking)
        .on_press(load)
        .build(p)
}

fn use_button(s: &AppState, p: Palette, key: &str, enabled: bool) -> El {
    Button::new(t("licence.use_here"))
        .primary()
        .key(key)
        .disabled(!enabled || s.licence.checking)
        .on_press(use_here)
        .build(p)
}

fn buy_button(p: Palette, key: &str) -> El {
    Button::new(t("licence.buy"))
        .primary()
        .icon(&icons::OPEN)
        .key(key)
        .on_press_tx(|_, tx| {
            let _ = tx.open_url(PAGE);
        })
        .build(p)
}

/// What the last attempt came to, or that one is under way.
fn progress(s: &AppState, p: Palette) -> Option<El> {
    if s.licence.checking {
        return Some(kit::notice(&p, Tone::Accent, &t("licence.checking")).key("licence-said").role("status"));
    }
    let said = s.licence.said.as_ref()?;
    Some(kit::notice(&p, Tone::Warning, &said.get()).key("licence-said").role("status"))
}

pub fn overlay(s: &AppState, p: Palette) -> Option<El> {
    let dialog = s.licence.dialog?;
    let title = match dialog {
        Dialog::Buy => t("licence.buy_title"),
        Dialog::Move => t("licence.move_title"),
        Dialog::First | Dialog::NoModel => t("licence.first_title"),
    };
    let para = |said: String| text(said).font(ty::BODY).color(p.text_dim).wrap();
    let rules = || {
        col()
            .w_full()
            .gap(8.0)
            .child(settings::point(p, &t("licence.leaves_out")))
            .child(settings::point(p, &t("licence.not_covered")))
            .child(settings::point(p, &t("licence.mark_note")))
    };
    let mut card = col()
        .key("licence-dialog")
        .role("dialog")
        .label(title.clone())
        .w(560.0)
        .padding(22.0)
        .gap(12.0)
        .radius(radius::PANEL)
        .fill(rune::oklcha(0.21, 0.03, 255.0, 1.0))
        .border_gradient(1.0, p.rim_top, p.rim_bottom)
        .shadow(18.0, 50.0, p.shadow)
        .on_press(|_: &mut AppState| {})
        .child(text(title).font(ty::TITLE).color(p.text));
    let cancel = Button::new(t("data.cancel")).key("licence-cancel").on_press(close).build(p);
    let mut buttons = row().w_full().gap(8.0).pt(4.0).justify_end().child(cancel);
    match dialog {
        Dialog::Buy => {
            card = card.child(para(t("licence.buy_text"))).child(rules());
            buttons = buttons.child(load_button(s, p, "licence-load", true)).child(buy_button(p, "licence-buy"));
        }
        Dialog::Move => {
            card = card.child(para(t("licence.move_text")));
            buttons = buttons.child(use_button(s, p, "licence-use", true));
        }
        Dialog::First => {
            card = card.child(rules());
            buttons = buttons.child(
                Button::new(t("licence.turn_on")).primary().key("licence-turn-on").on_press(accept_rules).build(p),
            );
        }
        Dialog::NoModel => {
            card = card.child(para(t("licence.no_model")));
            buttons = buttons.child(
                Button::new(t("setup.modules"))
                    .primary()
                    .key("licence-modules")
                    .on_press_tx(|s, tx: &mut Tx| {
                        close(s);
                        settings::open_modules(s, tx);
                    })
                    .build(p),
            );
        }
    }
    let full = |key: &'static str| el().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    Some(
        full("licence-layer")
            .center()
            .fill(Color::BLACK.alpha(0.55))
            .child(full("licence-scrim").on_press(close))
            .child(card.children(progress(s, p)).child(buttons)),
    )
}

pub fn summary(s: &AppState) -> String {
    match &s.licence.licence {
        None => t("licence.none"),
        Some(l) => format!("{} · {}", mimvox_licence::label(l.number), state_name(s)),
    }
}

fn state_name(s: &AppState) -> String {
    if s.licence.active { t("licence.active") } else { t("licence.inactive") }
}

pub fn section(s: &AppState, p: Palette) -> El {
    let busy = waits(s);
    let free = busy.is_none();
    let mut body = col().key("licence-section").w_full().gap(12.0).px(6.0).pb(6.0);
    let caption = |said: String| text(said).font(ty::CAPTION).color(p.text_dim).wrap();
    if let Some(why) = &busy {
        body = body.child(kit::notice(&p, Tone::Neutral, why));
    }
    let Some(l) = &s.licence.licence else {
        return body.child(caption(t("licence.buy_text"))).children(progress(s, p)).child(
            row()
                .gap(8.0)
                .child(load_button(s, p, "licence-section-load", free))
                .child(buy_button(p, "licence-section-buy")),
        );
    };
    let fact = |name: String, value: El| {
        row()
            .w_full()
            .gap(12.0)
            .child(text(name).font(ty::LABEL).color(p.text_dim).wrap().w(150.0))
            .child(value.grow(1.0).min_w(0.0))
    };
    let said = |value: String| text(value).font(ty::LABEL).color(p.text).wrap();
    let tone = if s.licence.active { Tone::Success } else { Tone::Neutral };
    let state = row().gap(8.0).center_y().child(status_dot(p, tone, false)).child(said(state_name(s)).min_w(0.0));
    body = body
        .child(
            col()
                .key("licence-facts")
                .w_full()
                .gap(8.0)
                .child(fact(t("licence.number"), said(mimvox_licence::label(l.number))))
                .child(fact(t("licence.name"), said(l.name.clone())))
                .child(fact(t("licence.issued"), said(l.issued.clone())))
                .child(fact(t("licence.state"), state)),
        )
        .child(caption(t("licence.mark_note")))
        .children(progress(s, p));
    let mut buttons = row().key("licence-actions").w_full().gap(8.0).center_y().instant_changes();
    if s.licence.confirm_remove {
        buttons = buttons
            .child(text(t("licence.remove_ask")).font(ty::CAPTION).color(p.text_dim).wrap().grow(1.0).min_w(0.0))
            .child(
                Button::new(t("modules.keep"))
                    .key("licence-keep")
                    .on_press(|s| s.licence.confirm_remove = false)
                    .build(p),
            )
            .child(
                Button::new(t("modules.remove"))
                    .danger()
                    .icon(&icons::TRASH)
                    .key("licence-remove-yes")
                    .disabled(!free || s.licence.checking)
                    .on_press(remove)
                    .build(p),
            );
        return body.child(buttons);
    }
    buttons = buttons
        .children((!s.licence.active).then(|| use_button(s, p, "licence-section-use", free)))
        .child(load_button(s, p, "licence-section-load", free))
        .child(
            Button::new(t("licence.remove"))
                .icon(&icons::TRASH)
                .key("licence-remove")
                .disabled(!free || s.licence.checking)
                .on_press(|s| s.licence.confirm_remove = true)
                .build(p),
        );
    body.child(buttons)
}

pub fn reset(s: &mut AppState) {
    s.licence.confirm_remove = false;
    s.licence.said = None;
}

fn demo(s: &mut AppState, active: bool, commercial: bool) {
    let all = super::setuprun::COMPONENTS.iter().map(|c| c.id.to_owned()).collect();
    s.shell.components = Some(all);
    let l = &mut s.licence;
    (l.available, l.active, l.commercial) = (true, active, commercial);
    l.licence = Some(Licence {
        v: 1,
        id: "demo".into(),
        number: 427193,
        name: "Test Buyer".into(),
        issued: "2026-12-16".into(),
    });
}

fn scene_switch(s: &mut AppState) {
    super::speak::scene_models(s);
    demo(s, true, true);
}

fn scene_switch_personal(s: &mut AppState) {
    super::speak::scene_models(s);
    demo(s, true, false);
}

fn scene_greyed_models(s: &mut AppState) {
    super::speak::scene_model_menu(s);
    super::speak::set_language(s, "uk");
    demo(s, true, true);
    s.speak.model = "omnivoice".into();
}

fn scene_greyed_design(s: &mut AppState) {
    super::design::scene_omnivoice(s);
    demo(s, true, true);
}

fn scene_greyed_design_only(s: &mut AppState) {
    scene_greyed_design(s);
    s.shell.speech_models.retain(|m| m.id != "voxcpm");
    s.shell.components = Some(vec!["speech".into(), "omnivoice".into(), "zonos".into()]);
}

fn scene_greyed_modules(s: &mut AppState) {
    settings::scene_modules(s);
    demo(s, true, true);
}

fn scene_dialog(s: &mut AppState, dialog: Dialog) {
    super::speak::scene_models(s);
    demo(s, dialog != Dialog::Move, false);
    s.licence.dialog = Some(dialog);
}

fn scene_dialog_buy(s: &mut AppState) {
    scene_dialog(s, Dialog::Buy);
    s.licence.licence = None;
}

fn scene_dialog_move(s: &mut AppState) {
    scene_dialog(s, Dialog::Move);
}

fn scene_dialog_no_server(s: &mut AppState) {
    scene_dialog(s, Dialog::Move);
    s.licence.said = Some(Said::key("licence.no_server"));
}

fn scene_dialog_first(s: &mut AppState) {
    scene_dialog(s, Dialog::First);
}

fn scene_dialog_no_model(s: &mut AppState) {
    scene_dialog(s, Dialog::NoModel);
}

fn scene_settings(s: &mut AppState) {
    settings::scene_licence(s);
    demo(s, true, true);
}

fn scene_settings_inactive(s: &mut AppState) {
    settings::scene_licence(s);
    demo(s, false, false);
    s.licence.said = Some(Said::key("licence.bad_file"));
}

fn scene_settings_none(s: &mut AppState) {
    settings::scene_licence(s);
    s.licence.available = true;
}

fn scene_settings_remove(s: &mut AppState) {
    scene_settings(s);
    s.licence.confirm_remove = true;
}

fn scene_moved(s: &mut AppState) {
    super::speak::scene_models(s);
    demo(s, false, false);
    s.licence.notice = Some(Outcome::Moved);
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("licence-switch", scene_switch),
        ("licence-switch-personal", scene_switch_personal),
        ("licence-greyed-models", scene_greyed_models),
        ("licence-greyed-design", scene_greyed_design),
        ("licence-greyed-design-only", scene_greyed_design_only),
        ("licence-greyed-modules", scene_greyed_modules),
        ("licence-dialog-buy", scene_dialog_buy),
        ("licence-dialog-move", scene_dialog_move),
        ("licence-dialog-no-server", scene_dialog_no_server),
        ("licence-dialog-first", scene_dialog_first),
        ("licence-dialog-no-model", scene_dialog_no_model),
        ("licence-settings", scene_settings),
        ("licence-settings-inactive", scene_settings_inactive),
        ("licence-settings-none", scene_settings_none),
        ("licence-settings-remove", scene_settings_remove),
        ("licence-moved", scene_moved),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::path::FullPath;

    const ID: &str = "lic-1";
    const ON: Mode = Mode::Commercial { number: 427193 };

    fn state() -> AppState {
        let mut s = AppState::default();
        super::super::speak::scene_models(&mut s);
        s.shell.components = Some(super::super::setuprun::COMPONENTS.iter().map(|c| c.id.to_owned()).collect());
        s.licence.available = true;
        s
    }

    fn with_licence(active: bool) -> AppState {
        let mut s = state();
        s.licence.licence = Some(Licence {
            v: 1,
            id: ID.into(),
            number: 427193,
            name: "Test Buyer".into(),
            issued: "2026-12-16".into(),
        });
        s.licence.active = active;
        s
    }

    fn commercial() -> AppState {
        let mut s = with_licence(true);
        s.licence.rules_seen = true;
        choose(&mut s, true);
        assert_eq!(mode(&s), ON);
        s
    }

    #[test]
    fn no_key_means_no_switch() {
        let p = Palette::new();
        let mut s = commercial();
        assert!(switch(&s, p, false).is_some() && switch(&s, p, true).is_some());
        s.screen = Screen::Onboarding;
        assert!(switch(&s, p, false).is_none(), "the start screen has no switch");
        s.screen = Screen::Speak;
        s.licence.available = false;
        assert!(switch(&s, p, false).is_none() && switch(&s, p, true).is_none());
        assert_eq!(mode(&s), Mode::Personal);
        assert_eq!(AppState::default().licence.available, mimvox_licence::available());
    }

    #[test]
    fn without_a_licence_the_switch_opens_the_dialog() {
        let mut s = state();
        choose(&mut s, true);
        assert_eq!((s.licence.dialog, mode(&s)), (Some(Dialog::Buy), Mode::Personal));
        let mut s = with_licence(false);
        choose(&mut s, true);
        assert_eq!((s.licence.dialog, mode(&s)), (Some(Dialog::Move), Mode::Personal));
    }

    #[test]
    fn the_rules_are_shown_the_first_time_only() {
        let mut s = with_licence(true);
        choose(&mut s, true);
        assert_eq!((s.licence.dialog, mode(&s)), (Some(Dialog::First), Mode::Personal));
        accept_rules(&mut s);
        assert_eq!((s.licence.dialog, mode(&s)), (None, ON));
        choose(&mut s, false);
        assert_eq!((s.licence.dialog, mode(&s)), (None, Mode::Personal), "going back never asks");
        choose(&mut s, true);
        assert_eq!((s.licence.dialog, mode(&s)), (None, ON));
    }

    #[test]
    fn the_mode_is_kept_on_disk() {
        let dir = std::env::temp_dir().join(format!("mimvox-licence-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = with_licence(true);
        s.shell.data_dir = FullPath::full(dir.join("data")).unwrap();
        s.licence.config = Some(dir.join("config"));
        s.licence.rules_seen = true;
        choose(&mut s, true);
        assert!(store(&s).unwrap().wants_commercial());
        choose(&mut s, false);
        assert!(!store(&s).unwrap().wants_commercial());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_waits_for_a_running_book() {
        for on in [false, true] {
            let mut s = commercial();
            s.licence.commercial = on;
            let before = mode(&s);
            s.book.start_req = Some(1);
            choose(&mut s, !on);
            assert_eq!((mode(&s), s.licence.dialog), (before, None));
            assert!(s.shell.toasts.iter().any(|shown| shown.text == t("modules.busy_book")));
            s.book.start_req = None;
            choose(&mut s, !on);
            assert_ne!(mode(&s), before);
        }
    }

    #[test]
    fn a_stopped_engine_does_not_block_the_switch() {
        let mut s = commercial();
        s.shell.set_engine(EngineStatus::Stopped { code: None, detail: Said::default() });
        choose(&mut s, false);
        assert_eq!(mode(&s), Mode::Personal);
    }

    #[test]
    fn only_omnivoice_installed_explains_instead_of_switching() {
        let mut s = with_licence(true);
        s.licence.rules_seen = true;
        s.shell.components = Some(vec!["speech".into(), "omnivoice".into(), "ukrainian".into()]);
        choose(&mut s, true);
        assert_eq!((s.licence.dialog, mode(&s)), (Some(Dialog::NoModel), Mode::Personal));
        s.shell.components = Some(vec!["speech".into(), "omnivoice".into(), "zonos".into()]);
        choose(&mut s, true);
        assert_eq!(mode(&s), ON);
    }

    #[test]
    fn moved_is_applied_after_the_book_ends() {
        for outcome in [Outcome::Moved, Outcome::Revoked] {
            let mut s = commercial();
            s.book.start_req = Some(1);
            answered(&mut s, ID, false, outcome.clone());
            settle(&mut s);
            assert_eq!((mode(&s), &s.licence.notice), (ON, &None));
            s.book.start_req = None;
            assert!(settle(&mut s));
            assert_eq!((mode(&s), &s.licence.notice), (Mode::Personal, &Some(outcome)));
            assert!(!s.licence.active && !s.licence.commercial);
            assert!(!settle(&mut s), "applied once");
        }
    }

    #[test]
    fn unreachable_changes_nothing() {
        for outcome in [Outcome::Unreachable("no network".into()), Outcome::NotAccepted] {
            let mut s = commercial();
            answered(&mut s, ID, false, outcome);
            assert!(!settle(&mut s));
            assert_eq!((mode(&s), &s.licence.notice), (ON, &None));
            assert!(s.licence.said.is_none() && s.shell.toasts.is_empty());
        }
    }

    #[test]
    fn an_answer_about_a_replaced_licence_is_dropped() {
        let mut s = commercial();
        answered(&mut s, "lic-0", false, Outcome::Moved);
        assert!(!settle(&mut s));
        assert_eq!(mode(&s), ON);
    }

    #[test]
    fn taking_the_licence_goes_on_to_the_switch() {
        let mut s = with_licence(false);
        choose(&mut s, true);
        s.licence.checking = true;
        answered(&mut s, ID, true, Outcome::Unreachable("no network".into()));
        assert!(!s.licence.checking);
        assert_eq!(s.licence.dialog, Some(Dialog::Move));
        assert_eq!(s.licence.said, Some(Said::key("licence.no_server")));
        answered(&mut s, ID, true, Outcome::Active);
        assert_eq!((s.licence.dialog, s.licence.active), (Some(Dialog::First), true));
        accept_rules(&mut s);
        assert_eq!(mode(&s), ON);
    }

    #[test]
    fn taking_it_with_the_dialog_closed_does_not_switch() {
        let mut s = with_licence(false);
        s.licence.rules_seen = true;
        answered(&mut s, ID, true, Outcome::Active);
        assert_eq!((s.licence.active, s.licence.dialog, mode(&s)), (true, None, Mode::Personal));
    }

    #[test]
    fn only_the_non_commercial_parts_are_greyed() {
        let (personal, s) = (state(), commercial());
        for id in ["omnivoice", "holos"] {
            assert_eq!(personal_only(&s, Item::Model(id)), Some(t("licence.why_model")), "{id}");
            assert_eq!(personal_only(&personal, Item::Model(id)), None, "{id}");
        }
        for id in ["auto", "voxcpm", "chatterbox", "zonos", "dots"] {
            assert_eq!(personal_only(&s, Item::Model(id)), None, "{id}");
        }
        for c in super::super::setuprun::COMPONENTS {
            let greyed = matches!(c.id, "omnivoice" | "ukrainian");
            assert_eq!(personal_only(&s, Item::Module(c.id)).is_some(), greyed, "{}", c.id);
            assert_eq!(personal_only(&personal, Item::Module(c.id)), None, "{}", c.id);
        }
    }

    #[test]
    fn a_saved_omnivoice_choice_reads_as_auto_and_comes_back() {
        use super::super::{book, design, redub, speak};
        let mut s = commercial();
        choose(&mut s, false);
        s.speak.model = "omnivoice".into();
        s.speak.exact_stress = true;
        speak::set_language(&mut s, "uk");
        let seen = |s: &mut AppState| {
            s.screen = Screen::Speak;
            s.book.shown = false;
            let speak = speak::model(s);
            let exact = (speak::exact_ukrainian(s), speak::exact_stress(s), book::preset(s, book::Job::Speak));
            s.book.shown = true;
            let book = speak::model(s);
            let edit = speak::model_for(s, &redub::speech_language(s).expect("Edit speaks a language"));
            let design = design::model(s).map(|m| m.id.clone()).unwrap_or_default();
            ([speak, book, edit, design], exact)
        };
        let before = seen(&mut s);
        assert_eq!(before.0, ["omnivoice"; 4]);
        assert!(before.1.0 && before.1.1 && before.1.2.contains("holos"), "{before:?}");
        choose(&mut s, true);
        let there = seen(&mut s);
        assert_eq!(there.0, ["auto", "auto", "auto", "voxcpm"]);
        assert!(!there.1.0 && !there.1.1 && !there.1.2.contains("holos"), "{there:?}");
        assert_eq!((s.speak.model.as_str(), s.speak.exact_stress), ("omnivoice", true));
        choose(&mut s, false);
        assert_eq!(seen(&mut s), before);
    }
}
