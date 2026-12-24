use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use mimvox_receivers::address::{self as pairing, Code};
use mimvox_receivers::firewall::{self, Allowed, Firewall};
use mimvox_receivers::receiver::{self as listener, Failure, Listen, Receiver, Status};
use mimvox_receivers::through::{self, Standing};
use mimvox_receivers::{PORT, code};
use rune::{Align, Anim, Cx, El, ScrollSpec, Spring, Transition, Tx, col, el, row, text};
use serde_json::{Value, json};

use super::components::{Button, Tone, badge, glass_card, icon_el, icons, segmented, segmented_fill_sized, switch};
use super::setuprun;
use super::shell::{self, EngineStatus};
use super::theme::{self, Palette, motion, radius, ty};
use super::voices::kit;
use super::{licence, modules, playbar, settings};
use crate::i18n::{t, tf};
use crate::state::{AppState, Screen};

const SETTINGS_KEY: &str = "receiver";
/// The other computer pauses between blocks: a sleep in such a pause would stop its book.
const AWAKE_AFTER_WORK_S: f64 = 10.0 * 60.0;
/// The status turns to Connected for a moment after every block.
const WORK_PAUSE_S: f64 = 5.0;
const ADDRESSES_SHOWN: usize = 4;
/// A receiver's setup leaves it out.
const SPEECH_RECOGNITION: &str = "runtime/models/whisper/large-v3-turbo.pt";
/// How long the copied address stays on the clipboard.
const COPY_CLEAR: Duration = Duration::from_secs(10 * 60);
const COPIED_S: f64 = 1.6;

pub struct ReceiverState {
    on: bool,
    unsaved: bool,
    address: Option<IpAddr>,
    addresses: Vec<IpAddr>,
    /// The code alone is shown, not the address.
    by_code: bool,
    looked: bool,
    code: Option<Code>,
    code_failed: bool,
    status: Status,
    confirm_new_code: bool,
    /// How often a new code was asked for in this run: each time turns the icon once more.
    renewed: u16,
    /// The copy icon is a tick until then, on the app's clock.
    copied_until: Option<f64>,
    /// A computer has connected at least once: a firewall whose rules cannot be read is not in the way.
    reached: bool,
    /// None until it was looked at.
    firewall: Option<Firewall>,
    /// The question of Windows is open.
    allowing: bool,
    /// The server where two computers in different networks find each other.
    meeting: Option<String>,
    /// When a block was last being made, on the app's clock.
    worked_at: Option<f64>,
}

impl Default for ReceiverState {
    fn default() -> Self {
        let real = !shell::headless_run() && !cfg!(test);
        let saved = real.then(|| super::onboarding::setting(SETTINGS_KEY)).flatten().unwrap_or_default();
        ReceiverState { meeting: through::meeting().filter(|_| real), ..ReceiverState::from_saved(&saved) }
    }
}

impl ReceiverState {
    fn from_saved(saved: &Value) -> ReceiverState {
        ReceiverState {
            on: saved["on"] == json!(true),
            unsaved: false,
            address: saved["address"].as_str().and_then(|a| a.parse().ok()),
            addresses: Vec::new(),
            by_code: saved["by_code"] == json!(true),
            looked: false,
            code: None,
            code_failed: false,
            status: Status::Off,
            confirm_new_code: false,
            renewed: 0,
            copied_until: None,
            reached: saved["reached"] == json!(true),
            firewall: None,
            allowing: false,
            meeting: None,
            worked_at: None,
        }
    }

    fn to_saved(&self) -> Value {
        json!({
            "on": self.on,
            "address": self.address.map(|a| a.to_string()),
            "by_code": self.by_code,
            "reached": self.reached,
        })
    }
}

/// The app is in receiver mode.
pub fn on(s: &AppState) -> bool {
    s.receiver.on
}

/// A code finds its computer without an address.
pub fn code_is_enough(s: &AppState) -> bool {
    s.receiver.meeting.is_some()
}

/// The parts of setup a receiver uses beside the engine: a host is in Commercial mode and sends no other model's work.
pub fn needs(id: &str) -> bool {
    licence::allowed(id) || id == "training"
}

/// What a part is for on this computer.
pub fn part_what(s: &AppState, c: &setuprun::Component) -> String {
    if on(s) && c.id == "training" { t("receiver.training_what") } else { c.what() }
}

pub fn working(s: &AppState) -> bool {
    match s.receiver.status {
        Status::Working { .. } => true,
        Status::Connected { .. } => worked_within(s, WORK_PAUSE_S),
        _ => false,
    }
}

fn worked_within(s: &AppState, seconds: f64) -> bool {
    s.receiver.worked_at.is_some_and(|at| s.shell.now < at + seconds)
}

fn choose(s: &mut AppState, on: bool) {
    if s.receiver.on == on {
        return;
    }
    s.receiver.on = on;
    s.receiver.unsaved = true;
    s.setup.left_out = if on { others() } else { setuprun::SetupRunState::default().left_out };
    setuprun::measure_again(s);
}

/// The model that Auto takes for most languages is ticked first; one is enough to help.
fn others() -> Vec<String> {
    const FIRST: &str = "zonos";
    let parts = setuprun::COMPONENTS.iter().map(|c| c.id);
    parts.filter(|id| !["speech", FIRST].contains(id)).map(str::to_owned).collect()
}

/// The app starts in the mode it was closed in.
pub fn restore(s: &mut AppState) {
    if on(s) {
        s.setup.left_out = others();
        if s.screen != Screen::Onboarding {
            s.screen = Screen::Receiver;
        }
    }
}

fn cannot_turn_on(s: &AppState) -> Option<String> {
    // The queue's text is read to its end; the next one waits until the mode is left.
    modules::busy_job(s).filter(|_| !modules::only_an_item(s))
}

fn turn_on(s: &mut AppState) {
    if cannot_turn_on(s).is_some() {
        return;
    }
    s.receiver.on = true;
    s.receiver.unsaved = true;
    playbar::close(s);
    settings::close(s);
    shell::set_screen(s, Screen::Receiver);
}

fn leave(s: &mut AppState) {
    s.receiver.on = false;
    s.receiver.unsaved = true;
    s.receiver.confirm_new_code = false;
    s.receiver.worked_at = None;
    settings::close(s);
    shell::set_screen(s, if s.shell.voices.is_empty() { Screen::Voices } else { Screen::Speak });
    let reads = s.speak.is_generating();
    if !s.shell.scripted() && !reads && !s.shell.data_dir.join(SPEECH_RECOGNITION).is_file() {
        setuprun::update_runtime(s);
    }
}

fn save(s: &mut AppState) {
    s.receiver.unsaved = false;
    super::onboarding::save_setting(SETTINGS_KEY, s.receiver.to_saved());
}

/// The network may be another one than when the window was last looked at.
pub fn on_focus(s: &mut AppState) {
    if on(s) && s.receiver.looked {
        s.receiver.addresses = listener::own_addresses();
        look_at_firewall();
    }
}

fn look_at_firewall() {
    std::thread::spawn(|| {
        let found = firewall::look(PORT);
        super::events::post(move |s| s.receiver.firewall = Some(found));
    });
}

fn allow(s: &mut AppState) {
    if s.shell.scripted() || std::mem::replace(&mut s.receiver.allowing, true) {
        return;
    }
    std::thread::spawn(|| {
        let allowed = firewall::allow(PORT);
        let found = firewall::look(PORT);
        super::events::post(move |s| {
            s.receiver.allowing = false;
            s.receiver.firewall = Some(found);
            if allowed != Allowed::Refused && found == Firewall::Windows {
                shell::toast(s, Tone::Danger, t("receiver.firewall_failed"));
            }
        });
    });
}

fn open_settings(s: &AppState, found: Firewall) {
    if !s.shell.scripted() {
        std::thread::spawn(move || {
            if let Err(e) = firewall::open_settings(found) {
                eprintln!("mimvox: cannot open the settings of the system: {e}");
            }
        });
    }
}

fn standing(s: &AppState) -> Option<Standing> {
    match s.receiver.status {
        Status::Listening(_, standing) => standing,
        _ => None,
    }
}

/// What the firewall keeps out, while nobody is connected and there is no way around it.
fn blocked(s: &AppState) -> Option<Firewall> {
    if matches!(standing(s), Some(Standing::Asking | Standing::Known)) {
        return None;
    }
    match s.receiver.firewall? {
        Firewall::Open | Firewall::Unknown => None,
        Firewall::Linux if s.receiver.reached => None,
        blocks => Some(blocks),
    }
}

fn wanted(s: &AppState) -> bool {
    on(s)
        && s.onboarding.runtime_present
        && !licence::reading(s)
        && !matches!(s.shell.engine, EngineStatus::Idle)
        && super::api::blocked(s).is_none()
}

/// True when what the window shows changed.
pub fn settle(s: &mut AppState, tx: &mut Tx) -> bool {
    let mut changed = false;
    if on(s) && s.screen == Screen::Onboarding && s.onboarding.runtime_present && !setuprun::running(s) {
        shell::set_screen(s, Screen::Receiver);
        changed = true;
    }
    if let Some(until) = s.receiver.copied_until {
        if s.shell.now < until {
            tx.wake_at(until);
        } else {
            s.receiver.copied_until = None;
            tx.animated();
            changed = true;
        }
    }
    if s.shell.scripted() {
        return changed;
    }
    if !s.receiver.reached && matches!(s.receiver.status, Status::Connected { .. } | Status::Working { .. }) {
        s.receiver.reached = true;
        s.receiver.unsaved = true;
    }
    // Before setup the data folder may still become another one.
    if s.receiver.unsaved && s.onboarding.runtime_present {
        save(s);
    }
    let wanted = wanted(s);
    if wanted && !s.receiver.looked {
        s.receiver.looked = true;
        s.receiver.addresses = listener::own_addresses();
        look_at_firewall();
        changed = true;
    }
    if wanted && s.receiver.code.is_none() && !s.receiver.code_failed {
        match code::load_or_create(&s.shell.data_dir) {
            Ok(code) => s.receiver.code = Some(code),
            Err(e) => {
                super::errors::logged(&t("receiver.code_unsaved"), e);
                s.receiver.code_failed = true;
            }
        }
        changed = true;
    }
    apply(s, s.receiver.code.clone().filter(|_| wanted));
    keep_awake(s, tx);
    changed
}

fn keep_awake(s: &mut AppState, tx: &mut Tx) {
    let now = s.shell.now;
    if matches!(s.receiver.status, Status::Working { .. }) {
        s.receiver.worked_at = Some(now);
    }
    let ends = s.receiver.worked_at.map(|at| [at + WORK_PAUSE_S, at + AWAKE_AFTER_WORK_S]);
    if let Some(next) = ends.into_iter().flatten().find(|end| *end > now) {
        tx.wake_at(next);
    }
    s.shell.work.lending = worked_within(s, AWAKE_AFTER_WORK_S);
}

struct Hosting {
    rt: tokio::runtime::Runtime,
    receiver: Receiver,
    name: String,
    applied: Option<Listen>,
}

static HOSTING: Mutex<Option<Hosting>> = Mutex::new(None);

/// Listens with `code`; `None` stops it.
fn apply(s: &AppState, code: Option<Code>) {
    let mut hosting = HOSTING.lock().unwrap_or_else(|e| e.into_inner());
    if hosting.is_none() {
        if code.is_none() {
            return;
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("mimvox-receiver")
            .enable_all()
            .build();
        let rt = match rt {
            Ok(rt) => rt,
            Err(e) => {
                super::errors::logged(&t("receiver.start_failed"), e);
                super::events::post(|s| s.receiver.status = Status::Failed(Failure::PortUnusable(PORT)));
                return;
            }
        };
        let report = |status| super::events::post(move |s| s.receiver.status = status);
        let receiver = Receiver::start(rt.handle(), s.api.hub.clone(), report);
        *hosting = Some(Hosting { rt, receiver, name: listener::computer_name(), applied: None });
    }
    if let Some(h) = hosting.as_mut() {
        let data_dir = s.shell.data_dir.clone();
        let (name, meeting) = (h.name.clone(), s.receiver.meeting.clone());
        let want = code.map(|code| Listen { port: PORT, code, name, data_dir, meeting });
        if h.applied != want {
            h.applied = want.clone();
            h.receiver.apply(want);
        }
    }
}

/// Listening ends with the app.
pub fn stop_on_exit() {
    let hosting = HOSTING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(Hosting { rt, receiver, .. }) = hosting {
        drop(receiver);
        rt.block_on(through::left());
        rt.shutdown_timeout(Duration::from_secs(1));
    }
}

fn try_again(s: &mut AppState) {
    s.receiver.code_failed = false;
    s.receiver.looked = false;
    if matches!(s.receiver.status, Status::Failed(_)) {
        // `settle` starts it anew.
        s.receiver.status = Status::Off;
        apply(s, None);
    }
}

/// Those to choose from. A computer has several IPv6 addresses, and most change by themselves.
fn addresses(s: &AppState) -> Vec<IpAddr> {
    let all = &s.receiver.addresses;
    let short: Vec<_> = all.iter().copied().filter(IpAddr::is_ipv4).take(ADDRESSES_SHOWN).collect();
    if short.is_empty() { all.iter().copied().take(1).collect() } else { short }
}

/// The address chosen, while this computer has it; else the best one.
fn address(s: &AppState) -> Option<IpAddr> {
    let shown = addresses(s);
    s.receiver.address.filter(|a| shown.contains(a)).or(shown.first().copied())
}

fn line(s: &AppState) -> Option<String> {
    Some(pairing::line(&address(s)?.to_string(), PORT, s.receiver.code.as_ref()?))
}

/// The code without an address is shown.
fn by_code(s: &AppState) -> bool {
    s.receiver.by_code && code_is_enough(s)
}

/// The line to enter on the other computer.
fn shown_line(s: &AppState) -> Option<String> {
    if by_code(s) { s.receiver.code.as_ref().map(Code::grouped) } else { line(s) }
}

fn copy(s: &mut AppState, tx: &mut Tx) {
    if let Some(line) = shown_line(s) {
        let _ = tx.copy_secret(line, COPY_CLEAR);
        let until = tx.clock().max(s.shell.now) + COPIED_S;
        s.receiver.copied_until = Some(until);
        tx.wake_at(until);
    }
}

fn new_code(s: &mut AppState) {
    s.receiver.confirm_new_code = false;
    s.receiver.renewed = s.receiver.renewed.wrapping_add(1);
    s.receiver.copied_until = None;
    if s.shell.scripted() {
        return;
    }
    match code::rotate(&s.shell.data_dir) {
        Ok(code) => {
            s.receiver.code = Some(code);
            let made = if by_code(s) { t("receiver.code_made") } else { t("receiver.new_code_made") };
            shell::toast(s, Tone::Success, made);
        }
        Err(e) => shell::toast(s, Tone::Danger, super::errors::logged(&t("receiver.code_unsaved"), e)),
    }
}

/// The switch in Settings > General.
pub fn settings_row(s: &AppState, p: Palette) -> Option<El> {
    let on = on(s);
    let why = if on { None } else { cannot_turn_on(s) };
    let toggle =
        switch(
            p,
            "receiver-on",
            &t("receiver.turn_on"),
            on,
            why.is_none(),
            move |s: &mut AppState| {
                if on { leave(s) } else { turn_on(s) }
            },
        );
    let detail = why.unwrap_or_else(|| t("receiver.turn_on_detail"));
    Some(settings::setting_row(p, &t("receiver.turn_on"), &detail, toggle))
}

/// First setup: what this computer is for.
pub fn setup_choice(s: &AppState, p: Palette) -> Option<El> {
    if s.onboarding.runtime_present || s.setup.phase != setuprun::Phase::Idle {
        return None;
    }
    let option = |key: &'static str, glyph, title: String, what: String, choice: bool| {
        let on = on(s) == choice;
        let mark = el().size(44.0, 44.0).radius(radius::CARD).continuous_corners().center();
        let mark = mark.fill(p.accent.alpha(if on { 0.22 } else { 0.08 }));
        col()
            .key(key)
            .role("radio")
            .label(title.clone())
            .checked(on)
            .focusable(true)
            .w(0.0)
            .grow(1.0)
            .gap(12.0)
            .padding(18.0)
            .radius(radius::CARD)
            .continuous_corners()
            .fill(if on { p.accent.alpha(0.1) } else { p.well })
            .border(if on { 2.0 } else { 1.0 }, if on { p.accent } else { p.well_rim })
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut AppState| choose(s, choice))
            .child(mark.child(icon_el(glyph, 22.0, if on { p.accent } else { p.text_dim })))
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(text(title).font(ty::EDITOR).color(p.text).wrap())
                    .child(text(what).font(ty::BODY).color(p.text_dim).wrap()),
            )
    };
    let mine = option("use-normal", &icons::MIC, t("receiver.setup_normal"), t("receiver.setup_normal_what"), false);
    let help = option("use-receiver", &icons::COMPUTERS, t("receiver.setup_help"), t("receiver.setup_help_what"), true);
    Some(row().key("setup-use").role("radiogroup").w_full().gap(14.0).items_stretch().child(mine).child(help))
}

/// What is between the two computers.
#[derive(Clone, Copy, PartialEq)]
enum Link {
    Wave,
    Quiet,
    Dots,
    Broken(Tone),
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Nothing,
    TryAgain,
    Allow,
    Settings(Firewall),
}

struct Look {
    link: Link,
    title: String,
    detail: String,
    act: Act,
}

fn firewall_look(found: Firewall) -> Look {
    let blocks =
        |detail: String, act| Look { link: Link::Broken(Tone::Warning), title: t("receiver.firewall"), detail, act };
    match found {
        Firewall::WindowsPublic => blocks(t("receiver.firewall_public"), Act::Settings(found)),
        Firewall::Mac => blocks(t("receiver.firewall_mac"), Act::Settings(found)),
        Firewall::Linux => {
            let look = blocks(tf("receiver.firewall_linux", &[("port", &PORT)]), Act::Nothing);
            Look { title: t("receiver.firewall_on"), ..look }
        }
        _ => blocks(t("receiver.firewall_windows"), Act::Allow),
    }
}

fn look(s: &AppState) -> Look {
    let said = |link, title: String| Look { link, title, detail: t("receiver.leave_open"), act: Act::Nothing };
    let broken =
        |tone, title: String, detail: String| Look { link: Link::Broken(tone), title, detail, act: Act::TryAgain };
    let failed = |detail| broken(Tone::Danger, t("receiver.cannot_connect"), detail);
    if s.receiver.code_failed {
        return failed(t("receiver.code_unsaved"));
    }
    if matches!(s.shell.engine, EngineStatus::Stopped { .. } | EngineStatus::Unavailable { .. })
        && !setuprun::running(s)
    {
        let look = broken(Tone::Danger, t("receiver.not_ready"), t("receiver.not_ready_detail"));
        return Look { act: Act::Nothing, ..look };
    }
    match &s.receiver.status {
        Status::Failed(Failure::PortInUse(_)) => failed(t("receiver.port_in_use")),
        Status::Failed(Failure::PortDenied(_)) => failed(t("receiver.port_denied")),
        Status::Failed(Failure::PortUnusable(_)) => failed(t("receiver.start_failed")),
        Status::Working { name } | Status::Connected { name } if working(s) => {
            said(Link::Wave, tf("receiver.working", &[("name", name)]))
        }
        Status::Connected { name } => said(Link::Quiet, tf("receiver.connected", &[("name", name)])),
        Status::Listening(..) if address(s).is_none() => {
            broken(Tone::Warning, t("receiver.no_network"), t("receiver.no_network_detail"))
        }
        Status::Listening(..) if let Some(found) = blocked(s) => firewall_look(found),
        Status::Listening(..) if matches!(s.shell.engine, EngineStatus::Ready { .. }) => {
            said(Link::Dots, t("receiver.waiting"))
        }
        _ => said(Link::Dots, t("receiver.getting_ready")),
    }
}

const TILE: f32 = 76.0;

fn computer(p: Palette, key: &str, glyph: &'static rune::Icon, name: String, detail: String, there: bool) -> El {
    let tile = glass_card(p).size(TILE, TILE).radius(20.0).center();
    let tile = tile.child(icon_el(glyph, 34.0, if there { p.accent } else { p.text_faint }));
    let centred = |said: String, font, color| text(said).font(font).color(color).align(Align::Center).wrap();
    col().key(key).w(210.0).gap(10.0).items_center().child(if there { tile } else { tile.opacity(0.55) }).child(
        col()
            .w_full()
            .gap(2.0)
            .items_center()
            .child(centred(name, ty::TITLE, if there { p.text } else { p.text_dim }))
            .children((!detail.is_empty()).then(|| centred(detail, ty::CAPTION, p.text_dim))),
    )
}

fn link_el(p: Palette, link: Link) -> El {
    const BARS: [f32; 13] = [6.0, 12.0, 20.0, 14.0, 28.0, 18.0, 36.0, 18.0, 28.0, 14.0, 20.0, 12.0, 6.0];
    const PASS: rune::Cycle = rune::Cycle {
        period: 1.6,
        phase: 0.0,
        stops: &[(0.0, 0.3), (0.2, 1.0), (0.5, 0.3), (1.0, 0.3)],
        still: 0.8,
        fps: 15.0,
    };
    let between = row().key("receiver-link").a11y_hidden().w(130.0).h(TILE).center();
    match link {
        Link::Wave => between.gap(5.0).children(BARS.iter().enumerate().map(|(i, h)| {
            let phase = i as f32 / BARS.len() as f32;
            el().size(3.0, *h).radius(1.5).fill(p.accent).cycle(rune::Cycle { phase, ..PASS })
        })),
        Link::Quiet => between.child(el().size(118.0, 2.0).radius(1.0).fill(p.accent.alpha(0.6))),
        Link::Dots => between.gap(8.0).children((0..10).map(|_| el().size(4.0, 4.0).radius(2.0).fill(p.text_faint))),
        Link::Broken(tone) => between.child(icon_el(&icons::ALERT, 44.0, tone.color(p))),
    }
}

fn status(s: &AppState, p: Palette) -> El {
    let look = look(s);
    let card = s.onboarding.device.as_ref().map(|d| {
        let no_card = super::onboarding::backend(s) == Some("cpu");
        if no_card { t("receiver.no_card") } else { d.name.clone().unwrap_or_default() }
    });
    let (name, detail, there) = match &s.receiver.status {
        Status::Connected { name } | Status::Working { name } => (name.clone(), String::new(), true),
        _ if look.link == Link::Dots => (t("receiver.other_computer"), t("receiver.waiting_short"), false),
        _ => (t("receiver.other_computer"), String::new(), false),
    };
    let this =
        computer(p, "receiver-this", &icons::COMPUTER, t("receiver.this_computer"), card.unwrap_or_default(), true);
    let pair = row().items_start().child(this).child(link_el(p, look.link)).child(computer(
        p,
        "receiver-other",
        &icons::LAPTOP,
        name,
        detail,
        there,
    ));
    let act = match look.act {
        Act::Nothing => None,
        Act::TryAgain => {
            let again = Button::new(t("receiver.try_again")).primary().icon(&icons::REFRESH).key("receiver-retry");
            Some(again.on_press(try_again).build(p))
        }
        Act::Allow => {
            let allowing = Button::new(t("receiver.firewall_allow")).primary().key("receiver-allow");
            Some(allowing.disabled(s.receiver.allowing).on_press(allow).build(p))
        }
        Act::Settings(found) => {
            let open = Button::new(t("receiver.firewall_settings")).primary().key("receiver-settings");
            Some(open.on_press(move |s| open_settings(s, found)).build(p))
        }
    };
    let said = col()
        .key("receiver-status")
        .role("status")
        .label(look.title.clone())
        .w_full()
        .gap(6.0)
        .items_center()
        .child(text(look.title).font(ty::DISPLAY).color(p.text).align(Align::Center).wrap())
        .child(text(look.detail).font(ty::BODY).color(p.text_dim).align(Align::Center).wrap());
    col().w_full().gap(18.0).items_center().child(pair).child(said).children(act)
}

fn caption(p: Palette, said: String) -> El {
    text(said).font(ty::CAPTION).color(p.text_dim).wrap()
}

fn address_card(s: &AppState, p: Palette) -> Option<El> {
    let by_code = by_code(s);
    let line = text(shown_line(s)?)
        .key(if by_code { "receiver-code" } else { "receiver-address" })
        .font(ty::NUM)
        .color(p.text)
        .wrap();
    let line = row()
        .key(format!("receiver-line-{}-{by_code}", s.receiver.renewed))
        .grow(1.0)
        .min_w(0.0)
        .transition(Transition::offset(0.0, 8.0).combined(Transition::opacity()))
        .transition_motion(motion::SOFT, Anim::INSTANT)
        .child(line);
    let well = row()
        .key("receiver-address-well")
        .w_full()
        .min_h(40.0)
        .pl(14.0)
        .pr(5.0)
        .py(4.0)
        .gap(2.0)
        .center_y()
        .radius(radius::CONTROL)
        .fill(p.well)
        .border(1.0, p.well_rim)
        .child(line)
        .child(renew_button(s, p))
        .child(copy_button(s, p));
    let head = if code_is_enough(s) {
        let (address, code) = (t("receiver.by_address"), t("receiver.by_code"));
        let pick = |s: &mut AppState, i| {
            s.receiver.by_code = i == 1;
            s.receiver.copied_until = None;
            s.receiver.unsaved = true;
        };
        let tabs =
            segmented_fill_sized(p, "receiver-way", &[&address, &code], &[], usize::from(by_code), true, 36.0, pick);
        row().w_full().pb(8.0).child(tabs)
    } else {
        row().w_full().child(text(t("receiver.address")).font(ty::TITLE).color(p.text).wrap())
    };
    let said = |said: String, id: &str, color| text(said).key(id).font(ty::BODY).color(color).wrap();
    // What to allow in a firewall comes first, and the page stays in view.
    let way = if blocked(s).is_some() || !code_is_enough(s) {
        None
    } else if !by_code {
        Some(said(t("receiver.by_address_detail"), "receiver-by-address", p.text))
    } else if standing(s) == Some(Standing::NoAnswer) {
        Some(said(t("receiver.no_server"), "receiver-no-server", p.warn))
    } else {
        Some(said(t("receiver.by_code_detail"), "receiver-by-code", p.text))
    };
    let mut card = kit::card(&p).key("receiver-address-card").gap(8.0).child(head).children(way).child(well);
    if look(s).link == Link::Dots || matches!(s.receiver.status, Status::Listening(..)) {
        let how = if by_code { t("receiver.enter_code") } else { t("receiver.waiting_detail") };
        card = card.child(said(how, "receiver-how", p.text_dim));
    }
    if s.receiver.confirm_new_code {
        card = card.child(new_code_ask(s, p));
    }
    let shown = addresses(s);
    if !by_code && shown.len() > 1 {
        let names: Vec<String> = shown.iter().map(IpAddr::to_string).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let at = address(s).and_then(|now| shown.iter().position(|a| *a == now)).unwrap_or(0);
        let pick = segmented(p, "receiver-which", &names, at, move |s: &mut AppState, i| {
            s.receiver.address = shown.get(i).copied();
            s.receiver.unsaved = true;
        });
        let which = caption(p, t("receiver.which_address")).w(260.0).grow(1.0);
        card = card.child(row().w_full().gap(12.0).center_y().flex_wrap().child(pick).child(which));
    }
    Some(card.child(caption(p, if by_code { t("receiver.code_detail") } else { t("receiver.address_detail") })))
}

/// A button of the address field: an icon alone, named by its tooltip.
fn field_button(p: Palette, key: &str, name: String, icon: El) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(name.clone())
        .help(name)
        .size(30.0, 30.0)
        .radius(radius::CONTROL - 2.0)
        .center()
        .motion(motion::UI)
        .hover(p.glass_hover)
        .press(p.glass_press)
        .focusable(true)
        .child(icon)
}

/// Its arrow makes half a turn with the question and the other half with the new code.
fn renew_button(s: &AppState, p: Palette) -> El {
    let turns = f32::from(s.receiver.renewed) + if s.receiver.confirm_new_code { 0.5 } else { 0.0 };
    let icon = icon_el(&icons::REFRESH, 18.0, if s.receiver.confirm_new_code { p.accent } else { p.text_dim })
        .key("receiver-new-code-icon")
        .rotate(turns * std::f32::consts::TAU)
        .rotate_motion(Spring::new(0.6, 0.15));
    field_button(p, "receiver-new-code", t("receiver.new_code"), icon)
        .on_press(|s: &mut AppState| s.receiver.confirm_new_code = !s.receiver.confirm_new_code)
}

fn copy_button(s: &AppState, p: Palette) -> El {
    let (key, name, icon) = match (s.receiver.copied_until.is_some(), by_code(s)) {
        (false, _) => ("receiver-copy-icon", t("receiver.copy"), icon_el(&icons::COPY, 18.0, p.accent)),
        (true, true) => ("receiver-copied-icon", t("receiver.code_copied"), icon_el(&icons::CHECK, 18.0, p.ok)),
        (true, false) => ("receiver-copied-icon", t("receiver.copied"), icon_el(&icons::CHECK, 18.0, p.ok)),
    };
    let icon = icon
        .key(key)
        .transition(Transition::scale(0.4).combined(Transition::opacity()))
        .transition_motion(motion::BOUNCY, Anim::INSTANT);
    let fill = if s.receiver.copied_until.is_some() { p.ok.alpha(0.16) } else { p.accent.alpha(0.14) };
    field_button(p, "receiver-copy", name, icon).fill(fill).on_press_tx(copy)
}

fn new_code_ask(s: &AppState, p: Palette) -> El {
    let ask = if by_code(s) { t("receiver.code_changes") } else { t("receiver.new_code_ask") };
    let keep = Button::new(t("receiver.keep_code")).small().key("receiver-keep-code");
    let make = Button::new(t("receiver.new_code")).small().danger().key("receiver-new-code-yes");
    row()
        .key("receiver-new-code-ask")
        .w_full()
        .gap(8.0)
        .center_y()
        .padding(10.0)
        .radius(radius::CONTROL)
        .fill(p.warn.alpha(0.1))
        .border(1.0, p.warn.alpha(0.35))
        .child(text(ask).font(ty::BODY).color(p.text).wrap().grow(1.0).min_w(0.0))
        .child(keep.on_press(|s| s.receiver.confirm_new_code = false).build(p))
        .child(make.on_press(new_code).build(p))
}

fn models_card(s: &AppState, p: Palette) -> El {
    let useful = || setuprun::COMPONENTS.iter().filter(|c| licence::allowed(c.id));
    let models: Vec<El> = useful()
        .filter(|c| modules::status(s, c.id) == modules::Status::On)
        .map(|c| badge(p, &c.label(), Tone::Neutral))
        .collect();
    let none = models.is_empty().then(|| {
        let names: Vec<String> = useful().map(|c| c.label()).collect();
        text(tf("receiver.no_model", &[("models", &names.join(", "))])).font(ty::BODY).color(p.warn).wrap().pt(8.0)
    });
    let change = Button::new(t("settings.modules")).small().key("receiver-modules").on_press_tx(settings::open_modules);
    kit::card(&p)
        .key("receiver-models")
        .child(
            row()
                .w_full()
                .gap(14.0)
                .center_y()
                .child(text(t("receiver.models")).font(ty::TITLE).color(p.text))
                .child(row().w(0.0).grow(1.0).gap(8.0).flex_wrap().children(models))
                .child(change.build(p)),
        )
        .children(none)
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = theme::palette(s, cx);
    let leave = Button::new(t("receiver.leave")).secondary().key("receiver-leave").on_press(leave).build(p);
    let page = col().w_full().max_w(660.0).gap(14.0).items_center().child(status(s, p));
    let page = page.children(address_card(s, p)).child(models_card(s, p));
    // The room left over goes above and below.
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .px(28.0)
        .py(14.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(el().key("receiver-above").grow(1.0))
        .child(page.child(leave))
        .child(el().key("receiver-below").grow(1.0))
}

fn scene(s: &mut AppState, status: Status) {
    super::settings::demo_state(s);
    s.receiver.on = true;
    s.screen = Screen::Receiver;
    s.onboarding.device = super::onboarding::device("cuda", "NVIDIA GeForce RTX 4070", 12.0);
    s.shell.components = Some(["speech", "zonos", "voxcpm", "chatterbox", "qwen"].map(str::to_owned).to_vec());
    s.shell.components_off = Vec::new();
    s.receiver.code = Code::parse("0123456789ABCDEFGHJKMNPQRS").ok();
    s.receiver.addresses = vec![IpAddr::from([192, 168, 1, 23])];
    s.receiver.status = status;
}

fn listening() -> Status {
    Status::Listening(([0, 0, 0, 0], PORT).into(), None)
}

pub fn demo_code(s: &mut AppState) {
    s.receiver.meeting = Some("meeting".into());
}

fn found_by_code(s: &mut AppState, standing: Standing) {
    demo_code(s);
    s.receiver.status = Status::Listening(([0, 0, 0, 0], PORT).into(), Some(standing));
}

fn scene_waiting(s: &mut AppState) {
    scene(s, listening());
}

fn scene_addresses(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.addresses.extend([IpAddr::from([10, 8, 0, 2]), IpAddr::from([100, 101, 102, 103])]);
}

fn scene_code(s: &mut AppState) {
    scene_waiting(s);
    found_by_code(s, Standing::Known);
}

fn scene_copied(s: &mut AppState) {
    scene_by_code(s);
    s.receiver.copied_until = Some(f64::MAX);
}

fn scene_code_addresses(s: &mut AppState) {
    scene_addresses(s);
    found_by_code(s, Standing::Known);
}

fn scene_by_code(s: &mut AppState) {
    scene_code(s);
    s.receiver.by_code = true;
}

fn scene_no_server(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.by_code = true;
    found_by_code(s, Standing::NoAnswer);
}

fn scene_code_firewall(s: &mut AppState) {
    scene_firewall(s);
    found_by_code(s, Standing::Blocked);
}

fn scene_new_code(s: &mut AppState) {
    scene(s, Status::Connected { name: "Anna's laptop".into() });
    s.receiver.confirm_new_code = true;
}

fn scene_connected(s: &mut AppState) {
    scene(s, Status::Connected { name: "Anna's laptop".into() });
}

fn scene_working(s: &mut AppState) {
    scene(s, Status::Working { name: "Anna's laptop".into() });
}

fn scene_getting_ready(s: &mut AppState) {
    scene_waiting(s);
    s.shell.set_engine(EngineStatus::Starting { since: 0.0 });
}

fn scene_engine_stopped(s: &mut AppState) {
    scene_waiting(s);
    s.shell.set_engine(EngineStatus::Stopped { code: Some(1), detail: Default::default() });
}

fn scene_no_network(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.addresses.clear();
}

fn scene_firewall(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.firewall = Some(Firewall::Windows);
}

fn scene_firewall_public(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.firewall = Some(Firewall::WindowsPublic);
}

fn scene_firewall_mac(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.firewall = Some(Firewall::Mac);
}

fn scene_firewall_linux(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.firewall = Some(Firewall::Linux);
}

fn scene_port_taken(s: &mut AppState) {
    scene(s, Status::Failed(Failure::PortInUse(PORT)));
}

fn scene_port_denied(s: &mut AppState) {
    scene(s, Status::Failed(Failure::PortDenied(PORT)));
}

fn scene_start_failed(s: &mut AppState) {
    scene(s, Status::Failed(Failure::PortUnusable(PORT)));
}

fn scene_code_unsaved(s: &mut AppState) {
    scene_waiting(s);
    s.receiver.code_failed = true;
}

fn scene_no_card(s: &mut AppState) {
    scene_waiting(s);
    s.onboarding.device = super::onboarding::device("cpu", "CPU", 0.0);
}

fn scene_no_model(s: &mut AppState) {
    scene_waiting(s);
    s.shell.components = Some(["speech", "omnivoice"].map(str::to_owned).to_vec());
}

fn scene_modules(s: &mut AppState) {
    scene_waiting(s);
    settings::demo_modules(s);
}

fn scene_setup(s: &mut AppState) {
    super::onboarding::base(s);
    choose(s, true);
}

pub fn scenes() -> &'static [super::Scene] {
    &[
        ("receiver_setup", scene_setup),
        ("receiver_waiting", scene_waiting),
        ("receiver_addresses", scene_addresses),
        ("receiver_code", scene_code),
        ("receiver_by_code", scene_by_code),
        ("receiver_copied", scene_copied),
        ("receiver_code_addresses", scene_code_addresses),
        ("receiver_no_server", scene_no_server),
        ("receiver_code_firewall", scene_code_firewall),
        ("receiver_new_code", scene_new_code),
        ("receiver_connected", scene_connected),
        ("receiver_working", scene_working),
        ("receiver_getting_ready", scene_getting_ready),
        ("receiver_engine_stopped", scene_engine_stopped),
        ("receiver_no_network", scene_no_network),
        ("receiver_firewall", scene_firewall),
        ("receiver_firewall_public", scene_firewall_public),
        ("receiver_firewall_mac", scene_firewall_mac),
        ("receiver_firewall_linux", scene_firewall_linux),
        ("receiver_port_taken", scene_port_taken),
        ("receiver_port_denied", scene_port_denied),
        ("receiver_start_failed", scene_start_failed),
        ("receiver_code_unsaved", scene_code_unsaved),
        ("receiver_no_card", scene_no_card),
        ("receiver_no_model", scene_no_model),
        ("receiver_modules", scene_modules),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::EngineMsg;
    use crate::engine::protocol::Event;
    use crate::ui::{queue, speak};

    fn keys(s: AppState) -> Vec<String> {
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let text = rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans"));
        let env = rune::runtime::Env::new(true, 1.0);
        let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, (1040.0, 700.0), env, text);
        rt.frame(0.0);
        rt.elements().iter().filter_map(|e| e.key.clone()).collect()
    }

    fn has(keys: &[String], key: &str) -> bool {
        keys.iter().any(|k| k == key)
    }

    #[test]
    fn the_mode_and_the_address_are_the_same_after_a_restart() {
        let saved = json!({ "on": true, "address": "192.168.1.23", "by_code": true, "reached": true });
        assert_eq!(ReceiverState::from_saved(&saved).to_saved(), saved);
        let new = ReceiverState::from_saved(&Value::Null);
        assert!(!new.on && new.address.is_none());

        let mut s = AppState { screen: Screen::Speak, ..AppState::default() };
        restore(&mut s);
        assert_eq!(s.screen, Screen::Speak);
        s.receiver = ReceiverState::from_saved(&saved);
        restore(&mut s);
        assert_eq!(s.screen, Screen::Receiver);
    }

    #[test]
    fn first_setup_of_a_receiver_offers_what_helps_and_ticks_one_model() {
        let mut s = AppState::default();
        super::super::onboarding::base(&mut s);
        let normal = s.setup.left_out.clone();
        choose(&mut s, true);
        let ticked = |s: &AppState| -> Vec<&str> {
            setuprun::COMPONENTS.iter().map(|c| c.id).filter(|id| !s.setup.left_out.iter().any(|x| x == id)).collect()
        };
        assert_eq!(ticked(&s), ["speech", "zonos"]);
        let offered: Vec<_> = setuprun::COMPONENTS.iter().map(|c| c.id).filter(|id| needs(id)).collect();
        assert_eq!(offered, ["voxcpm", "chatterbox", "zonos", "dots", "qwen", "training"]);
        choose(&mut s, false);
        assert_eq!(s.setup.left_out, normal);
    }

    #[test]
    fn the_mode_has_one_page_and_can_be_left() {
        let mut s = AppState::default();
        scene_waiting(&mut s);
        shell::set_screen(&mut s, Screen::Speak);
        assert_eq!(s.screen, Screen::Receiver);
        settings::open(&mut s);
        let shown = keys(s);
        for key in ["receiver-address", "settings-general", "settings-modules"] {
            assert!(has(&shown, key), "{key}");
        }
        for key in ["tab-strip", "voice-pill", "settings-api", "settings-licence"] {
            assert!(!has(&shown, key), "{key}");
        }
        let mut s = AppState::default();
        scene_waiting(&mut s);
        leave(&mut s);
        assert!(!on(&s));
        assert_ne!(s.screen, Screen::Receiver);
        assert!(has(&keys(s), "tab-strip"));
    }

    fn texts(s: &AppState) -> Vec<(u64, queue::Status)> {
        s.queue.items.iter().filter(|i| i.id > 3).map(|i| (i.id, i.status)).collect()
    }

    fn done(s: &mut AppState) {
        let data = json!({ "path": "/o/a.wav", "duration_s": 1.0 });
        let event = Event { event: "tts.done".into(), job: Some("job1".into()), data };
        speak::on_engine(s, &EngineMsg::Event(event));
    }

    #[test]
    fn the_text_being_read_ends_and_the_others_wait_until_the_mode_is_left() {
        use queue::Status::{Done, Running, Waiting};
        let mut s = AppState::default();
        queue::view::scene_mixed(&mut s);
        s.shell.set_engine(EngineStatus::Ready { device: None, tts: Some("ready".into()), rvc: Some("ready".into()) });
        s.shell.asked = Some(Vec::new());
        s.playbar.listening = true;
        turn_on(&mut s);
        assert_eq!((on(&s), s.screen), (true, Screen::Receiver));
        assert_eq!(texts(&s), [(4, Running), (5, Waiting), (6, Waiting)]);
        done(&mut s);
        assert!(!queue::pump(&mut s));
        assert_eq!(texts(&s), [(4, Done), (5, Waiting), (6, Waiting)]);
        assert!(s.playbar.now.is_none(), "nothing plays while this computer helps");
        assert_eq!(s.shell.asked.as_ref().unwrap().len(), 0);

        leave(&mut s);
        assert!(queue::pump(&mut s));
        assert_eq!(texts(&s), [(4, Done), (5, Running), (6, Waiting)]);
    }

    #[test]
    fn a_waiting_book_starts_only_when_the_mode_is_left() {
        let mut s = AppState::default();
        crate::ui::all_scenes().iter().find(|(name, _)| *name == "queue_books").unwrap().1(&mut s);
        s.book.project = None;
        s.queue.items.retain(|i| i.book.is_some() && i.status == queue::Status::Waiting);
        s.shell.asked = Some(Vec::new());
        let methods = |s: &AppState| -> Vec<String> {
            s.shell.asked.iter().flatten().map(|(method, _)| method.clone()).collect()
        };
        turn_on(&mut s);
        assert!(on(&s) && !queue::pump(&mut s));
        assert!(!methods(&s).contains(&"book.start".into()));
        leave(&mut s);
        assert!(queue::pump(&mut s));
        assert!(methods(&s).contains(&"book.start".into()));
    }

    #[test]
    fn a_book_being_read_keeps_the_mode_off() {
        let mut s = AppState::default();
        crate::ui::book::scene_generating(&mut s);
        turn_on(&mut s);
        assert!(!on(&s) && cannot_turn_on(&s).is_some());
    }

    #[test]
    fn a_helper_with_only_models_for_personal_use_says_what_to_install() {
        let texts = |scene: fn(&mut AppState)| {
            let mut s = AppState::default();
            scene(&mut s);
            crate::ui::language_tests::texts(s)
        };
        let why = tf("receiver.no_model", &[("models", &"VoxCPM2, Chatterbox, ZONOS3-Mini, dots.tts, Qwen3-TTS")]);
        assert!(texts(scene_no_model).contains(&why));
        assert!(!texts(scene_waiting).contains(&why));
    }

    #[test]
    fn a_receiver_listens_in_either_mode_and_not_before_setup() {
        for commercial in [false, true] {
            let mut s = AppState::default();
            licence::demo(&mut s, commercial, commercial);
            turn_on(&mut s);
            assert!(on(&s));
            scene_waiting(&mut s);
            licence::demo(&mut s, commercial, commercial);
            s.onboarding.runtime_present = false;
            assert!(!wanted(&s));
            s.onboarding.runtime_present = true;
            assert!(wanted(&s));
            assert!(has(&keys(s), "receiver-address"));
        }
    }

    #[test]
    fn a_firewall_is_named_only_while_it_is_in_the_way() {
        let mut s = AppState::default();
        scene_waiting(&mut s);
        for quiet in [Firewall::Open, Firewall::Unknown] {
            s.receiver.firewall = Some(quiet);
            assert_eq!(look(&s).title, t("receiver.waiting"), "{quiet:?}");
        }
        s.receiver.firewall = Some(Firewall::Linux);
        assert!(look(&s).detail.contains("7862"));
        s.receiver.reached = true;
        assert_eq!(look(&s).title, t("receiver.waiting"), "a computer has connected through it");
        s.receiver.firewall = Some(Firewall::Windows);
        assert!(look(&s).act == Act::Allow);
        s.receiver.status = Status::Connected { name: "Anna's laptop".into() };
        assert!(look(&s).link == Link::Quiet);
        scene_firewall_public(&mut s);
        let shown = keys(s);
        assert!(has(&shown, "receiver-settings") && !has(&shown, "receiver-allow"));
    }

    #[test]
    fn a_firewall_that_has_a_way_around_it_is_named_only_when_the_way_failed() {
        let mut s = AppState::default();
        for (standing, named) in
            [(Standing::Asking, false), (Standing::Known, false), (Standing::NoAnswer, true), (Standing::Blocked, true)]
        {
            scene_firewall(&mut s);
            found_by_code(&mut s, standing);
            assert_eq!(look(&s).act == Act::Allow, named, "{standing:?}");
        }
    }

    #[test]
    fn the_address_and_the_code_alone_have_a_tab_each() {
        for (scene, tabs, way) in [
            (scene_waiting as fn(&mut AppState), false, None),
            (scene_code, true, Some("receiver-by-address")),
            (scene_by_code, true, Some("receiver-by-code")),
            (scene_no_server, true, Some("receiver-no-server")),
            (scene_code_firewall, true, None),
        ] {
            let mut s = AppState::default();
            scene(&mut s);
            let line = shown_line(&s).unwrap();
            assert_eq!(line.starts_with("mimvox://"), !by_code(&s), "{line}");
            let shown = keys(s);
            assert_eq!(has(&shown, "receiver-code"), !has(&shown, "receiver-address"));
            assert_eq!(shown.iter().any(|k| k.starts_with("receiver-way")), tabs);
            for key in ["receiver-by-address", "receiver-by-code", "receiver-no-server"] {
                assert_eq!(has(&shown, key), way == Some(key), "{key}");
            }
        }
    }

    #[test]
    fn a_pause_between_blocks_changes_nothing_on_screen() {
        let mut s = AppState::default();
        scene_working(&mut s);
        let making = look(&s).title;
        s.shell.now = 100.0;
        s.receiver.worked_at = Some(100.0);
        s.receiver.status = Status::Connected { name: "Anna's laptop".into() };
        assert_eq!(look(&s).title, making);
        s.shell.now = 106.0;
        assert_ne!(look(&s).title, making);
        assert!(!working(&s) && worked_within(&s, AWAKE_AFTER_WORK_S));
    }

    #[test]
    fn a_new_address_of_the_computer_replaces_one_it_lost() {
        let mut s = AppState::default();
        scene_addresses(&mut s);
        s.receiver.address = Some(IpAddr::from([10, 8, 0, 2]));
        assert!(line(&s).unwrap().starts_with("mimvox://10.8.0.2:7862/"));
        s.receiver.addresses.remove(1);
        assert!(line(&s).unwrap().starts_with("mimvox://192.168.1.23:7862/"));
    }

    #[test]
    fn the_whole_page_is_in_view_in_every_language() {
        use crate::i18n::{self, Lang};
        let _heavy = crate::ui::CPU_HEAVY.read().unwrap_or_else(|e| e.into_inner());
        let mut low = Vec::new();
        for lang in Lang::ALL {
            i18n::set_for_thread(lang);
            rune::text::set_language(Some(lang.code()));
            for &(name, apply) in
                scenes().iter().filter(|(name, _)| !["receiver_setup", "receiver_modules"].contains(name))
            {
                let mut s = AppState::default();
                apply(&mut s);
                let fonts = [crate::NOTO_REGULAR, crate::NOTO_BOLD];
                let text = rune::text::TextSystem::new(&fonts, ("Noto Sans", "Noto Sans"));
                let env = rune::runtime::Env::new(true, 1.0);
                let mut rt = rune::runtime::Runtime::with_text(s, crate::ui::view, (1040.0, 700.0), env, text);
                rt.frame(0.0);
                let leave = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("receiver-leave")).unwrap();
                let bottom = leave.rect[1] + leave.rect[3];
                if bottom > 690.0 {
                    low.push(format!("{} {name}: {bottom:.0}", lang.code()));
                }
            }
        }
        assert!(low.is_empty(), "the last button is too low:\n{}", low.join("\n"));
    }
}
