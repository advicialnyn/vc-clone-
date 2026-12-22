use super::components::{Button, icon_button_if, icons};
use super::licence;
use super::theme::{Palette, ty};
use crate::i18n::{Said, grouped, t, tn};
use crate::state::AppState;
use mimvox_licence::cloud::Prices;
use mimvox_licence::cloud::client::{self, Refused};
use rune::{El, Tx, el, row, text};

/// Launch day sets this to true.
pub const OPEN: bool = false;

pub struct CloudState {
    open: bool,
    pub prices: Option<Prices>,
    pub balance: Option<i64>,
    asking: bool,
    said: Option<Said>,
    /// How often [`refresh`] would have asked: a test asks no server.
    #[cfg(test)]
    pub(super) asked: usize,
}

impl Default for CloudState {
    fn default() -> Self {
        CloudState {
            open: OPEN && cfg!(not(feature = "appstore")),
            prices: None,
            balance: None,
            asking: false,
            said: None,
            #[cfg(test)]
            asked: 0,
        }
    }
}

/// The cloud is open, this is not the App Store build, and Commercial mode is on.
pub fn usable(s: &AppState) -> bool {
    s.cloud.open && !crate::flavour::APP_STORE && licence::commercial(s)
}

/// Asks for the prices (once per run) and the balance, off the UI thread. Nothing in a scripted run.
pub fn refresh(s: &mut AppState) {
    if !usable(s) || s.cloud.asking {
        return;
    }
    #[cfg(test)]
    {
        s.cloud.asked += 1;
    }
    if s.shell.scripted() {
        return;
    }
    let Some(link) = licence::link(s) else { return };
    let (id, priced) = (licence::id(s).map(str::to_owned), s.cloud.prices.is_some());
    s.cloud.asking = true;
    s.cloud.said = None;
    std::thread::spawn(move || {
        let balance = client::proof(&link.store()).map(|proof| client::balance(&link.server, &proof));
        let wanted = wants_prices(priced, balance.as_ref());
        link.post(move |s| answered(s, id.as_deref(), balance));
        if !wanted {
            return;
        }
        match client::prices(&link.server) {
            Ok(prices) => link.post(|s| s.cloud.prices = Some(prices)),
            Err(why) => eprintln!("mimvox: the cloud gave no prices: {why:?}"),
        }
    });
}

fn wants_prices(priced: bool, balance: Option<&Result<i64, Refused>>) -> bool {
    !priced && !matches!(balance, Some(Err(Refused::Unreachable(_))))
}

/// `balance` is `None` when this computer has no proof to ask with.
fn answered(s: &mut AppState, id: Option<&str>, balance: Option<Result<i64, Refused>>) {
    if licence::id(s) != id {
        return;
    }
    s.cloud.asking = false;
    let refused = match balance {
        Some(Ok(balance)) => return took(s, balance),
        Some(Err(why)) => why,
        None => Refused::Unreachable("no proof of the licence on this computer".to_owned()),
    };
    eprintln!("mimvox: the cloud gave no balance: {refused:?}");
    s.cloud.said = Some(match refused {
        Refused::NotActive => Said::key("cloud.not_active"),
        Refused::Revoked | Refused::NotALicence => Said::key("licence.not_accepted"),
        _ => Said::key("cloud.unreachable"),
    });
}

pub fn took(s: &mut AppState, balance: i64) {
    s.cloud.balance = Some(balance);
    s.cloud.said = None;
}

/// The balance belongs to the licence, and to the data folder it is in.
pub(super) fn forget(s: &mut AppState) {
    (s.cloud.balance, s.cloud.asking, s.cloud.said) = (None, false, None);
}

/// Commercial mode came on, or the licence was confirmed for this computer: an earlier refusal may no longer hold.
pub(super) fn confirmed(s: &mut AppState) {
    s.cloud.said = None;
    super::settings::ask_credits(s);
}

fn page(server: &str, label: &str) -> String {
    format!("{}/credits/{label}", server.trim_end_matches('/'))
}

pub fn buy(s: &mut AppState, tx: &mut Tx) {
    if let (true, Some(link), Some(label)) = (usable(s), licence::link(s), licence::label(s)) {
        let _ = tx.open_url(&page(&link.server, &label));
    }
}

/// What the last question came to, else the balance; `None` before the first answer.
fn words(s: &AppState) -> Option<String> {
    if let Some(said) = &s.cloud.said {
        return Some(said.get());
    }
    let balance = s.cloud.balance?;
    let (n, shown) = (balance.unsigned_abs(), grouped(balance.unsigned_abs()));
    let n_shown: [(&str, &dyn std::fmt::Display); 1] = [("n", &shown)];
    Some(if balance < 0 { tn("cloud.debt", n, &n_shown) } else { tn("cloud.credits", n, &n_shown) })
}

pub fn balance_line(s: &AppState, p: Palette) -> El {
    let fine = s.cloud.said.is_none() && s.cloud.balance.is_none_or(|n| n >= 0);
    let words =
        words(s).map(|said| text(said).role("status").font(ty::LABEL).color(if fine { p.text } else { p.warn }).wrap());
    row()
        .key("cloud-balance")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0).min_w(0.0).children(words))
        .child(icon_button_if(p, "cloud-refresh", &icons::REFRESH, &t("cloud.refresh"), !s.cloud.asking, refresh))
        .child(Button::new(t("cloud.buy")).small().icon(&icons::OPEN).key("cloud-buy").on_press_tx(buy).build(p))
}

pub(super) fn scene_balance(s: &mut AppState) {
    super::settings::scene_licence(s);
    licence::demo(s, true, true);
    s.cloud.open = true;
    s.cloud.balance = Some(5_300);
}

#[cfg(all(test, not(feature = "appstore")))]
pub(super) fn demo_refused(s: &mut AppState) {
    s.cloud.said = Some(Said::key("cloud.not_active"));
}

#[cfg(all(test, not(feature = "appstore")))]
pub(super) fn is_refused(s: &AppState) -> bool {
    s.cloud.said.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_for_thread};
    use rune::runtime::{Env, Runtime};

    fn open() -> AppState {
        let mut s = AppState::default();
        scene_balance(&mut s);
        s
    }

    fn shown(s: AppState) -> Vec<String> {
        let mut rt = Runtime::with_text(
            s,
            super::super::view,
            (1040.0, 1200.0),
            Env::new(true, 1.0),
            rune::text::TextSystem::new(&[crate::NOTO_REGULAR, crate::NOTO_BOLD], ("Noto Sans", "Noto Sans")),
        );
        rt.frame(0.1);
        rt.frame(0.1);
        rt.elements().into_iter().filter(|e| e.path.contains("cloud-balance")).filter_map(|e| e.text).collect()
    }

    #[test]
    fn nothing_of_the_cloud_shows_while_it_is_closed() {
        let s = open();
        assert_eq!(usable(&s), !crate::flavour::APP_STORE);
        assert_eq!(shown(s).is_empty(), crate::flavour::APP_STORE);
        for close in [|s: &mut AppState| s.cloud.open = false, |s: &mut AppState| licence::demo(s, true, false)] {
            let mut s = open();
            close(&mut s);
            assert!(!usable(&s));
            assert!(shown(s).is_empty());
        }
    }

    #[test]
    fn a_scripted_run_asks_no_server() {
        let mut s = open();
        refresh(&mut s);
        assert!(!s.cloud.asking);
        assert_eq!(s.cloud.asked, usize::from(!crate::flavour::APP_STORE));
        assert_eq!(s.cloud.balance, Some(5_300));
    }

    #[test]
    #[cfg(not(feature = "appstore"))]
    fn the_line_says_the_balance_or_the_debt() {
        set_for_thread(Lang::En);
        let said = |balance| {
            let mut s = open();
            took(&mut s, balance);
            shown(s)
        };
        assert_eq!(said(5_300), ["5,300 credits", "Buy more"]);
        assert_eq!(said(1), ["1 credit", "Buy more"]);
        assert_eq!(said(-1), ["1 credit is owed after a refund.", "Buy more"]);
        assert_eq!(said(-2), ["2 credits are owed after a refund.", "Buy more"]);
        assert_eq!(said(-400), ["400 credits are owed after a refund.", "Buy more"]);
        set_for_thread(Lang::Uk);
        assert_eq!(said(5_302)[0], "5\u{a0}302 кредити");
    }

    #[test]
    fn a_refusal_is_said_and_the_next_balance_takes_its_place() {
        set_for_thread(Lang::En);
        let mut s = open();
        let id = licence::id(&s).map(str::to_owned);
        let id = id.as_deref();
        for (refused, said) in [
            (Some(Refused::NotActive), "The licence is in use on another computer."),
            (Some(Refused::Revoked), "The licence server did not accept this licence."),
            (Some(Refused::Closed), "The cloud could not be reached."),
            (Some(Refused::Unreachable("x".into())), "The cloud could not be reached."),
            (None, "The cloud could not be reached."),
        ] {
            s.cloud.asking = true;
            answered(&mut s, id, refused.map(Err));
            assert_eq!((words(&s).as_deref(), s.cloud.asking), (Some(said), false));
        }
        answered(&mut s, id, Some(Ok(7)));
        assert_eq!(words(&s).as_deref(), Some("7 credits"));
    }

    #[test]
    fn an_answer_for_a_replaced_licence_is_dropped() {
        let mut s = open();
        let (old, number) = (licence::id(&s).map(str::to_owned), licence::number(&s));
        licence::demo_replaced(&mut s, "another");
        assert_eq!(licence::number(&s), number, "the number alone does not tell them apart");
        assert_eq!((words(&s), s.cloud.asking), (None, false), "the old balance is gone");
        s.cloud.asking = true;
        answered(&mut s, old.as_deref(), Some(Ok(7)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (None, true));
        answered(&mut s, Some("another"), Some(Ok(8)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (Some(8), false));
    }

    #[test]
    fn a_server_that_cannot_be_reached_is_not_asked_twice() {
        assert!(!wants_prices(false, Some(&Err(Refused::Unreachable("x".into())))));
        assert!(!wants_prices(true, Some(&Ok(7))));
        for balance in [None, Some(Ok(7)), Some(Err(Refused::NotActive))] {
            assert!(wants_prices(false, balance.as_ref()), "{balance:?}");
        }
    }

    #[test]
    fn credits_are_sold_on_the_page_of_the_licence() {
        assert_eq!(
            page("https://hevlich.com/mimvox/licence/", "MVX-0427193"),
            "https://hevlich.com/mimvox/licence/credits/MVX-0427193"
        );
    }
}
