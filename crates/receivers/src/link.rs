//! The host's side: `mimvox-server link`, one worker process of the engine for each receiver.

mod card;
mod files;

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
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
use crate::wire::{FileRef, Hello, MAX_NAME, Message, Model, State, clean};
use card::Card;
use files::Files;

const APP: &str = env!("CARGO_PKG_VERSION");
const HELLO_LIMIT: Duration = Duration::from_secs(10);
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(30);
/// A neighbour is remembered for up to 45 s and asked about for 8 s more before Linux gives it up.
const LEFT: Duration = Duration::from_secs(60);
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
    async fn connect(&mut self, results: Folder, left: bool) -> Result<Peer, Why> {
        let (tx, mut rx) = match self {
            Self::Computer { place, code, meeting } => {
                either_way(place.as_ref(), meeting.as_deref(), code, results, left).await?
            }
            Self::Card(card) => card.connect(results).await?,
        };
        let hello =
            Hello { protocol: crate::PROTOCOL, app: APP.into(), name: computer_name(), system: "".into(), state: None };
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
}

/// The input ended or said `quit`.
struct Quit;

async fn serve(mut way: Way, data_dir: FullPath, orders: UnboundedReceiver<Value>, out: mpsc::Sender<Value>) {
    // Each block then names the folder of its `out`.
    let results = Folder { path: data_dir, private: false, max_file: MAX_RESULT };
    let mut link = Link { orders, out, files: Files::default(), shown: None };
    let mut wait = FIRST_WAIT;
    let mut met_until: Option<Instant> = None;
    loop {
        let left = met_until.is_some_and(|at| at.elapsed() < LEFT);
        let Ok(met) = link.unconnected(way.connect(results.clone(), left)).await else { break };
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
    out: FullPath,
    /// What the receiver may still ask for.
    files: Vec<HashedFile>,
    result: Option<Result<Received, io::Error>>,
    /// Answered already; the receiver has not given its slot back yet.
    cancelled: bool,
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

    async fn not_written(&self, id: u64, e: &io::Error) {
        let full = matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded);
        let code = if full { "disk_full" } else { "internal" };
        self.fail(id, code, &format!("the block could not be written: {e}"), full.then_some(code)).await;
    }

    async fn connected(&mut self, hello: &Hello) {
        let name = |text: &str| clean(text, MAX_NAME);
        let State { device, models, busy } = hello.state.clone().unwrap_or_default();
        let models: Vec<Model> =
            models.iter().take(MAX_MODELS).map(|m| Model { id: name(&m.id), status: name(&m.status) }).collect();
        self.show(json!({
            "event": "state", "connected": true, "name": name(&hello.name), "app": name(&hello.app),
            "system": name(&hello.system), "device": name(&device), "models": models, "busy": busy,
        }))
        .await;
    }

    async fn disconnected(&mut self, why: Why) {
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
                ("cancel", Some(id)) => return Ok(Order::Cancel(id)),
                (_, Some(id)) => return Ok(Order::Unknown(id)),
                _ => {}
            }
        }
    }

    async fn unknown(&self, id: u64) {
        self.fail(id, "bad_request", "a link only makes blocks", None).await;
    }

    /// Waits for `what`; blocks that are asked for meanwhile fail at once.
    async fn unconnected<T>(&mut self, what: impl Future<Output = T>) -> Result<T, Quit> {
        tokio::pin!(what);
        loop {
            tokio::select! {
                done = &mut what => return Ok(done),
                order = self.order() => match order? {
                    Order::Synth(id, _) => self.lost(id).await,
                    Order::Unknown(id) => self.unknown(id).await,
                    Order::Cancel(_) => {}
                },
            }
        }
    }

    async fn session(&mut self, peer: Peer) -> Result<Why, Quit> {
        let Peer { mut hello, tx, mut rx } = peer;
        self.connected(&hello).await;
        let mut sending = JoinSet::new();
        let mut talk = Talk { messages: pump(&mut sending, &tx), files: pump(&mut sending, &tx), job: None };
        drop(tx);
        let mut held: VecDeque<(u64, Value)> = VecDeque::new();
        let ended = loop {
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
                order = self.order() => match order? {
                    Order::Synth(id, params) => held.push_back((id, params)),
                    Order::Cancel(id) => {
                        let waiting = held.len();
                        held.retain(|(held, _)| *held != id);
                        if held.len() < waiting || talk.cancel(id) {
                            self.fail(id, "cancelled", "cancelled", None).await;
                        }
                    }
                    Order::Unknown(id) => self.unknown(id).await,
                },
                Some(_) = sending.join_next() => break why("lost"),
            }
            while talk.job.is_none()
                && let Some((id, params)) = held.pop_front()
            {
                talk.start(self, &mut rx, id, &params).await;
            }
        };
        for id in talk.job.iter().filter(|j| !j.cancelled).map(|j| j.id).chain(held.iter().map(|(id, _)| *id)) {
            self.lost(id).await;
        }
        Ok(ended)
    }
}

enum Order {
    Synth(u64, Value),
    Cancel(u64),
    Unknown(u64),
}

/// What is sent waits here and not in the session, which has to go on listening. Ends when the connection does.
enum Outgoing {
    Message(Message),
    File(HashedFile),
}

fn pump(sending: &mut JoinSet<()>, tx: &Sender) -> UnboundedSender<Outgoing> {
    let (queue, mut queued) = mpsc::unbounded_channel();
    let tx = tx.clone();
    sending.spawn(async move {
        while let Some(next) = queued.recv().await {
            let sent = match next {
                Outgoing::Message(message) => tx.send(&message).await,
                Outgoing::File(file) => tx.send_file(file).await,
            };
            if sent.is_err() {
                break;
            }
        }
    });
    queue
}

/// The blocks of one connection, one at a time.
struct Talk {
    messages: UnboundedSender<Outgoing>,
    /// Apart from the messages, so that a cancel does not wait for a file.
    files: UnboundedSender<Outgoing>,
    job: Option<Job>,
}

impl Talk {
    async fn start(&mut self, link: &mut Link, rx: &mut Receiver, id: u64, asked: &Value) {
        let out = FullPath::full(asked["out"].as_str().unwrap_or_default());
        let Some((out, folder)) = out.ok().and_then(|out| out.parent().map(|folder| (out, folder))) else {
            return link.fail(id, "bad_request", "`out` is not a full path", None).await;
        };
        let (refs, files) = match link.files.of(asked) {
            Ok(files) => files,
            Err(e) => return link.fail(id, "not_found", &format!("the voice cannot be read: {e}"), None).await,
        };
        rx.files_into(folder);
        let mut params = json!({});
        for key in ["backend", "text", "lang", "commercial", "params"] {
            params[key] = asked[key].clone();
        }
        let _ = self.messages.send(Outgoing::Message(Message::Run { id, op: "synth".into(), params, files: refs }));
        self.job = Some(Job { id, out, files, result: None, cancelled: false });
    }

    /// False when that block is not made any more.
    fn cancel(&mut self, id: u64) -> bool {
        let Some(job) = self.job.as_mut().filter(|j| j.id == id && !j.cancelled) else { return false };
        job.cancelled = true;
        let _ = self.messages.send(Outgoing::Message(Message::Cancel { id }));
        true
    }

    async fn take(&mut self, link: &Link, incoming: Incoming) -> Result<(), Why> {
        match incoming {
            Incoming::File(file) => self.result(Ok(file)),
            Incoming::Failed { error, .. } => self.result(Err(error)),
            Incoming::Message(Message::Need { id, sha256 }) => {
                let Some(job) = self.job.as_mut().filter(|j| j.id == id && !j.cancelled) else { return Ok(()) };
                for sha256 in sha256 {
                    let at = job.files.iter().position(|f| f.sha256 == sha256).ok_or_else(|| why("lost"))?;
                    let _ = self.files.send(Outgoing::File(job.files.swap_remove(at)));
                }
            }
            Incoming::Message(Message::Done { id, result, files }) => {
                let Some(job) = self.job.take_if(|j| j.id == id) else { return Ok(()) };
                if !job.cancelled {
                    job.finish(link, result, &files).await?;
                }
            }
            Incoming::Message(Message::Error { id: Some(id), code, message, reason }) => {
                if let Some(job) = self.job.take_if(|j| j.id == id)
                    && !job.cancelled
                {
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

    fn result(&mut self, result: Result<Received, io::Error>) {
        if let Some(job) = self.job.as_mut().filter(|j| !j.cancelled) {
            job.result = Some(result);
        }
    }
}

impl Job {
    async fn finish(self, link: &Link, mut result: Value, files: &[FileRef]) -> Result<(), Why> {
        let written = match self.result {
            Some(Ok(got)) if files.iter().any(|f| f.role == "out" && f.sha256 == got.sha256) && result.is_object() => {
                got.file.persist(&self.out).map(|_| ()).map_err(|e| e.error)
            }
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
