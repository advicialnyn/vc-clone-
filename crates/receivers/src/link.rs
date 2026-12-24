//! The host's side: `mimvox-server link`, one worker process of the engine for each receiver.

mod card;
mod files;

use std::io::{self, BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use mimvox_engine_client::path::FullPath;
use serde_json::{Value, json};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use crate::address::{self, Address, Code};
use crate::channel::{self, Fault, Folder, HashedFile, Incoming, Received, Receiver, Sender};
use crate::reach;
use crate::receiver::computer_name;
use crate::through::{self, NoWay};
use crate::wire::{Hello, MAX_NAME, Message, Model, State, clean};
use card::Card;
use files::{Files, Part, Voice};

const APP: &str = env!("CARGO_PKG_VERSION");
const HELLO_LIMIT: Duration = Duration::from_secs(10);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(30);
/// A neighbour is remembered for up to 45 s and asked about for 8 s more before Linux gives it up.
const LEFT: Duration = Duration::from_secs(60);
/// For the last word to a receiver.
const BYE_WAIT: Duration = Duration::from_secs(1);
const MAX_RESULT: u64 = 1 << 28;
const MAX_ANSWERS: usize = 64;
const MAX_MODELS: usize = 32;
const MAX_ERROR: usize = 300;

/// Both computers are known to the meeting point, and no packet of one reaches the other.
const NO_WAY: &str = "no_way";
/// The meeting point does not answer.
const NO_SERVER: &str = "no_server";

/// Why there is no connection, in the words of the `state` event.
#[derive(Debug)]
struct Why {
    reason: &'static str,
    /// The host a busy receiver helps.
    by: Option<String>,
    /// The version of Mimvox on a receiver that speaks another protocol.
    app: Option<String>,
}

fn why(reason: &'static str) -> Why {
    Why { reason, by: None, app: None }
}

fn refused(code: &str, message: &str) -> Why {
    let message = clean(message, MAX_NAME);
    match code {
        "busy" => Why { by: Some(message), ..why("busy") },
        "protocol" => Why { app: Some(message), ..why("protocol") },
        _ => why("lost"),
    }
}

impl From<Fault> for Why {
    fn from(fault: Fault) -> Self {
        why(match fault {
            Fault::Refused => "refused",
            Fault::Silent => reach::UNREACHABLE,
            Fault::Lost(_) | Fault::Broken(_) => "lost",
        })
    }
}

/// Runs until its input ends: the address, then the engine's requests, a line each.
pub fn run(data_dir: &FullPath) -> anyhow::Result<()> {
    println!("{}", json!({ "event": "ready" }));
    let mut first = String::new();
    if io::stdin().lock().read_line(&mut first)? == 0 {
        return Ok(());
    }
    let first: Value = serde_json::from_str(&first).ok().context("the first line is not JSON")?;
    let way = match address::parse(first["address"].as_str().unwrap_or_default())? {
        Address::Net { host, port, code } => {
            Way::Computer { place: Some((host, port)), code, meeting: through::meeting() }
        }
        Address::Code(code) => Way::Computer { place: None, code, meeting: through::meeting() },
        // Before the first thread starts, as changing the environment requires.
        Address::Card(n) => {
            let commercial = serde_json::from_value(first["commercial"].clone()).context("no number of a licence")?;
            Way::Card(Card::new(data_dir, n, commercial)?)
        }
    };
    drop(first);

    let (lines, orders) = mpsc::unbounded_channel();
    std::thread::Builder::new().name("link-stdin".into()).spawn(move || {
        for line in io::stdin().lock().split(b'\n') {
            let Ok(line) = line else { break };
            if let Ok(order) = serde_json::from_slice(&line)
                && lines.send(order).is_err()
            {
                break;
            }
        }
    })?;
    let (out, mut answers) = mpsc::channel::<Value>(MAX_ANSWERS);
    let printer = std::thread::Builder::new().name("link-stdout".into()).spawn(move || {
        while let Some(answer) = answers.blocking_recv() {
            let mut stdout = io::stdout().lock();
            if writeln!(stdout, "{answer}").and_then(|()| stdout.flush()).is_err() {
                break;
            }
        }
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        serve(way, data_dir.clone(), orders, out).await;
        through::left().await;
    });
    // A name that is still being looked up must not hold up the end.
    runtime.shutdown_background();
    if printer.join().is_err() {
        bail!("cannot write the answers");
    }
    Ok(())
}

enum Way {
    Computer { place: Option<(String, u16)>, code: Code, meeting: Option<String> },
    Card(Card),
}

/// A receiver that has said hello.
struct Peer {
    hello: Hello,
    tx: Sender,
    rx: Receiver,
}

impl Way {
    /// `left`: the receiver was connected a moment ago.
    async fn connect(&mut self, results: Folder, left: bool, session: &str) -> Result<Peer, Why> {
        let (tx, mut rx) = match self {
            Self::Computer { place, code, meeting } => {
                either_way(place.as_ref(), meeting.as_deref(), code, results, left).await?
            }
            Self::Card(card) => card.connect(results).await?,
        };
        let hello = Hello {
            protocol: crate::PROTOCOL,
            app: APP.into(),
            name: computer_name(),
            session: Some(session.to_owned()),
            ..Hello::default()
        };
        tx.send(&Message::Hello(hello)).await?;
        match timeout(HELLO_LIMIT, rx.recv()).await.map_err(|_| why(reach::UNREACHABLE))?? {
            Incoming::Message(Message::Hello(hello)) if hello.protocol == crate::PROTOCOL => Ok(Peer { hello, tx, rx }),
            Incoming::Message(Message::Hello(hello)) => Err(refused("protocol", &hello.app)),
            Incoming::Message(Message::Error { code, message, .. }) => Err(refused(&code, &message)),
            _ => Err(why("lost")),
        }
    }

    async fn close(self) {
        if let Self::Card(card) = self {
            card.close().await;
        }
    }
}

async fn straight(
    (host, port): &(String, u16),
    code: &Code,
    results: Folder,
    left: bool,
) -> Result<(Sender, Receiver), Why> {
    let stream = reach::dial(host, *port, left).await.map_err(why)?;
    let _ = stream.set_nodelay(true);
    Ok(channel::connect(stream, code, results).await?)
}

async fn around(meeting: Option<&str>, code: &Code, results: Folder) -> Result<(Sender, Receiver), Why> {
    let stream = through::dial(meeting.ok_or_else(|| why(NO_SERVER))?, code).await.map_err(|e| {
        why(match e {
            NoWay::Blocked => NO_WAY,
            NoWay::NoMeeting => NO_SERVER,
            NoWay::Nobody => reach::UNREACHABLE,
        })
    })?;
    eprintln!("mimvox-server link: connected through the firewalls");
    Ok(channel::connect(stream, code, results).await?)
}

/// What to say when neither way leads there. In the same network the port knows best what is wrong.
fn worst(port: Why, around: Why) -> Why {
    match around.reason {
        NO_WAY => around,
        NO_SERVER if port.reason == reach::SILENT => around,
        _ => port,
    }
}

/// The port of the receiver gets a moment alone; then the way through firewalls is tried beside it.
async fn either_way(
    place: Option<&(String, u16)>,
    meeting: Option<&str>,
    code: &Code,
    results: Folder,
    left: bool,
) -> Result<(Sender, Receiver), Why> {
    const ALONE: Duration = Duration::from_millis(500);
    let around = around(meeting, code, results.clone());
    let Some(place) = place else { return around.await };
    let straight = straight(place, code, results, left);
    if meeting.is_none() {
        return straight.await;
    }
    tokio::pin!(straight, around);
    match timeout(ALONE, &mut straight).await {
        Ok(Ok(met)) => return Ok(met),
        Ok(Err(port)) => return around.await.map_err(|e| worst(port, e)),
        Err(_) => {}
    }
    tokio::select! {
        met = &mut straight => match met {
            Ok(met) => Ok(met),
            Err(port) => around.await.map_err(|e| worst(port, e)),
        },
        met = &mut around => match met {
            Ok(met) => Ok(met),
            Err(e) => straight.await.map_err(|port| worst(port, e)),
        },
    }
}

struct Link {
    orders: UnboundedReceiver<Value>,
    out: mpsc::Sender<Value>,
    files: Files,
    /// The state told last.
    shown: Option<Value>,
    /// Asked for and not answered, in this order.
    jobs: Vec<Job>,
    /// The same for what concerns trained voices, which waits for no block.
    asks: Vec<Ask>,
    /// Cancelled while there was no connection; the receiver does not know yet.
    given_up: Vec<u64>,
    /// The engine of another card ends its connection only when it dies, perhaps of the block at work.
    keeps: bool,
    /// Without a connection by then, the receiver has dropped its blocks.
    kept_until: Option<Instant>,
}

/// The input ended or said `quit`.
struct Quit;

async fn serve(mut way: Way, data_dir: FullPath, orders: UnboundedReceiver<Value>, out: mpsc::Sender<Value>) {
    // Each block then names the folder of its `out`.
    let results = Folder { path: data_dir, private: false, max_file: MAX_RESULT };
    let session = Code::random().grouped();
    let (jobs, asks, given_up) = (Vec::new(), Vec::new(), Vec::new());
    let (files, keeps) = (Files::default(), matches!(way, Way::Computer { .. }));
    let mut link = Link { orders, out, files, shown: None, jobs, asks, given_up, keeps, kept_until: None };
    let mut wait = FIRST_WAIT;
    let mut met_until: Option<Instant> = None;
    loop {
        let left = met_until.is_some_and(|at| at.elapsed() < LEFT);
        let Ok(met) = link.unconnected(way.connect(results.clone(), left, &session)).await else { break };
        let ended = match met {
            Ok(peer) => {
                wait = FIRST_WAIT;
                let Ok(ended) = link.session(peer).await else { break };
                met_until = Some(Instant::now());
                ended
            }
            Err(ended) => ended,
        };
        link.disconnected(ended).await;
        if link.unconnected(tokio::time::sleep(wait)).await.is_err() {
            break;
        }
        wait = (wait * 2).min(LAST_WAIT);
    }
    way.close().await;
}

struct Job {
    id: u64,
    asked: Value,
    out: FullPath,
    /// What the receiver may still ask for; empty until it has been told of the block on this connection.
    files: Vec<HashedFile>,
    told: bool,
    /// Answered already; the receiver has not given its slot back yet.
    cancelled: bool,
}

/// A trained voice for the receiver, or without one that it deletes those it has.
struct Ask {
    id: u64,
    voice: Option<Arc<Voice>>,
    told: bool,
}

impl Ask {
    fn message(&self) -> Message {
        let (op, params, files) = match &self.voice {
            Some(v) => ("voice", json!({ "sha256": v.sha256, "size": v.size }), v.parts.clone()),
            None => ("forget", json!({}), Vec::new()),
        };
        Message::Run { id: self.id, op: op.into(), params, files }
    }
}

impl Link {
    /// Waits while the engine does not read, so that a receiver cannot fill the memory.
    async fn tell(&self, message: Value) {
        let _ = self.out.send(message).await;
    }

    async fn show(&mut self, state: Value) {
        if self.shown.as_ref() != Some(&state) {
            self.tell(state.clone()).await;
            self.shown = Some(state);
        }
    }

    async fn fail(&self, id: u64, code: &str, message: &str, reason: Option<&str>) {
        self.tell(json!({ "id": id, "ok": false, "code": code, "error": message, "reason": reason })).await;
    }

    async fn lost(&self, id: u64) {
        self.fail(id, "lost", "the receiver is not connected", None).await;
    }

    async fn all_lost(&mut self) {
        (self.kept_until, self.given_up) = (None, Vec::new());
        for job in std::mem::take(&mut self.jobs).iter().filter(|j| !j.cancelled) {
            self.lost(job.id).await;
        }
        for ask in std::mem::take(&mut self.asks) {
            self.lost(ask.id).await;
        }
    }

    async fn not_written(&self, id: u64, e: &io::Error) {
        let full = matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded);
        let code = if full { "disk_full" } else { "internal" };
        self.fail(id, code, &format!("the block could not be written: {e}"), full.then_some(code)).await;
    }

    async fn connected(&mut self, hello: &Hello) {
        let name = |text: &str| clean(text, MAX_NAME);
        let State { device, models, busy, converts } = hello.state.clone().unwrap_or_default();
        let models: Vec<Model> =
            models.iter().take(MAX_MODELS).map(|m| Model { id: name(&m.id), status: name(&m.status) }).collect();
        let mut event = json!({
            "event": "state", "connected": true, "name": name(&hello.name), "app": name(&hello.app),
            "system": name(&hello.system), "device": name(&device), "models": models, "busy": busy,
        });
        if hello.ahead > 0 {
            event["ahead"] = hello.ahead.into();
        }
        if let Some(converts) = converts {
            event["converts"] = name(&converts).into();
        }
        self.show(event).await;
    }

    async fn disconnected(&mut self, why: Why) {
        // Somebody else is there now, or another code.
        if matches!(why.reason, "busy" | "refused" | "protocol") {
            self.all_lost().await;
        }
        let mut event = json!({ "event": "state", "connected": false, "reason": why.reason });
        if let Some(by) = why.by {
            event["by"] = by.into();
        }
        if let Some(app) = why.app {
            event["app"] = app.into();
        }
        self.show(event).await;
    }

    /// The next request; a cancel and a quit have no answer of their own.
    async fn order(&mut self) -> Result<Order, Quit> {
        loop {
            let Some(order) = self.orders.recv().await else { return Err(Quit) };
            let id = order["id"].as_u64();
            match (order["op"].as_str().unwrap_or_default(), id) {
                ("quit", _) => return Err(Quit),
                ("synth", Some(id)) => return Ok(Order::Synth(id, order)),
                ("voice", Some(id)) => return Ok(Order::Voice(id, order)),
                ("forget", Some(id)) => return Ok(Order::Forget(id)),
                ("cancel", Some(id)) => return Ok(Order::Cancel(id)),
                (_, Some(id)) => return Ok(Order::Unknown(id)),
                _ => {}
            }
        }
    }

    async fn unknown(&self, id: u64) {
        self.fail(id, "bad_request", "a link only makes blocks", None).await;
    }

    /// Waits for `what`; blocks that are asked for meanwhile fail at once, and those from before it in the end.
    async fn unconnected<T>(&mut self, what: impl Future<Output = T>) -> Result<T, Quit> {
        tokio::pin!(what);
        loop {
            let kept_until = self.kept_until;
            let too_long = async {
                match kept_until {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                done = &mut what => return Ok(done),
                () = too_long => {
                    let ids = self.jobs.iter().map(|j| j.id).chain(self.asks.iter().map(|a| a.id)).collect();
                    self.all_lost().await;
                    // Should the receiver have noticed the break later, it still has them.
                    self.given_up = ids;
                }
                order = self.order() => match order? {
                    Order::Synth(id, _) | Order::Voice(id, _) | Order::Forget(id) => self.lost(id).await,
                    Order::Unknown(id) => self.unknown(id).await,
                    Order::Cancel(id) => {
                        if let Some(at) = self.jobs.iter().position(|j| j.id == id) {
                            self.jobs.remove(at);
                            self.given_up.push(id);
                            self.fail(id, "cancelled", "cancelled", None).await;
                        } else if let Some(at) = self.asks.iter().position(|a| a.id == id) {
                            self.asks.remove(at);
                            self.given_up.push(id);
                            self.fail(id, "cancelled", "cancelled", None).await;
                        }
                    }
                },
            }
        }
    }

    async fn session(&mut self, peer: Peer) -> Result<Why, Quit> {
        let Peer { mut hello, tx, mut rx } = peer;
        self.connected(&hello).await;
        self.kept_until = None;
        let mut sending = JoinSet::new();
        let [messages, files, voices] = std::array::from_fn(|_| pump(&mut sending, &tx));
        let mut talk = Talk { messages, files, voices, results: Vec::new(), ahead: hello.ahead };
        for id in self.given_up.drain(..) {
            let _ = talk.messages.send(Outgoing::Message(Message::Cancel { id }));
        }
        for job in &mut self.jobs {
            job.told = false;
        }
        for ask in &mut self.asks {
            ask.told = false;
        }
        let ended = loop {
            talk.tell(self, &mut rx).await;
            tokio::select! {
                incoming = rx.recv() => {
                    let incoming = match incoming {
                        Ok(incoming) => incoming,
                        Err(fault) => {
                            eprintln!("mimvox-server link: {fault}");
                            break fault.into();
                        }
                    };
                    if let Incoming::Message(Message::State(state)) = incoming {
                        hello.state = Some(state);
                        self.connected(&hello).await;
                    } else if let Err(ended) = talk.take(self, incoming).await {
                        break ended;
                    }
                }
                order = self.order() => match order {
                    Err(Quit) => {
                        let _ = timeout(BYE_WAIT, tx.send(&Message::Bye)).await;
                        return Err(Quit);
                    }
                    Ok(Order::Synth(id, asked)) => self.accept(id, asked).await,
                    Ok(Order::Voice(id, asked)) => self.accept_voice(id, asked).await,
                    Ok(Order::Forget(id)) => self.asks.push(Ask { id, voice: None, told: false }),
                    Ok(Order::Cancel(id)) => {
                        if talk.cancel(self, id) {
                            self.fail(id, "cancelled", "cancelled", None).await;
                        }
                    }
                    Ok(Order::Unknown(id)) => self.unknown(id).await,
                },
                Some(_) = sending.join_next() => break why("lost"),
            }
        };
        if self.keeps && hello.ahead > 0 && !(self.jobs.is_empty() && self.asks.is_empty()) {
            self.kept_until = Some(Instant::now() + crate::KEEP);
        } else {
            self.all_lost().await;
        }
        Ok(ended)
    }

    async fn accept(&mut self, id: u64, asked: Value) {
        match FullPath::full(asked["out"].as_str().unwrap_or_default()) {
            Ok(out) if out.parent().is_some() => {
                self.jobs.push(Job { id, asked, out, files: Vec::new(), told: false, cancelled: false });
            }
            _ => self.fail(id, "bad_request", "`out` is not a full path", None).await,
        }
    }

    async fn accept_voice(&mut self, id: u64, asked: Value) {
        let path = FullPath::full(asked["path"].as_str().unwrap_or_default());
        let read = tokio::task::spawn_blocking(move || Voice::read(path?)).await;
        match read.map_err(io::Error::other).flatten() {
            Ok(voice) => self.asks.push(Ask { id, voice: Some(Arc::new(voice)), told: false }),
            Err(e) => self.fail(id, "not_found", &format!("the trained voice cannot be read: {e}"), None).await,
        }
    }
}

enum Order {
    Synth(u64, Value),
    Voice(u64, Value),
    Forget(u64),
    Cancel(u64),
    Unknown(u64),
}

/// What is sent waits here and not in the session, which has to go on listening. Ends when the connection does.
enum Outgoing {
    Message(Message),
    File(HashedFile),
    Part(Part),
}

fn pump(sending: &mut JoinSet<()>, tx: &Sender) -> UnboundedSender<Outgoing> {
    let (queue, mut queued) = mpsc::unbounded_channel();
    let tx = tx.clone();
    sending.spawn(async move {
        while let Some(next) = queued.recv().await {
            let sent = match next {
                Outgoing::Message(message) => tx.send(&message).await,
                Outgoing::File(file) => tx.send_file(file).await,
                Outgoing::Part(part) => match part.open() {
                    Some(Ok(file)) => tx.send_file(file).await,
                    Some(Err(e)) => {
                        eprintln!("mimvox-server link: cannot read a trained voice: {e}");
                        break;
                    }
                    None => Ok(()),
                },
            };
            if sent.is_err() {
                break;
            }
        }
    });
    queue
}

/// One connection.
struct Talk {
    messages: UnboundedSender<Outgoing>,
    /// Apart from the messages, so that a cancel does not wait for a file.
    files: UnboundedSender<Outgoing>,
    /// Apart from those, so that a clip goes between two parts of a voice.
    voices: UnboundedSender<Outgoing>,
    /// Files that came in, until the `done` that names them.
    results: Vec<(String, Result<Received, io::Error>)>,
    /// How many blocks the receiver takes beside the one it works on; an older one takes none.
    ahead: usize,
}

impl Talk {
    /// Tells the receiver of the next blocks, as many as it takes.
    async fn tell(&mut self, link: &mut Link, rx: &mut Receiver) {
        for ask in link.asks.iter_mut().filter(|a| !a.told) {
            let _ = self.messages.send(Outgoing::Message(ask.message()));
            ask.told = true;
        }
        while link.jobs.iter().filter(|j| j.told).count() <= self.ahead
            && let Some(at) = link.jobs.iter().position(|j| !j.told)
        {
            let Job { id, asked, out, .. } = &link.jobs[at];
            let id = *id;
            let (refs, files) = match link.files.of(asked) {
                Ok(found) => found,
                Err(e) => {
                    link.jobs.remove(at);
                    link.fail(id, "not_found", &format!("the voice cannot be read: {e}"), None).await;
                    continue;
                }
            };
            if let Some(folder) = out.parent() {
                rx.files_into(folder);
            }
            let mut params = json!({});
            for key in ["backend", "text", "lang", "commercial", "params"] {
                params[key] = asked[key].clone();
            }
            if asked["convert"].is_object() {
                params["convert"] = asked["convert"].clone();
            }
            let _ = self.messages.send(Outgoing::Message(Message::Run { id, op: "synth".into(), params, files: refs }));
            let job = &mut link.jobs[at];
            (job.files, job.told) = (files, true);
        }
    }

    fn got(&self, id: u64) {
        if self.ahead > 0 {
            let _ = self.messages.send(Outgoing::Message(Message::Got { id }));
        }
    }

    /// False when that block is not made any more.
    fn cancel(&mut self, link: &mut Link, id: u64) -> bool {
        if let Some(at) = link.asks.iter().position(|a| a.id == id) {
            if link.asks.remove(at).told {
                let _ = self.messages.send(Outgoing::Message(Message::Cancel { id }));
            }
            return true;
        }
        let Some(at) = link.jobs.iter().position(|j| j.id == id && !j.cancelled) else { return false };
        if link.jobs[at].told {
            let _ = self.messages.send(Outgoing::Message(Message::Cancel { id }));
        }
        if link.jobs[at].told && self.ahead == 0 {
            link.jobs[at].cancelled = true;
        } else {
            link.jobs.remove(at);
        }
        true
    }

    async fn take(&mut self, link: &mut Link, incoming: Incoming) -> Result<(), Why> {
        match incoming {
            Incoming::File(file) => self.results.push((file.sha256.clone(), Ok(file))),
            Incoming::Failed { sha256, error } => self.results.push((sha256, Err(error))),
            Incoming::Message(Message::Need { id, sha256 }) if link.asks.iter().any(|a| a.id == id) => {
                let voice = link.asks.iter().find(|a| a.id == id).and_then(|a| a.voice.as_ref());
                for sha256 in sha256 {
                    let part = voice.and_then(|v| v.part(&sha256)).ok_or_else(|| why("lost"))?;
                    let _ = self.voices.send(Outgoing::Part(part));
                }
            }
            Incoming::Message(Message::Need { id, sha256 }) => {
                let Some(job) = link.jobs.iter_mut().find(|j| j.id == id && !j.cancelled) else { return Ok(()) };
                for sha256 in sha256 {
                    let at = job.files.iter().position(|f| f.sha256 == sha256).ok_or_else(|| why("lost"))?;
                    let _ = self.files.send(Outgoing::File(job.files.swap_remove(at)));
                }
            }
            Incoming::Message(Message::Done { id, .. }) if link.asks.iter().any(|a| a.id == id) => {
                let sha256 = link.asks.iter().find(|a| a.id == id).and_then(|a| a.voice.as_ref()).map(|v| &v.sha256);
                link.tell(json!({ "id": id, "ok": true, "result": { "sha256": sha256 } })).await;
                link.asks.retain(|a| a.id != id);
            }
            Incoming::Message(Message::Done { id, result, files }) => {
                let named = |sha: &String| files.iter().any(|f| f.role == "out" && f.sha256 == *sha);
                let at = self.results.iter().position(|(sha, _)| named(sha));
                let file = at.map(|at| self.results.remove(at).1);
                let job = link.jobs.iter().position(|j| j.id == id).map(|at| link.jobs.remove(at));
                if let Some(job) = job.filter(|j| !j.cancelled) {
                    job.finish(link, result, file).await?;
                }
                self.got(id);
            }
            Incoming::Message(Message::Error { id: Some(id), code, message, reason }) => {
                let ask = link.asks.iter().position(|a| a.id == id).map(|at| link.asks.remove(at)).is_some();
                let job = link.jobs.iter().position(|j| j.id == id).map(|at| link.jobs.remove(at));
                self.got(id);
                if ask || job.is_some_and(|j| !j.cancelled) {
                    // "lost" is the link's own word for a connection that is gone.
                    let code = if code == "lost" { "internal".into() } else { clean(&code, MAX_NAME) };
                    let reason = reason.map(|r| clean(&r, MAX_NAME));
                    link.fail(id, &code, &clean(&message, MAX_ERROR), reason.as_deref()).await;
                }
            }
            Incoming::Message(Message::Error { id: None, code, message, .. }) => return Err(refused(&code, &message)),
            Incoming::Message(_) => return Err(why("lost")),
        }
        Ok(())
    }
}

impl Job {
    async fn finish(self, link: &Link, mut result: Value, file: Option<io::Result<Received>>) -> Result<(), Why> {
        let written = match file {
            Some(Ok(got)) if result.is_object() => got.file.persist(&self.out).map(|_| ()).map_err(|e| e.error),
            Some(Err(e)) => Err(e),
            _ => {
                link.lost(self.id).await;
                return Err(why("lost"));
            }
        };
        match written {
            Ok(()) => {
                result["path"] = json!(self.out);
                link.tell(json!({ "id": self.id, "ok": true, "result": result })).await;
            }
            Err(e) => link.not_written(self.id, &e).await,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
