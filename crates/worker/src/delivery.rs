use std::fs::File;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use mimvox_engine_client::Killer;
use mimvox_licence::cloud::{Delivered, FileIn, Report};
use mimvox_worker::recipe::{MadeFile, Sink};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

use crate::transport::{LONG, SHORT, Server, TIMEOUT, Trouble, again};
use crate::watchdog::Watchdog;
use crate::{log, seconds};

/// Uploads and reports each file as it is made.
pub struct Delivery<'a> {
    server: &'a Server,
    killer: Killer,
    watchdog: &'a Watchdog,
    told: Option<Instant>,
    pub pct: f32,
    /// The server does not want the part any more.
    pub gone: bool,
    /// A file was uploaded and the server could not be told.
    pub unreported: bool,
    /// The store takes no file of this size.
    pub too_large: bool,
}

impl<'a> Delivery<'a> {
    pub fn new(server: &'a Server, killer: Killer, watchdog: &'a Watchdog) -> Self {
        Self { server, killer, watchdog, told: None, pct: 0.0, gone: false, unreported: false, too_large: false }
    }

    fn deliver(&mut self, file: MadeFile) -> Result<(), Trouble> {
        let started = Instant::now();
        let hand_over = self.watchdog.hand_over();
        let unreadable = |_| Trouble::Lost("the file cannot be read");
        let mut hash = Sha256::new();
        let bytes = std::io::copy(&mut File::open(&file.path).map_err(unreadable)?, &mut hash).map_err(unreadable)?;
        let sha256 = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();

        let wanted = FileIn { name: file.name, bytes };
        let mut forbidden = false;
        // Each try has a new link: the store refuses an old one. A server away for all of LONG ends the tries, and so
        // does a store that forbids a second one: it may say so only after it took the whole file.
        again(SHORT, || match again(LONG, || self.server.link(&wanted)) {
            Ok(link) => {
                hand_over.moved();
                match self.server.upload(&file.path, bytes, &link, hand_over.left(), || hand_over.moved()) {
                    Err(Trouble::NotStored(StatusCode::FORBIDDEN)) if forbidden => {
                        Ok(Err(Trouble::NotStored(StatusCode::FORBIDDEN)))
                    }
                    sent => {
                        forbidden |= matches!(sent, Err(Trouble::NotStored(StatusCode::FORBIDDEN)));
                        sent.map(Ok)
                    }
                }
            }
            Err(trouble) => Ok(Err(trouble)),
        })??;
        hand_over.moved();
        let delivered = Delivered { name: wanted.name, bytes, sha256, index: file.index };
        let report = Report { pct: self.pct, delivered: vec![delivered], end: None };
        again(LONG, || self.server.report(&report, TIMEOUT)).inspect_err(|_| self.unreported = true)?;
        log(format_args!("sent {bytes} bytes in {:.1} s", started.elapsed().as_secs_f32()));
        Ok(())
    }
}

impl Sink for Delivery<'_> {
    fn made(&mut self, file: MadeFile) -> anyhow::Result<()> {
        assert!(!cfg!(debug_assertions) || std::env::var_os("MIMVOX_WORKER_PANIC").is_none(), "asked for by a test");
        let sent = if self.gone { Err(Trouble::Gone) } else { self.deliver(file) };
        sent.map_err(|trouble| {
            self.gone |= matches!(trouble, Trouble::Gone);
            self.too_large |= matches!(trouble, Trouble::NotStored(StatusCode::PAYLOAD_TOO_LARGE));
            log(format_args!("a finished file was not delivered: {trouble}"));
            anyhow!("A finished file could not be sent: {trouble}.")
        })
    }

    fn collects(&mut self, within: Duration) {
        self.watchdog.allow(within);
    }

    fn progress(&mut self, pct: f32) {
        self.pct = pct;
        if self.gone || self.told.is_some_and(|told| told.elapsed() < seconds(15)) {
            return;
        }
        self.told = Some(Instant::now());
        if let Err(Trouble::Gone) = self.server.report(&Report { pct, delivered: vec![], end: None }, TIMEOUT) {
            self.gone = true;
            self.killer.kill();
        }
    }
}
