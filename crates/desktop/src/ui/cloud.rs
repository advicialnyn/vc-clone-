use super::components::{Button, icon_button_if, icons};
use super::licence;
use super::theme::{Palette, ty};
use crate::i18n::{Said, grouped, t, tn};
use crate::state::AppState;
use mimvox_licence::cloud::Prices;
use mimvox_licence::cloud::client::{self, News, Refused};
use rune::{El, Tx, el, row, text};

/// Launch day sets this to true.
pub const OPEN: bool = false;

pub struct CloudState {
    open: bool,
    pub prices: Option<Prices>,
    pub balance: Option<i64>,
    asking: bool,
    /// Raised when the licence changes or is confirmed: an answer to an earlier question no longer counts.
    turn: u64,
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
            turn: 0,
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
    let (turn, wanted) = (s.cloud.turn, s.cloud.prices.is_none());
    s.cloud.asking = true;
    s.cloud.said = None;
    std::thread::spawn(move || {
        let Some((id, proof)) = client::proof(&link.store()) else {
            link.post(move |s| no_proof(s, turn));
            return;
        };
        client::ask_all(&link.server, &proof, wanted, |news| {
            let id = id.clone();
            link.post(move |s| told(s, turn, &id, news));
        });
    });
}

fn no_proof(s: &mut AppState, turn: u64) {
    if s.cloud.turn == turn {
        forget(s);
    }
}

/// `turn` is the one the question was asked in, `id` the licence whose file was its proof.
pub(super) fn told(s: &mut AppState, turn: u64, id: &str, news: News) {
    let balance = match news {
        News::Prices(Ok(prices)) => {
            s.cloud.prices = Some(prices);
            return;
        }
        News::Prices(Err(why)) => {
            eprintln!("mimvox: the cloud gave no prices: {why:?}");
            return;
        }
        News::Balance(balance) => balance,
    };
    if s.cloud.turn != turn {
        return;
    }
    s.cloud.asking = false;
    // A new licence's file is saved before a running job lets the app go over to it.
    if licence::id(s) != Some(id) {
        return;
    }
    let refused = match balance {
        Ok(balance) => return took(s, balance),
        Err(why) => why,
    };
    eprintln!("mimvox: the cloud gave no balance: {refused:?}");
    if refused == Refused::Revoked {
        // The licence server's signed receipt ends Commercial mode, not this answer.
        licence::ask(s);
    }
    s.cloud.said = match refused {
        Refused::NotActive => Some(Said::key("cloud.not_active")),
        // Commercial mode is still on: the banner says that the licence has ended once the check has ended the mode.
        Refused::Revoked | Refused::NotALicence => Some(Said::key("licence.not_accepted")),
        Refused::Closed => Some(Said::key("cloud.closed")),
        Refused::Busy => Some(Said::key("cloud.balance_busy")),
        _ => Some(Said::key("cloud.balance_held")),
    };
}

pub fn took(s: &mut AppState, balance: i64) {
    s.cloud.balance = Some(balance);
    s.cloud.said = None;
}

/// The balance belongs to the licence, and to the data folder it is in.
pub(super) fn forget(s: &mut AppState) {
    s.cloud.balance = None;
    next_turn(s);
}

fn next_turn(s: &mut AppState) {
    s.cloud.turn += 1;
    (s.cloud.asking, s.cloud.said) = (false, None);
}

/// Commercial mode came on, or the licence was confirmed for this computer: an earlier refusal may no longer hold.
pub(super) fn confirmed(s: &mut AppState) {
    next_turn(s);
    super::settings::ask_credits(s);
}

fn page(server: &str, label: &str) -> String {
    format!("{}/credits/{label}", server.trim_end_matches('/'))
}

fn shop(s: &AppState) -> Option<String> {
    let label = licence::label(s).filter(|_| usable(s))?;
    Some(page(licence::server(s), &label))
}

pub fn buy(s: &mut AppState, tx: &mut Tx) {
    if let Some(url) = shop(s) {
        let _ = tx.open_url(&url);
    }
}

/// What the last question came to, else the balance; `None` before the first answer.
pub(super) fn words(s: &AppState) -> Option<String> {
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

    /// The id of [`licence::demo`]'s licence.
    const DEMO: &str = "demo";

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
        const HELD: &str = "The cloud cannot be reached. Try again later.";
        set_for_thread(Lang::En);
        let mut s = open();
        for (refused, said) in [
            (Refused::NotActive, "The licence is in use on another computer."),
            (Refused::Revoked, "The licence server did not accept this licence."),
            (Refused::NotALicence, "The licence server did not accept this licence."),
            (Refused::Closed, "The cloud is not open yet."),
            (Refused::Busy, "The cloud is busy. Try again later."),
            (Refused::Unreachable("could not connect to the server".into()), HELD),
            (Refused::Unreachable("the server answered 500".into()), HELD),
            (Refused::Unreachable("the reply is not what was asked for".into()), HELD),
        ] {
            s.cloud.asking = true;
            told(&mut s, 0, DEMO, News::Balance(Err(refused)));
            assert_eq!((words(&s).as_deref(), s.cloud.asking), (Some(said), false));
        }
        told(&mut s, 0, DEMO, News::Balance(Ok(7)));
        assert_eq!(words(&s).as_deref(), Some("7 credits"));
    }

    #[test]
    fn without_a_proof_nothing_is_said() {
        let mut s = open();
        s.cloud.asking = true;
        no_proof(&mut s, 1);
        assert_eq!((s.cloud.balance, s.cloud.asking), (Some(5_300), true), "an earlier question");
        no_proof(&mut s, 0);
        assert_eq!((words(&s), s.cloud.asking), (None, false));
    }

    #[test]
    fn an_answer_from_before_the_licence_was_confirmed_is_dropped() {
        let mut s = open();
        s.cloud.asking = true;
        confirmed(&mut s);
        assert_eq!(s.cloud.asked, usize::from(!crate::flavour::APP_STORE), "asked again although one was under way");
        s.cloud.asking = true;
        told(&mut s, 0, DEMO, News::Balance(Err(Refused::NotActive)));
        assert!(s.cloud.said.is_none() && s.cloud.asking);
        told(&mut s, 1, DEMO, News::Balance(Ok(7)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (Some(7), false));
    }

    #[test]
    fn a_balance_of_a_licence_that_still_waits_is_not_shown() {
        let mut s = open();
        s.cloud.asking = true;
        told(&mut s, 0, "waiting", News::Balance(Ok(7)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (Some(5_300), false));
    }

    #[test]
    fn an_answer_for_a_replaced_licence_is_dropped() {
        let mut s = open();
        let number = licence::number(&s);
        licence::demo_replaced(&mut s, "another");
        assert_eq!(licence::number(&s), number, "the number alone does not tell them apart");
        assert_eq!((words(&s), s.cloud.asking), (None, false), "the old balance is gone");
        s.cloud.asking = true;
        told(&mut s, 0, DEMO, News::Balance(Ok(7)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (None, true));
        let turn = s.cloud.turn;
        told(&mut s, turn, "another", News::Balance(Ok(8)));
        assert_eq!((s.cloud.balance, s.cloud.asking), (Some(8), false));
    }

    #[test]
    fn credits_are_sold_only_while_the_cloud_is_usable() {
        let mut s = open();
        assert_eq!(shop(&s).is_some(), !crate::flavour::APP_STORE);
        s.cloud.open = false;
        assert_eq!(shop(&s), None);
        let mut s = open();
        licence::demo(&mut s, true, false);
        assert_eq!(shop(&s), None);
    }

    #[test]
    fn credits_are_sold_on_the_page_of_the_licence() {
        assert_eq!(
            page("https://hevlich.com/mimvox/licence/", "MVX-0427193"),
            "https://hevlich.com/mimvox/licence/credits/MVX-0427193"
        );
    }
}
