use std::fmt;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use mimvox_engine_client::path::FullPath;
use mimvox_licence::cloud::{FileIn, Link, Report, Work};
use reqwest::blocking::{Body, Client, RequestBuilder, Response};
use reqwest::{StatusCode, Url, redirect};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{log, seconds};

pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Seconds in which an upload must send a byte or be answered. A socket holds a few MiB that the store has yet to take.
const STALLED: u64 = 120;
/// Seconds between the tries of a request.
pub const SHORT: &[u64] = &[1, 4, 16];
/// For the server, where finished work would be lost without its answer: a restart of it takes longer than SHORT.
pub const LONG: &[u64] = &[60; 4];

/// Why a request failed. A link is a key, so this never holds one.
#[derive(Debug)]
pub enum Trouble {
    /// The server does not want the part any more.
    Gone,
    Answered(StatusCode),
    /// The store's answer to an upload; the next try has a new link.
    NotStored(StatusCode),
    Lost(&'static str),
}

impl Trouble {
    /// The same request may be answered otherwise a little later.
    fn passes(&self) -> bool {
        match self {
            Self::Gone => false,
            Self::Answered(status) => !matches!(status.as_u16(), 400 | 401 | 403 | 404),
            Self::NotStored(status) => *status != StatusCode::PAYLOAD_TOO_LARGE,
            Self::Lost(_) => true,
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gone => f.write_str("the part is no longer wanted"),
            Self::Answered(status) | Self::NotStored(status) => write!(f, "the answer was {}", status.as_u16()),
            Self::Lost(why) => f.write_str(why),
        }
    }
}

impl From<reqwest::Error> for Trouble {
    fn from(error: reqwest::Error) -> Self {
        Self::Lost(if error.is_timeout() {
            "the request timed out"
        } else if error.is_connect() {
            "there was no connection"
        } else {
            "the request failed"
        })
    }
}

/// Asks again after each of the waits, until an answer that will not change.
pub fn again<T>(waits: &[u64], mut ask: impl FnMut() -> Result<T, Trouble>) -> Result<T, Trouble> {
    for &wait in waits {
        match ask() {
            Err(trouble) if trouble.passes() => {
                log(format_args!("{trouble}; trying again in {wait} s"));
                std::thread::sleep(seconds(wait));
            }
            settled => return settled,
        }
    }
    ask()
}

pub struct Server {
    http: Client,
    work: String,
    /// The bits of the last progress the server took.
    pct: AtomicU32,
}

impl Server {
    pub fn new(work: &str) -> Result<Self, Trouble> {
        let url = address(work)?;
        let mut http = Client::builder().redirect(redirect::Policy::none()).connect_timeout(TIMEOUT).timeout(TIMEOUT);
        if url.scheme() == "http" {
            http = http.no_proxy();
        }
        Ok(Self { http: http.build()?, work: work.trim_end_matches('/').to_owned(), pct: AtomicU32::default() })
    }

    pub fn work(&self) -> Result<Work, Trouble> {
        read(wanted(self.http.get(address(&self.work)?))?)
    }

    pub fn link(&self, file: &FileIn) -> Result<Link, Trouble> {
        read(wanted(self.post("link", file)?)?)
    }

    pub fn report(&self, report: &Report, within: Duration) -> Result<(), Trouble> {
        wanted(self.post("report", report)?.timeout(within))?;
        self.pct.store(report.pct.to_bits(), Ordering::Relaxed);
        Ok(())
    }

    /// The progress in the last report that was sent.
    pub fn reported(&self) -> f32 {
        f32::from_bits(self.pct.load(Ordering::Relaxed))
    }

    pub fn download(&self, link: &Link, to: &FullPath) -> Result<u64, Trouble> {
        let mut answer = accepted(self.http.get(address(&link.url)?))?;
        let mut file = to.create().map_err(|_| Trouble::Lost("the file cannot be written"))?;
        std::io::copy(&mut answer, &mut file).map_err(|_| Trouble::Lost("the download was cut"))
    }

    pub fn upload(
        &self,
        file: &Path,
        bytes: u64,
        link: &Link,
        within: Duration,
        moved: impl Fn(),
    ) -> Result<(), Trouble> {
        let file = File::open(file).map_err(|_| Trouble::Lost("the file cannot be read"))?;
        let (tell, told) = mpsc::channel();
        let request = self.http.put(address(&link.url)?).timeout(within);
        let request = request.body(Body::sized(Sent { file, tell: tell.clone() }, bytes));
        // A blocking request has a time limit only for the whole, so a stalled one is left behind.
        std::thread::spawn(move || {
            let _ = tell.send(Some(accepted(request).map(drop)));
        });
        loop {
            match told.recv_timeout(seconds(STALLED)) {
                Ok(None) => moved(),
                Ok(Some(Err(Trouble::Answered(status)))) => return Err(Trouble::NotStored(status)),
                Ok(Some(settled)) => return settled,
                Err(_) => return Err(Trouble::Lost("the store took nothing any more")),
            }
        }
    }

    fn post(&self, what: &str, body: &impl Serialize) -> Result<RequestBuilder, Trouble> {
        let body = serde_json::to_vec(body).map_err(|_| Trouble::Lost("the request cannot be written"))?;
        let url = address(&format!("{}/{what}", self.work))?;
        Ok(self.http.post(url).header("Content-Type", "application/json").body(body))
    }
}

/// Tells of each read, and fails once nobody waits for the upload.
struct Sent {
    file: File,
    tell: Sender<Option<Result<(), Trouble>>>,
}

impl Read for Sent {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        self.tell.send(None).map_err(|_| ErrorKind::BrokenPipe)?;
        self.file.read(to)
    }
}

fn address(link: &str) -> Result<Url, Trouble> {
    let url = Url::parse(link).map_err(|_| Trouble::Lost("the link is not an address"))?;
    let local = |host: &str| {
        host == "localhost" || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if url.host_str().is_some_and(local) => Ok(url),
        _ => Err(Trouble::Lost("the link is neither https nor a local http address")),
    }
}

fn accepted(request: RequestBuilder) -> Result<Response, Trouble> {
    let answer = request.send()?;
    if answer.status().is_success() { Ok(answer) } else { Err(Trouble::Answered(answer.status())) }
}

fn wanted(request: RequestBuilder) -> Result<Response, Trouble> {
    accepted(request).map_err(|trouble| match trouble {
        Trouble::Answered(StatusCode::GONE) => Trouble::Gone,
        other => other,
    })
}

fn read<T: DeserializeOwned>(answer: Response) -> Result<T, Trouble> {
    serde_json::from_slice(&answer.bytes()?).map_err(|_| Trouble::Lost("the answer cannot be read"))
}
