use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use clap::{Subcommand, ValueEnum};
use mimvox_engine_client::path::FullPath;
use mimvox_licence::{Licence, Mode, Outcome, Refused, State, Store, VerifyingKey, label, open};

const MAX_FILE: u64 = 64 * 1024;
const NO_COMMERCIAL: &str = "This build of mimvox-server has no commercial mode.";
const NO_LICENCE: &str = "There is no licence on this computer.";
const BAD_FILE: &str = "This is not a Mimvox licence file, or it was changed.";
const TOO_NEW: &str = "This licence file needs a newer version of Mimvox.";
const MOVE_OR_PERSONAL: &str = "To use it here: mimvox-server licence use commercial --move. \
     To go on without it: mimvox-server licence use personal";
const LOAD_OR_PERSONAL: &str = "To load a licence: mimvox-server licence load FILE. \
     To go on without one: mimvox-server licence use personal";
const ONE_COMPUTER: &str =
    "A licence works on one computer at a time. If another computer uses it now, that one goes back to Personal mode.";
const NEXT_START: &str = "A mimvox-server or Mimvox app that is running now applies this at its next start.";

#[derive(Subcommand)]
pub enum Action {
    /// Take a licence file and use its licence on this computer.
    Load {
        file: PathBuf,
        /// Agree that another computer which uses the licence goes back to Personal mode.
        #[arg(long = "move")]
        move_here: bool,
    },
    /// Print the chosen mode, personal or commercial, then the state of the licence.
    Status,
    /// Choose the mode the server starts in.
    Use {
        mode: Choice,
        /// Agree that another computer which uses the licence goes back to Personal mode.
        #[arg(long = "move")]
        move_here: bool,
    },
    /// Remove the licence from this computer.
    Remove,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Choice {
    Commercial,
    Personal,
}

pub fn run(action: &Action, data_dir: &FullPath) -> anyhow::Result<()> {
    if !mimvox_licence::available() {
        if !matches!(action, Action::Status) {
            bail!(NO_COMMERCIAL);
        }
        println!("personal");
        eprintln!("{NO_COMMERCIAL}");
        return Ok(());
    }
    let licensing = Licensing::of(data_dir).ok_or_else(|| anyhow!("cannot determine the settings folder"))?;
    let said = match action {
        Action::Load { file, move_here } => licensing.load(file, || consent(*move_here))?,
        Action::Status => licensing.status(),
        Action::Use { mode: Choice::Commercial, move_here } => licensing.use_commercial(|| consent(*move_here))?,
        Action::Use { mode: Choice::Personal, .. } => licensing.use_personal()?,
        Action::Remove => licensing.remove()?,
    };
    println!("{said}");
    Ok(())
}

fn consent(move_here: bool) -> anyhow::Result<()> {
    if move_here {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        bail!("{ONE_COMPUTER} To use it on this computer, run the command again with --move.");
    }
    eprint!("{ONE_COMPUTER}\nUse the licence on this computer? [y/N] ");
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if !["y", "yes"].contains(&answer.trim().to_lowercase().as_str()) {
        bail!("The licence was not taken for this computer.");
    }
    Ok(())
}

pub struct Start {
    pub mode: Mode,
    ask: Option<Licensing>,
}

/// Blocking. The mode of the whole run: an answer of the licence server, or a command, counts from the next start.
pub fn at_start(data_dir: &FullPath) -> anyhow::Result<Start> {
    if !mimvox_licence::available() {
        return Ok(Start { mode: Mode::Personal, ask: None });
    }
    let Some(licensing) = Licensing::of(data_dir) else {
        if data_dir.join("licence/mode").exists() {
            bail!("Commercial mode is chosen, but the settings folder, which the licence needs, cannot be determined");
        }
        return Ok(Start { mode: Mode::Personal, ask: None });
    };
    let (mode, ask) = licensing.begin()?;
    match mode {
        Mode::Commercial { number } => eprintln!("mimvox-server: Commercial mode, licence {}", label(number)),
        Mode::Personal => eprintln!("mimvox-server: Personal mode"),
    }
    Ok(Start { mode, ask: ask.then_some(licensing) })
}

impl Start {
    /// On a thread that the end of the server does not wait for, which a blocking task of tokio would be.
    pub fn check_in(self) {
        if let Some(licensing) = self.ask {
            std::thread::spawn(move || eprintln!("mimvox-server: {}", licensing.ask()));
        }
    }
}

struct Licensing {
    store: Store,
    keys: Vec<VerifyingKey>,
    server: String,
}

fn read(file: &Path) -> anyhow::Result<String> {
    let cannot = || format!("The file {} cannot be opened", file.display());
    let file = FullPath::given(file).and_then(|f| FullPath::input_file(f.as_path())).with_context(cannot)?;
    let mut bytes = Vec::new();
    file.open().and_then(|f| f.take(MAX_FILE).read_to_end(&mut bytes)).with_context(cannot)?;
    String::from_utf8(bytes).map_err(|_| anyhow!(BAD_FILE))
}

fn not_confirmed(outcome: Outcome) -> anyhow::Error {
    match outcome {
        Outcome::Moved => anyhow!("This licence is used on another computer."),
        Outcome::Revoked => anyhow!("This licence is no longer valid."),
        Outcome::Unreachable(why) => anyhow!(
            "The licence server did not confirm the licence ({why}). The first time on a computer needs the internet."
        ),
        Outcome::Active | Outcome::NotAccepted => anyhow!("The licence server did not accept this licence."),
    }
}

impl Licensing {
    fn of(data_dir: &FullPath) -> Option<Self> {
        let config = mimvox_engine_client::config_dir()?;
        Some(Licensing {
            store: Store::new(data_dir, &config),
            keys: mimvox_licence::keys(),
            server: mimvox_licence::server(),
        })
    }

    fn licence(&self) -> Option<Licence> {
        self.store.licence(&self.keys)
    }

    fn state(&self) -> Option<State> {
        self.store.receipt_state(&self.keys)
    }

    fn check(&self, take: bool) -> Outcome {
        mimvox_licence::check(&self.store, &self.keys, &self.server, take)
    }

    fn load(&self, file: &Path, consent: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<String> {
        let text = read(file)?;
        let licence = open::<Licence>(&text, &self.keys)
            .map_err(|why| anyhow!(if why == Refused::TooNew { TOO_NEW } else { BAD_FILE }))?;
        consent()?;
        match mimvox_licence::take(&self.store, &self.keys, &self.server, &text) {
            Outcome::Active => {}
            outcome => return Err(not_confirmed(outcome)),
        }
        let mode = if self.store.wants_commercial() {
            "Commercial mode is on."
        } else {
            "Personal mode is on. To switch: mimvox-server licence use commercial"
        };
        let number = label(licence.number);
        Ok(format!("Licence {number} is active on this computer. {ONE_COMPUTER}\n{mode}\n{NEXT_START}"))
    }

    fn status(&self) -> String {
        let wanted = self.store.wants_commercial();
        if wanted && self.store.mode(&self.keys) == Mode::Personal {
            return format!("commercial\nThe server does not start: {}", self.missing(None));
        }
        let mode = if wanted { "commercial" } else { "personal" };
        let Some(licence) = self.licence() else { return mode.to_owned() };
        let state = match self.state() {
            Some(State::Active) => "is active on this computer",
            Some(State::Moved) => "is used on another computer",
            Some(State::Revoked) => "is no longer valid",
            None => "is not confirmed for this computer",
        };
        format!("{mode}\nLicence {} {state}.", label(licence.number))
    }

    fn use_commercial(&self, consent: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<String> {
        let Some(licence) = self.licence() else {
            bail!("{NO_LICENCE} Load one first: mimvox-server licence load FILE");
        };
        let mut outcome = self.check(false);
        if outcome == Outcome::Moved {
            consent()?;
            outcome = self.check(true);
        }
        if self.state() != Some(State::Active) {
            return Err(not_confirmed(outcome));
        }
        self.store.set_commercial(true).context("The mode could not be saved")?;
        Ok(format!(
            "Commercial mode is on, under licence {}. It leaves out the OmniVoice voice model and exact Ukrainian word \
             stress. What you made in Personal mode stays non-commercial.\n{NEXT_START}",
            label(licence.number)
        ))
    }

    fn use_personal(&self) -> anyhow::Result<String> {
        self.store.set_commercial(false).context("The mode could not be saved")?;
        Ok(format!("Personal mode is on.\n{NEXT_START}"))
    }

    fn remove(&self) -> anyhow::Result<String> {
        let licence = self.licence();
        self.store.forget().context("The licence could not be removed")?;
        Ok(match licence {
            Some(l) => format!(
                "Licence {} was removed from this computer. You need its file to load it again.\n\
                 Personal mode is on.\n{NEXT_START}",
                label(l.number)
            ),
            None => format!("{NO_LICENCE} Personal mode is on."),
        })
    }

    /// Why Commercial mode, which was chosen, cannot start, and what can be done.
    fn missing(&self, outcome: Option<Outcome>) -> String {
        let Some(licence) = self.licence() else {
            return format!("the licence file on this computer is missing or damaged. {LOAD_OR_PERSONAL}");
        };
        let number = label(licence.number);
        match (self.state(), outcome) {
            (Some(State::Moved), _) => format!("licence {number} is used on another computer. {MOVE_OR_PERSONAL}"),
            (Some(State::Revoked), _) => format!("licence {number} is no longer valid. {LOAD_OR_PERSONAL}"),
            (_, Some(Outcome::Unreachable(why))) => {
                format!("licence {number} is not confirmed for this computer ({why}). {MOVE_OR_PERSONAL}")
            }
            (_, Some(Outcome::NotAccepted)) => {
                format!("the licence server did not accept licence {number}. {LOAD_OR_PERSONAL}")
            }
            _ => format!("licence {number} is not confirmed for this computer. {MOVE_OR_PERSONAL}"),
        }
    }

    /// The mode to start in and whether the server is still to be asked. Blocks while a lost receipt is asked for.
    fn begin(&self) -> anyhow::Result<(Mode, bool)> {
        if !self.store.wants_commercial() {
            return Ok((Mode::Personal, false));
        }
        let mode = self.store.mode(&self.keys);
        if mode != Mode::Personal {
            return Ok((mode, true));
        }
        let outcome = self.licence().map(|_| self.check(false));
        match self.store.mode(&self.keys) {
            Mode::Personal => bail!("Commercial mode is chosen, but {}", self.missing(outcome)),
            mode => Ok((mode, false)),
        }
    }

    fn ask(&self) -> String {
        let number = self.licence().map(|l| label(l.number)).unwrap_or_default();
        match self.check(false) {
            Outcome::Active => format!("licence {number} is confirmed for this computer"),
            Outcome::Moved | Outcome::Revoked => {
                format!("this run stays in Commercial mode, the next start will be refused: {}", self.missing(None))
            }
            Outcome::NotAccepted => format!("the licence server did not accept licence {number}; the mode stays"),
            Outcome::Unreachable(why) => format!("licence {number} was not checked ({why}); the mode stays"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use axum::extract::State as Shared;
    use axum::http::StatusCode;
    use axum::routing::post;
    use mimvox_licence::{Receipt, SigningKey, seal};
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    const OTHER: &str = "another computer";
    const BUYER: &str = "Ada Lovelace";

    #[derive(Default)]
    struct Registry {
        active: Option<String>,
        revoked: bool,
        asked: Vec<bool>,
    }

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn licence(number: u32) -> Licence {
        Licence { v: 1, id: format!("id-{number}"), number, name: BUYER.into(), issued: "2026-12-16".into() }
    }

    async fn check(Shared(registry): Shared<Arc<Mutex<Registry>>>, Json(asked): Json<Value>) -> (StatusCode, String) {
        let mut r = registry.lock().unwrap();
        let take = asked["take"].as_bool().unwrap();
        r.asked.push(take);
        let licence = open::<Licence>(asked["licence"].as_str().unwrap(), &[key().verifying_key()]).unwrap();
        let device = asked["device"].as_str().unwrap().to_owned();
        if take || r.active.is_none() {
            r.active = Some(device.clone());
        }
        let state = match () {
            () if r.revoked => State::Revoked,
            () if r.active.as_ref() == Some(&device) => State::Active,
            () => State::Moved,
        };
        (StatusCode::OK, seal(&Receipt { v: 1, licence: licence.id, device, state, at: "now".into() }, &key()))
    }

    fn serve(registry: Arc<Mutex<Registry>>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let app = axum::Router::new().route("/v1/check", post(check)).with_state(registry);
                axum::serve(listener, app).await.unwrap();
            });
        });
        address
    }

    struct Fixture {
        dir: tempfile::TempDir,
        registry: Arc<Mutex<Registry>>,
        l: Licensing,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let registry = Arc::new(Mutex::new(Registry::default()));
            let l = Licensing {
                store: Store::new(&dir.path().join("data"), &dir.path().join("config")),
                keys: vec![key().verifying_key()],
                server: serve(registry.clone()),
            };
            Fixture { dir, registry, l }
        }

        fn commercial() -> Self {
            let f = Self::new();
            f.l.load(&f.file(427193), agreed).unwrap();
            f.l.use_commercial(refused).unwrap();
            assert_eq!(f.mode(), Mode::Commercial { number: 427193 });
            f
        }

        fn file(&self, number: u32) -> PathBuf {
            self.write(&seal(&licence(number), &key()))
        }

        fn write(&self, text: &str) -> PathBuf {
            let path = self.dir.path().join("file.json");
            std::fs::write(&path, text).unwrap();
            path
        }

        fn mode(&self) -> Mode {
            self.l.store.mode(&self.l.keys)
        }

        fn number(&self) -> Option<u32> {
            self.l.store.licence(&self.l.keys).map(|l| l.number)
        }

        fn moved_away(&self) {
            self.registry.lock().unwrap().active = Some(OTHER.into());
        }

        fn offline(mut self) -> Self {
            self.l.server = "http://127.0.0.1:1".into();
            self
        }

        fn without_receipt(self) -> Self {
            std::fs::remove_file(self.dir.path().join("data/licence/receipt")).unwrap();
            self
        }
    }

    fn agreed() -> anyhow::Result<()> {
        Ok(())
    }

    fn refused() -> anyhow::Result<()> {
        bail!("no consent")
    }

    fn why(result: anyhow::Result<String>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn without_a_licence_the_status_is_personal() {
        let f = Fixture::new();
        assert_eq!(f.l.status(), "personal");
        assert_eq!(f.l.begin().unwrap(), (Mode::Personal, false));
        assert!(!f.dir.path().join("data").exists() && !f.dir.path().join("config").exists());
    }

    #[test]
    fn a_bad_file_is_refused_before_anything_is_asked() {
        let f = Fixture::commercial();
        let asked = f.registry.lock().unwrap().asked.len();
        let file = seal(&licence(5), &key()).replace("\"mimvox_licence\": 1", "\"mimvox_licence\": 2");
        let changed = seal(&licence(5), &SigningKey::from_bytes(&[8; 32]));
        let long = "x".repeat(100_000);
        for (text, says) in
            [("<html>", BAD_FILE), ("", BAD_FILE), (&*changed, BAD_FILE), (&*long, BAD_FILE), (&*file, TOO_NEW)]
        {
            assert_eq!(why(f.l.load(&f.write(text), || panic!("asked"))), says);
        }
        assert!(f.l.load(&f.dir.path().join("missing.json"), || panic!("asked")).is_err());
        assert_eq!(f.registry.lock().unwrap().asked.len(), asked);
        assert_eq!(f.mode(), Mode::Commercial { number: 427193 });
    }

    #[test]
    fn a_move_needs_consent() {
        let f = Fixture::new();
        f.moved_away();
        assert_eq!(why(f.l.load(&f.file(427193), refused)), "no consent");
        assert!(f.registry.lock().unwrap().asked.is_empty());
        assert_eq!(f.number(), None);

        let said = f.l.load(&f.file(427193), agreed).unwrap();
        assert!(said.contains("MVX-0427193") && said.contains("goes back to Personal mode"), "{said}");
        assert_ne!(f.registry.lock().unwrap().active.as_deref(), Some(OTHER));
        assert_eq!(f.mode(), Mode::Personal, "the mode is chosen apart");
        assert!(f.l.status().starts_with("personal\n"), "{}", f.l.status());
    }

    #[test]
    fn commercial_comes_back_from_another_computer_only_with_consent() {
        let f = Fixture::commercial();
        f.moved_away();
        assert_eq!(why(f.l.use_commercial(refused)), "no consent");
        assert_eq!(f.registry.lock().unwrap().active.as_deref(), Some(OTHER));
        assert_eq!(f.mode(), Mode::Personal);
        f.l.use_commercial(agreed).unwrap();
        assert_eq!(f.mode(), Mode::Commercial { number: 427193 });
    }

    #[test]
    fn offline_the_old_licence_stays() {
        let f = Fixture::commercial().offline();
        let said = why(f.l.load(&f.file(5), agreed));
        assert!(said.contains("needs the internet"), "{said}");
        assert_eq!(f.mode(), Mode::Commercial { number: 427193 });
    }

    #[test]
    fn a_confirmed_licence_switches_without_the_internet() {
        let f = Fixture::commercial().offline();
        f.l.use_personal().unwrap();
        assert_eq!(f.mode(), Mode::Personal);
        f.l.use_commercial(refused).unwrap();
        assert_eq!(f.mode(), Mode::Commercial { number: 427193 });

        let f = f.without_receipt();
        f.l.use_personal().unwrap();
        assert!(why(f.l.use_commercial(refused)).contains("needs the internet"));
        assert!(!f.l.store.wants_commercial());
    }

    #[test]
    fn a_move_the_server_did_not_confirm_is_not_commercial() {
        let f = Fixture::commercial();
        f.moved_away();
        f.l.ask();
        f.l.use_personal().unwrap();
        let f = f.offline();
        assert!(f.l.use_commercial(agreed).is_err());
        assert!(!f.l.store.wants_commercial());
    }

    #[test]
    fn commercial_needs_a_licence_that_is_valid() {
        let f = Fixture::new();
        assert!(why(f.l.use_commercial(agreed)).contains("no licence on this computer"));
        let f = Fixture::commercial();
        f.l.use_personal().unwrap();
        f.registry.lock().unwrap().revoked = true;
        assert!(why(f.l.use_commercial(agreed)).contains("no longer valid"));
        assert!(why(f.l.load(&f.file(427193), agreed)).contains("no longer valid"));
        assert_eq!(f.mode(), Mode::Personal);
    }

    #[test]
    fn another_licence_keeps_the_mode() {
        let f = Fixture::commercial();
        let said = f.l.load(&f.file(5), agreed).unwrap();
        assert_eq!(f.mode(), Mode::Commercial { number: 5 });
        assert!(said.contains("Commercial mode is on"), "{said}");
    }

    #[test]
    fn remove_forgets_the_licence() {
        let f = Fixture::commercial();
        assert!(f.l.remove().unwrap().contains("MVX-0427193"));
        assert_eq!((f.number(), f.l.status().as_str()), (None, "personal"));
        assert!(f.l.remove().unwrap().contains("no licence"));
    }

    #[test]
    fn the_service_starts_in_the_stored_mode_and_asks_without_taking() {
        let f = Fixture::commercial();
        f.registry.lock().unwrap().asked.clear();
        assert_eq!(f.l.begin().unwrap(), (Mode::Commercial { number: 427193 }, true));
        assert!(f.registry.lock().unwrap().asked.is_empty(), "the start waits for no server");
        f.l.ask();
        assert_eq!(f.registry.lock().unwrap().asked, [false]);

        f.l.use_personal().unwrap();
        f.moved_away();
        assert_eq!(f.l.begin().unwrap(), (Mode::Personal, false));
        assert_eq!(f.registry.lock().unwrap().asked, [false], "Personal mode asks nobody");
    }

    fn refuses(f: &Fixture, why: &str, way: &str) {
        for _ in 0..2 {
            let said = f.l.begin().unwrap_err().to_string();
            for part in [why, way, "mimvox-server licence use personal"] {
                assert!(said.contains(part), "no {part:?} in {said}");
            }
            assert!(f.l.store.wants_commercial(), "only the user changes the choice");
            assert!(f.l.status().starts_with("commercial\n") && f.l.status().contains(way), "{}", f.l.status());
        }
        f.l.use_personal().unwrap();
        assert_eq!(f.l.begin().unwrap(), (Mode::Personal, false));
    }

    #[test]
    fn after_a_licence_left_the_next_start_is_refused() {
        for (revoked, why, way) in [
            (false, "is used on another computer", "use commercial --move"),
            (true, "is no longer valid", "licence load FILE"),
        ] {
            let f = Fixture::commercial();
            f.moved_away();
            f.registry.lock().unwrap().revoked = revoked;
            let said = f.l.ask();
            assert!(said.contains(why) && said.contains("next start"), "{said}");
            refuses(&f, why, way);
            assert!(!f.registry.lock().unwrap().asked.split_off(1).contains(&true), "a start takes no licence");
        }
    }

    #[test]
    fn a_licence_that_left_is_refused_offline_too() {
        let f = Fixture::commercial();
        f.moved_away();
        f.l.ask();
        refuses(&f.offline(), "is used on another computer", "use commercial --move");
    }

    #[test]
    fn a_licence_that_came_back_starts_again() {
        let f = Fixture::commercial();
        f.moved_away();
        f.l.ask();
        f.registry.lock().unwrap().active = None;
        assert_eq!(f.l.begin().unwrap(), (Mode::Commercial { number: 427193 }, false));
    }

    #[test]
    fn offline_the_service_stays_commercial() {
        let f = Fixture::commercial().offline();
        f.l.ask();
        assert_eq!(f.l.begin().unwrap(), (Mode::Commercial { number: 427193 }, true));
    }

    #[test]
    fn a_lost_receipt_is_asked_for_before_the_start() {
        let f = Fixture::commercial().without_receipt();
        assert_eq!(f.l.begin().unwrap(), (Mode::Commercial { number: 427193 }, false));
        let f = f.without_receipt().offline();
        refuses(&f, "is not confirmed for this computer", "use commercial --move");
    }

    #[test]
    fn without_its_file_commercial_mode_does_not_start() {
        for damaged in [false, true] {
            let f = Fixture::commercial();
            let path = f.dir.path().join("data/licence/licence");
            if damaged {
                std::fs::write(path, "damaged").unwrap()
            } else {
                std::fs::remove_file(path).unwrap()
            }
            refuses(&f, "missing or damaged", "licence load FILE");
        }
    }

    #[test]
    fn nothing_personal_is_said() {
        let f = Fixture::new();
        let mut said = vec![f.l.load(&f.file(427193), agreed).unwrap(), f.l.use_commercial(agreed).unwrap()];
        said.extend([f.l.status(), f.l.ask()]);
        f.moved_away();
        said.extend([f.l.ask(), f.l.status(), f.l.begin().unwrap_err().to_string(), why(f.l.use_commercial(refused))]);
        said.push(f.l.remove().unwrap());
        let device = f.l.store.device().unwrap();
        for text in said {
            for secret in [BUYER, "id-427193", &device, "payload", "signature"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_the_files() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::commercial();
        for name in ["data/licence/licence", "data/licence/receipt", "data/licence/mode", "config/licence-device"] {
            let mode = std::fs::metadata(f.dir.path().join(name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
    }
}
