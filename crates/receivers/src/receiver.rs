//! The side that makes the speech: `mimvox-server receive` and the app in receiver mode.

use std::collections::{HashSet, VecDeque};
use std::future::pending;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mimvox_api::Hub;
use mimvox_engine_client::path::FullPath;
use mimvox_engine_client::protocol::EngineError;
use serde_json::{Value, json};
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::address::Code;
use crate::bridge::Bridge;
use crate::channel::{self, Fault, Folder, Incoming, Receiver as Rx, Sender as Tx};
use crate::files::{self, Files, MAX_FILE, OUT, Placed};
use crate::through::{News, Standing, Waiting as Around};
use crate::wire::{FileRef, Hello, MAX_NAME, Message, clean};

/// Connections that have not proved the code yet; one more closes one of them, so silent ones never keep a host out.
/// An app on macOS can have 256 files open.
const MAX_STRANGERS: usize = 128;
const HELLO_WAIT: Duration = Duration::from_secs(10);
/// How long the first host has to answer when a second one comes with the right code. On a line of 0.5 Mbit/s the ping
/// waits 4.9 s behind a result; the second host gives up after 10 s.
const SEAT_WAIT: Duration = Duration::from_secs(7);
/// Blocks that wait here beside the one at work.
const MAX_AHEAD: usize = 128;
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);
const APP: &str = env!("CARGO_PKG_VERSION");

/// Never the same folder twice: the engine may still write to that of a host that has left.
static FOLDERS: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, PartialEq)]
pub struct Listen {
    pub port: u16,
    pub code: Code,
    /// What a host shows this computer as.
    pub name: String,
    pub data_dir: FullPath,
    /// The meeting point, for hosts that the port does not let in.
    pub meeting: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    /// No host is connected. With a meeting point, whether a host finds the way without the port.
    Listening(SocketAddr, Option<Standing>),
    Connected {
        name: String,
    },
    Working {
        name: String,
    },
    Failed(Failure),
}

/// A kind, not a sentence: the app says it in its own language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    PortInUse(u16),
    PortDenied(u16),
    PortUnusable(u16),
}

type Report = Arc<dyn Fn(Status) + Send + Sync>;

/// Listens for one host at a time on [`Receiver::apply`]. Dropping it closes the port and cuts the host off.
pub struct Receiver {
    tx: mpsc::UnboundedSender<Option<Listen>>,
}

impl Receiver {
    pub fn start(rt: &Handle, hub: Hub, report: impl Fn(Status) + Send + Sync + 'static) -> Self {
        Self::start_keeping(rt, hub, crate::KEEP, report)
    }

    /// `keep`: how long what a host has left here waits for it after a break.
    pub fn start_keeping(
        rt: &Handle,
        hub: Hub,
        keep: Duration,
        report: impl Fn(Status) + Send + Sync + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        rt.spawn(async move { control(Bridge::start(hub), rx, keep, Arc::new(report)).await });
        Self { tx }
    }

    /// `None` stops listening. Another port, name or code cuts the host off; the same `Listen` changes nothing.
    pub fn apply(&self, want: Option<Listen>) {
        let _ = self.tx.send(want);
    }
}

struct Running {
    listen: Listen,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Running {
    async fn stop(self) {
        self.stop.cancel();
        let _ = self.task.await;
    }
}

async fn control(bridge: Bridge, mut rx: mpsc::UnboundedReceiver<Option<Listen>>, keep: Duration, report: Report) {
    let mut current: Option<Running> = None;
    while let Some(mut want) = rx.recv().await {
        while let Ok(newer) = rx.try_recv() {
            want = newer;
        }
        if want.is_some() && current.as_ref().map(|c| &c.listen) == want.as_ref() {
            continue;
        }
        if let Some(run) = current.take() {
            run.stop().await;
        }
        match want {
            Some(listen) => match bind(listen.port) {
                Ok((listener, addr)) => {
                    let stop = CancellationToken::new();
                    let host = Host {
                        listen: listen.clone(),
                        addr,
                        keep,
                        bridge: bridge.clone(),
                        report: report.clone(),
                        stop: stop.clone(),
                    };
                    current = Some(Running { listen, stop, task: tokio::spawn(host.serve(listener)) });
                }
                Err(failure) => report(Status::Failed(failure)),
            },
            None => report(Status::Off),
        }
    }
    if let Some(run) = current.take() {
        run.stop().await;
    }
}

fn listener(domain: Domain, addr: SocketAddr) -> io::Result<TcpListener> {
    let socket = Socket::new(domain, Type::STREAM, None)?;
    if domain == Domain::IPV6 {
        socket.set_only_v6(false)?;
    }
    // On Windows this would let two programs share the port.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    TcpListener::from_std(socket.into())
}

/// Every address of the computer, IPv6 and IPv4.
fn bind(port: u16) -> Result<(TcpListener, SocketAddr), Failure> {
    // Windows and macOS give a socket of both families a port another program has on IPv4, and that one gets the hosts.
    #[cfg(any(windows, target_os = "macos"))]
    let free = listener(Domain::IPV4, (Ipv4Addr::UNSPECIFIED, port).into()).map(drop);
    #[cfg(not(any(windows, target_os = "macos")))]
    let free: io::Result<()> = Ok(());
    let bound = match listener(Domain::IPV6, (Ipv6Addr::UNSPECIFIED, port).into()) {
        Err(e) if !matches!(e.kind(), io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied) => {
            listener(Domain::IPV4, (Ipv4Addr::UNSPECIFIED, port).into())
        }
        both => both,
    };
    free.and(bound).and_then(|l| l.local_addr().map(|addr| (l, addr))).map_err(|e| match e.kind() {
        io::ErrorKind::AddrInUse => Failure::PortInUse(port),
        io::ErrorKind::PermissionDenied => Failure::PortDenied(port),
        _ => {
            eprintln!("mimvox: cannot listen on port {port}: {e}");
            Failure::PortUnusable(port)
        }
    })
}

/// A host that has proved the code and said hello.
struct Guest {
    name: String,
    session: Option<String>,
    tx: Tx,
    rx: Rx,
    root: FullPath,
}

/// The host that is connected.
struct Seat {
    name: String,
    session: Option<String>,
    back: mpsc::UnboundedSender<Guest>,
    tx: Tx,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Seat {
    async fn leave(self) {
        self.stop.cancel();
        let _ = self.task.await;
    }
}

struct Host {
    listen: Listen,
    addr: SocketAddr,
    keep: Duration,
    bridge: Bridge,
    report: Report,
    stop: CancellationToken,
}

impl Host {
    async fn serve(self, listener: TcpListener) {
        if let Err(e) = files::clear(&self.listen.data_dir) {
            eprintln!("mimvox: cannot delete the files of the last host: {e}");
        }
        let mut around = self.listen.meeting.clone().map(|at| Around::start(at, &self.listen.code));
        let mut standing = around.is_some().then_some(Standing::Asking);
        (self.report)(Status::Listening(self.addr, standing));
        let mut strangers: JoinSet<Option<Guest>> = JoinSet::new();
        let mut waiting: Vec<(IpAddr, AbortHandle)> = Vec::new();
        let mut seat: Option<Seat> = None;
        loop {
            let news = async {
                match around.as_mut() {
                    Some(around) => around.next().await,
                    None => pending().await,
                }
            };
            let left = async {
                match seat.as_mut() {
                    Some(seat) => drop((&mut seat.task).await),
                    None => pending().await,
                }
            };
            tokio::select! {
                // In this order: the end of the listening also ends the host's session, and that is no return to waiting.
                biased;
                () = self.stop.cancelled() => break,
                () = left => {
                    seat = None;
                    (self.report)(Status::Listening(self.addr, standing));
                }
                Some(greeted) = strangers.join_next() => {
                    let Ok(Some(mut guest)) = greeted else { continue };
                    if let Some(first) = seat.as_mut().filter(|s| s.session.is_some() && s.session == guest.session) {
                        let tx = guest.tx.clone();
                        match first.back.send(guest) {
                            Ok(()) => {
                                first.tx = tx;
                                continue;
                            }
                            Err(ended) => guest = ended.0,
                        }
                    }
                    if let Some(first) = &seat {
                        let there = tokio::select! {
                            there = first.tx.alive(SEAT_WAIT) => there,
                            () = self.stop.cancelled() => break,
                        };
                        if there {
                            let name = first.name.clone();
                            tokio::spawn(refuse(guest.tx, guest.rx, "busy", name));
                            continue;
                        }
                    }
                    if let Some(first) = seat.take() {
                        first.leave().await;
                    }
                    seat = self.seat(guest, standing);
                }
                news = news => match news {
                    News::Host(stream) => {
                        let root = files::root(&self.listen.data_dir, FOLDERS.fetch_add(1, Ordering::Relaxed));
                        strangers.spawn(greet(stream, self.listen.code.clone(), root));
                    }
                    News::Standing(newer) => {
                        standing = Some(newer);
                        if seat.is_none() {
                            (self.report)(Status::Listening(self.addr, standing));
                        }
                    }
                },
                accepted = listener.accept() => match accepted {
                    Ok((stream, from)) => {
                        let _ = stream.set_nodelay(true);
                        waiting.retain(|(_, s)| !s.is_finished());
                        if waiting.len() >= MAX_STRANGERS && let Some(one) = surplus(&waiting) {
                            waiting.remove(one).1.abort();
                        }
                        let root = files::root(&self.listen.data_dir, FOLDERS.fetch_add(1, Ordering::Relaxed));
                        let greeting = strangers.spawn(greet(stream, self.listen.code.clone(), root));
                        waiting.push((from.ip(), greeting));
                    }
                    Err(_) => tokio::time::sleep(ACCEPT_PAUSE).await,
                },
            }
        }
        if let Some(seat) = seat {
            seat.leave().await;
        }
    }

    fn seat(&self, guest: Guest, standing: Option<Standing>) -> Option<Seat> {
        let files = match Files::new(guest.root.clone()) {
            Ok(files) => files,
            Err(e) => {
                eprintln!("mimvox: cannot make a folder for the files of a host: {e}");
                (self.report)(Status::Listening(self.addr, standing));
                return None;
            }
        };
        let stop = self.stop.child_token();
        let (name, bridge, report) = (self.listen.name.clone(), self.bridge.clone(), self.report.clone());
        let session = Session::new(&guest, files, name, bridge, report, self.keep);
        let (back, again) = mpsc::unbounded_channel();
        let task = tokio::spawn(session.run(guest.rx, again, stop.clone()));
        Some(Seat { name: guest.name, session: guest.session, back, tx: guest.tx, stop, task })
    }
}

/// The oldest connection of the address that has the most, so whoever opens many closes only their own.
fn surplus<T>(waiting: &[(IpAddr, T)]) -> Option<usize> {
    let of = |ip: IpAddr| waiting.iter().filter(|(other, _)| *other == ip).count();
    (0..waiting.len()).rev().max_by_key(|i| of(waiting[*i].0))
}

/// Takes the receiving half too: without it the connection ends before the answer is out.
async fn refuse(tx: Tx, _rx: Rx, code: &str, message: String) {
    let _ = tx.send(&Message::Error { id: None, code: code.into(), message, reason: None }).await;
}

/// One host on a connection that is there already, until it ends; for a second card of the host's own computer.
pub(crate) async fn serve_one<S>(stream: S, code: &Code, name: String, data_dir: &FullPath, bridge: Bridge)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    if let Err(e) = files::clear(data_dir) {
        eprintln!("mimvox: cannot delete the files of the last host: {e}");
    }
    let root = files::root(data_dir, FOLDERS.fetch_add(1, Ordering::Relaxed));
    let Some(guest) = greet(stream, code.clone(), root).await else { return };
    match Files::new(guest.root.clone()) {
        Ok(files) => {
            let session = Session::new(&guest, files, name, bridge, Arc::new(|_| {}), crate::KEEP);
            let (_, nobody) = mpsc::unbounded_channel();
            session.run(guest.rx, nobody, CancellationToken::new()).await;
        }
        Err(e) => eprintln!("mimvox: cannot make a folder for the files of a host: {e}"),
    }
}

async fn greet<S>(stream: S, code: Code, root: FullPath) -> Option<Guest>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let folder = Folder { path: root.clone(), private: true, max_file: MAX_FILE };
    let (tx, mut rx) = channel::accept(stream, &code, folder).await.ok()?;
    let hello = tokio::time::timeout(HELLO_WAIT, rx.recv()).await.ok()?.ok()?;
    let Incoming::Message(Message::Hello(hello)) = hello else { return None };
    if hello.protocol != crate::PROTOCOL {
        refuse(tx, rx, "protocol", APP.into()).await;
        return None;
    }
    let session = hello.session.map(|id| clean(&id, MAX_NAME)).filter(|id| !id.is_empty());
    Some(Guest { name: clean(&hello.name, MAX_NAME), session, tx, rx, root })
}

/// A block that has not begun; `missing` files are on their way.
struct Waiting {
    id: u64,
    params: Value,
    files: Vec<FileRef>,
    missing: HashSet<String>,
}

struct Block {
    id: u64,
    cancel: CancellationToken,
    task: JoinHandle<Made>,
}

impl Drop for Block {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// A block that has ended, until the host has it.
struct Made {
    id: u64,
    answer: Result<Value, EngineError>,
    out: Out,
}

struct Kept {
    made: Arc<Made>,
    /// On this connection.
    given: bool,
}

struct Out(FullPath);

impl Drop for Out {
    fn drop(&mut self) {
        let _ = self.0.remove_file();
    }
}

struct Session {
    host: String,
    own_name: String,
    /// The host hands over blocks ahead, and comes back for them after a break.
    ahead: bool,
    tx: Tx,
    files: Files,
    bridge: Bridge,
    report: Report,
    waiting: VecDeque<Waiting>,
    running: Option<Block>,
    /// Answers on their way.
    giving: JoinSet<()>,
    /// Made, and not known to have arrived: what is sent when a connection breaks may be lost on the way.
    kept: Vec<Kept>,
    /// The trained voices asked for and not here yet: the request and the hash.
    coming: Vec<(u64, String)>,
    /// The block at work may bring a voice back into the engine's memory after it was to be forgotten.
    forget_after: bool,
    keep: Duration,
    /// The host has said that it does not come back.
    bye: bool,
}

async fn ended(running: &mut Option<Block>) -> Option<Made> {
    match running {
        Some(block) => (&mut block.task).await.ok(),
        None => pending().await,
    }
}

impl Session {
    fn new(guest: &Guest, files: Files, own_name: String, bridge: Bridge, report: Report, keep: Duration) -> Self {
        Self {
            host: guest.name.clone(),
            own_name,
            ahead: guest.session.is_some(),
            tx: guest.tx.clone(),
            files,
            bridge,
            report,
            waiting: VecDeque::new(),
            running: None,
            giving: JoinSet::new(),
            kept: Vec::new(),
            coming: Vec::new(),
            forget_after: false,
            keep,
            bye: false,
        }
    }

    /// `back`: the same host again, on a new connection.
    async fn run(mut self, rx: Rx, mut back: mpsc::UnboundedReceiver<Guest>, stop: CancellationToken) {
        // Around all of it: whatever is being sent waits as long as the host does not read.
        tokio::select! {
            biased;
            () = stop.cancelled() => {}
            () = self.serve(rx, &mut back) => {}
        }
        let (block, files, bridge) = (self.running.take(), self.files, self.bridge);
        let forget = self.forget_after || files.has_trained_voices();
        if let Some(block) = &block {
            block.cancel.cancel();
        }
        if block.is_some() || forget {
            tokio::spawn(async move {
                if let Some(mut block) = block {
                    let _ = (&mut block.task).await;
                }
                drop(files);
                if forget {
                    bridge.forget().await;
                }
            });
        }
    }

    async fn serve(&mut self, mut rx: Rx, back: &mut mpsc::UnboundedReceiver<Guest>) {
        loop {
            let again = self.talk(&mut rx, back).await;
            drop(rx);
            self.giving.shutdown().await;
            self.kept.iter_mut().for_each(|kept| kept.given = false);
            let Some(guest) = (match again {
                Some(guest) => Some(guest),
                None => self.alone(back).await,
            }) else {
                return;
            };
            self.tx = guest.tx;
            rx = guest.rx;
            rx.files_into(self.files.root());
        }
    }

    /// Goes on with what the host has left here, until it is back or has been away for too long.
    async fn alone(&mut self, back: &mut mpsc::UnboundedReceiver<Guest>) -> Option<Guest> {
        let idle = self.waiting.is_empty() && self.running.is_none() && self.kept.is_empty();
        if !self.ahead || self.bye || idle && self.files.is_empty() {
            return None;
        }
        let too_long = tokio::time::sleep(self.keep);
        tokio::pin!(too_long);
        loop {
            tokio::select! {
                guest = back.recv() => return guest,
                () = &mut too_long => return None,
                made = ended(&mut self.running) => {
                    self.ended();
                    self.kept.extend(made.map(|made| Kept { made: Arc::new(made), given: false }));
                    self.begin().await;
                }
            }
        }
    }

    /// Until the connection ends, or the host has come on another one.
    async fn talk(&mut self, rx: &mut Rx, back: &mut mpsc::UnboundedReceiver<Guest>) -> Option<Guest> {
        let mut states = self.bridge.state();
        let hello = Hello {
            protocol: crate::PROTOCOL,
            app: APP.into(),
            name: self.own_name.clone(),
            system: std::env::consts::OS.into(),
            state: Some(states.borrow_and_update().clone()),
            session: None,
            ahead: MAX_AHEAD,
        };
        if self.tx.send(&Message::Hello(hello)).await.is_err() {
            return None;
        }
        if self.running.is_none() {
            (self.report)(Status::Connected { name: self.host.clone() });
        }
        loop {
            tokio::select! {
                incoming = rx.recv() => match incoming {
                    Ok(Incoming::Message(Message::Bye)) => {
                        self.bye = true;
                        return None;
                    }
                    Ok(incoming) => self.take(incoming).await,
                    Err(_) => return None,
                },
                Some(guest) = back.recv() => return Some(guest),
                Ok(()) = states.changed() => {
                    let state = states.borrow_and_update().clone();
                    let _ = self.tx.send(&Message::State(state)).await;
                }
                made = ended(&mut self.running) => {
                    self.ended();
                    if let Some(made) = made.map(Arc::new) {
                        if self.ahead {
                            self.kept.push(Kept { made: made.clone(), given: true });
                        }
                        self.give(made);
                    }
                    self.begin().await;
                }
                Some(_) = self.giving.join_next() => {}
            }
        }
    }

    fn ended(&mut self) {
        self.running = None;
        (self.report)(Status::Connected { name: self.host.clone() });
        if std::mem::take(&mut self.forget_after) {
            let bridge = self.bridge.clone();
            tokio::spawn(async move { bridge.forget().await });
        }
    }

    fn give(&mut self, made: Arc<Made>) {
        let tx = self.tx.clone();
        self.giving.spawn(async move {
            let _ = give(&tx, &made).await;
        });
    }

    async fn fail(&self, id: u64, code: &str, reason: Option<&str>) {
        let _ = fail(&self.tx, id, code, "", reason).await;
    }

    async fn need(&self, id: u64, sha256: Vec<String>) {
        if !sha256.is_empty() {
            let _ = self.tx.send(&Message::Need { id, sha256 }).await;
        }
    }

    async fn take(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Message(Message::Run { id, op, params, files }) => self.ask(id, &op, params, files).await,
            Incoming::Message(Message::Cancel { id }) => {
                if let Some(at) = self.coming.iter().position(|(ask, _)| *ask == id) {
                    self.coming.remove(at);
                    return self.fail(id, "cancelled", None).await;
                }
                let before = self.kept.len();
                self.kept.retain(|kept| kept.made.id != id);
                if let Some(at) = self.waiting.iter().position(|w| w.id == id) {
                    let missing = self.waiting.remove(at).map(|w| w.missing).unwrap_or_default();
                    self.fail(id, "cancelled", None).await;
                    self.ask_again(missing).await;
                    self.begin().await;
                } else if self.kept.len() < before {
                    self.fail(id, "cancelled", None).await;
                } else if let Some(block) = self.running.as_ref().filter(|b| b.id == id) {
                    block.cancel.cancel();
                }
            }
            Incoming::Message(Message::Got { id }) => self.kept.retain(|kept| kept.made.id != id),
            Incoming::Message(_) => {}
            Incoming::File(file) => {
                if self.files.lacks_part(&file.sha256) {
                    match self.files.keep_part(&file.sha256, file.file.into_file()) {
                        Ok(whole) => self.voices_here(&whole).await,
                        Err(e) => self.no_voice(&e).await,
                    }
                    return;
                }
                // The block may have been cancelled meanwhile.
                if !self.waiting.iter().any(|w| w.missing.contains(&file.sha256)) {
                    return;
                }
                if let Err(e) = self.files.keep(&file.sha256, file.size, file.file) {
                    return self.no_file(&file.sha256, &e).await;
                }
                for waiting in &mut self.waiting {
                    waiting.missing.remove(&file.sha256);
                }
                self.begin().await;
            }
            Incoming::Failed { sha256, error } if self.files.lacks_part(&sha256) => self.no_voice(&error).await,
            Incoming::Failed { sha256, error } => self.no_file(&sha256, &error).await,
        }
    }

    async fn voices_here(&mut self, whole: &[String]) {
        for (id, _) in self.coming.extract_if(.., |(_, sha256)| whole.contains(sha256)) {
            let _ = self.tx.send(&Message::Done { id, result: Value::Null, files: Vec::new() }).await;
        }
    }

    async fn no_voice(&mut self, error: &io::Error) {
        for (id, _) in std::mem::take(&mut self.coming) {
            self.no_room(id, error).await;
        }
    }

    async fn ask_voice(&mut self, id: u64, params: &Value, parts: &[FileRef]) {
        let (sha256, size) = (params["sha256"].as_str().unwrap_or_default(), params["size"].as_u64().unwrap_or(0));
        if self.bridge.state().borrow().models.is_empty() {
            return self.fail(id, "not_ready", None).await;
        }
        if !files::is_voice(sha256, size, parts) {
            return self.fail(id, "internal", Some("files")).await;
        }
        match self.files.lacking_of_voice(sha256, size, parts) {
            Ok(lacking) => {
                self.coming.retain(|(ask, _)| *ask != id);
                self.coming.push((id, sha256.to_owned()));
                if lacking.is_empty() {
                    self.voices_here(&[sha256.to_owned()]).await;
                } else {
                    self.need(id, lacking).await;
                }
            }
            Err(e) => self.no_room(id, &e).await,
        }
    }

    async fn forget(&mut self, id: u64) {
        for (ask, _) in std::mem::take(&mut self.coming) {
            self.fail(ask, "cancelled", None).await;
        }
        if let Err(e) = self.files.forget_trained_voices() {
            eprintln!("mimvox: cannot delete a trained voice of the host: {e}");
            return self.fail(id, "internal", Some("disk")).await;
        }
        self.forget_after = self.running.is_some();
        let bridge = self.bridge.clone();
        tokio::spawn(async move { bridge.forget().await });
        let _ = self.tx.send(&Message::Done { id, result: Value::Null, files: Vec::new() }).await;
    }

    /// The host sends no file for a block it has cancelled, and others may wait for the same one.
    async fn ask_again(&self, missing: HashSet<String>) {
        for sha256 in missing {
            if let Some(other) = self.waiting.iter().find(|w| w.missing.contains(&sha256)) {
                self.need(other.id, vec![sha256]).await;
            }
        }
    }

    async fn no_file(&mut self, sha256: &str, error: &io::Error) {
        let (without, waiting): (Vec<_>, Vec<_>) = self.waiting.drain(..).partition(|w| w.missing.contains(sha256));
        self.waiting = waiting.into();
        if !without.is_empty() {
            eprintln!("mimvox: cannot keep a file of the host: {error}");
        }
        for waiting in without {
            self.fail(waiting.id, "internal", Some("disk")).await;
        }
    }

    /// Whether the block is here from before a break. A made one is given again, and its files asked for again.
    async fn known(&mut self, id: u64) -> bool {
        if let Some(kept) = self.kept.iter_mut().find(|kept| kept.made.id == id) {
            if !std::mem::replace(&mut kept.given, true) {
                let made = kept.made.clone();
                self.give(made);
            }
            return true;
        }
        if let Some(waiting) = self.waiting.iter().find(|w| w.id == id) {
            self.need(id, waiting.missing.iter().cloned().collect()).await;
            return true;
        }
        self.running.as_ref().is_some_and(|b| b.id == id)
    }

    async fn ask(&mut self, id: u64, op: &str, params: Value, files: Vec<FileRef>) {
        match op {
            "synth" => {}
            "voice" => return self.ask_voice(id, &params, &files).await,
            "forget" => return self.forget(id).await,
            _ => return self.fail(id, "not_found", None).await,
        }
        if self.ahead && self.known(id).await {
            return;
        }
        let full = if self.ahead {
            self.waiting.len() > MAX_AHEAD
        } else {
            !self.waiting.is_empty() || self.running.as_ref().is_some_and(|b| !b.cancel.is_cancelled())
        };
        if full {
            return self.fail(id, "busy", None).await;
        }
        // An engine that starts deletes the files laid out for it, so none are before it has told its models.
        if self.bridge.state().borrow().models.is_empty() {
            return self.fail(id, "not_ready", None).await;
        }
        if !files::acceptable(&files) {
            return self.fail(id, "internal", Some("files")).await;
        }
        let missing = match self.files.lacking(&files) {
            Ok(missing) => missing,
            Err(e) => return self.no_room(id, &e).await,
        };
        let coming = |sha: &String| self.waiting.iter().any(|w| w.missing.contains(sha));
        let asked: Vec<String> = missing.iter().filter(|sha| !coming(sha)).cloned().collect();
        self.waiting.push_back(Waiting { id, params, files, missing: missing.into_iter().collect() });
        self.need(id, asked).await;
        self.begin().await;
    }

    async fn no_room(&self, id: u64, e: &io::Error) {
        eprintln!("mimvox: cannot keep the files of the host: {e}");
        self.fail(id, "internal", Some("disk")).await;
    }

    /// Starts the next block once its files are here and the one before it has ended.
    async fn begin(&mut self) {
        while self.running.is_none() && self.waiting.front().is_some_and(|w| w.missing.is_empty()) {
            let Some(mut waiting) = self.waiting.pop_front() else { return };
            // An engine that started again meanwhile has deleted them.
            match self.files.lacking(&waiting.files) {
                Ok(missing) if missing.is_empty() => {}
                Ok(missing) => {
                    waiting.missing = missing.iter().cloned().collect();
                    let id = waiting.id;
                    self.waiting.push_front(waiting);
                    return self.need(id, missing).await;
                }
                Err(e) => {
                    self.no_room(waiting.id, &e).await;
                    continue;
                }
            }
            let ready = self.files.place(&waiting.files).and_then(|placed| Ok((placed, self.files.next_out()?)));
            let (placed, out) = match ready {
                Ok(ready) => ready,
                Err(e) => {
                    eprintln!("mimvox: cannot lay out the files of a block: {e}");
                    self.fail(waiting.id, "internal", Some("disk")).await;
                    continue;
                }
            };
            let mut params = with_paths(&waiting.params, &placed, &out);
            // Without it the block comes back as it is, and the host sends the voice again.
            if let Some(convert) = waiting.params.get("convert")
                && let Some(voice) = self.files.trained_voice(convert["voice"].as_str().unwrap_or_default())
            {
                let voice = voice.display().to_string();
                params["convert"] =
                    json!({ "voice": voice, "index_rate": convert["index_rate"], "pitch": convert["pitch"] });
            }
            let cancel = CancellationToken::new();
            (self.report)(Status::Working { name: self.host.clone() });
            let (bridge, id, stop) = (self.bridge.clone(), waiting.id, cancel.clone());
            let task = tokio::spawn(async move {
                let out = Out(out);
                Made { id, answer: bridge.synth(params, stop).await, out }
            });
            self.running = Some(Block { id, cancel, task });
        }
    }
}

async fn fail(tx: &Tx, id: u64, code: &str, message: &str, reason: Option<&str>) -> Result<(), Fault> {
    let reason = reason.map(str::to_owned);
    tx.send(&Message::Error { id: Some(id), code: code.into(), message: message.into(), reason }).await
}

/// The engine's request: what the host asked for with the paths of this computer, and no path of the host's.
fn with_paths(asked: &Value, placed: &Placed, out: &FullPath) -> Value {
    let mut params = serde_json::Map::new();
    for key in ["backend", "text", "lang", "commercial", "params"] {
        if let Some(value) = asked.get(key) {
            params.insert(key.into(), value.clone());
        }
    }
    if let Some(inner) = params.get_mut("params").and_then(Value::as_object_mut) {
        for key in ["reference", "timbre", "out", "out_path"] {
            inner.remove(key);
        }
    }
    params.insert("reference".into(), placed.reference.display().to_string().into());
    if let Some(timbre) = &placed.timbre {
        params.insert("timbre".into(), timbre.display().to_string().into());
    }
    params.insert("out".into(), out.display().to_string().into());
    Value::Object(params)
}

/// An error is the end of the connection.
async fn give(tx: &Tx, made: &Made) -> Result<(), Fault> {
    let mut result = match &made.answer {
        Ok(result) => result.clone(),
        Err(e) => return fail(tx, made.id, &e.code, &e.message, e.reason.as_deref()).await,
    };
    if let Some(result) = result.as_object_mut() {
        result.remove("path");
    }
    let file = match channel::hashed(&made.out.0).await {
        Ok(file) => file,
        Err(e) => {
            eprintln!("mimvox: cannot read a finished block: {e}");
            return fail(tx, made.id, "internal", "", Some("disk")).await;
        }
    };
    let files =
        vec![FileRef { role: OUT.into(), name: "out.wav".into(), sha256: file.sha256.clone(), size: file.size }];
    tx.send_file(file).await?;
    tx.send(&Message::Done { id: made.id, result, files }).await
}

/// What this computer is called in its network, for [`Listen::name`].
pub fn computer_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    match name.split('.').next() {
        Some(short) if !short.is_empty() => short.to_owned(),
        _ => "Mimvox".to_owned(),
    }
}

/// Bridges of containers and virtual machines, which no other computer reaches.
fn is_inner(interface: &str) -> bool {
    let name = interface.to_lowercase();
    ["docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "lxcbr", "lxdbr", "podman", "cni", "bridge1", "vethernet"]
        .iter()
        .any(|start| name.starts_with(start))
        || name.contains("virtualbox")
        || name.contains("vmware")
}

fn is_reachable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !(ip.is_loopback() || ip.is_link_local() || ip.is_unspecified()),
        IpAddr::V6(ip) => !(ip.is_loopback() || ip.is_unicast_link_local() || ip.is_unspecified()),
    }
}

/// The address the system would leave this computer from; nothing is sent.
fn outgoing() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

/// The network card other computers reach this one by.
#[cfg(target_os = "linux")]
pub(crate) fn interface() -> Option<String> {
    let own = own_addresses();
    if_addrs::get_if_addrs().ok()?.into_iter().find(|i| own.first() == Some(&i.ip())).map(|i| i.name)
}

/// The addresses other computers reach this one at, the likeliest first and IPv4 before IPv6.
pub fn own_addresses() -> Vec<IpAddr> {
    let found = if_addrs::get_if_addrs().unwrap_or_default();
    let mut own: Vec<IpAddr> =
        found.iter().filter(|i| !is_inner(&i.name)).map(|i| i.ip()).filter(|ip| is_reachable(*ip)).collect();
    let first = outgoing();
    own.sort_by_key(|ip| (Some(*ip) != first, ip.is_ipv6()));
    let mut seen = HashSet::new();
    own.retain(|ip| seen.insert(*ip));
    own
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn no_path_of_a_host_reaches_the_engine() {
        let dir = FullPath::full(std::env::temp_dir()).unwrap();
        let placed = Placed { reference: dir.join("reference.wav"), timbre: None };
        let asked = json!({
            "backend": "chatterbox", "text": "Hi", "lang": "en", "commercial": true, "out": "/etc/x",
            "reference": "/etc/passwd",
            "timbre": "/etc/passwd", "more": 1,
            "params": { "temperature": 0.7, "timbre": "/etc/passwd", "out_path": "/etc/x" },
        });
        let params = with_paths(&asked, &placed, &dir.join("made.wav"));
        assert!(!params.to_string().contains("/etc/"), "{params}");
        assert_eq!(params["params"], json!({ "temperature": 0.7 }));
        assert_eq!(params["commercial"], true);
        assert_eq!(params["reference"], dir.join("reference.wav").display().to_string());
        assert!(params.get("timbre").is_none() && params.get("more").is_none());
    }

    #[test]
    fn who_opens_many_connections_loses_their_own() {
        let from = |text: &str| -> Vec<(IpAddr, ())> {
            text.bytes().map(|last| (IpAddr::from([192, 168, 0, last]), ())).collect()
        };
        for (waiting, one) in [("abbbcc", 1), ("aabb", 0), ("abc", 0), ("cbabb", 1)] {
            assert_eq!(surplus(&from(waiting)), Some(one), "{waiting}");
        }
        assert_eq!(surplus::<()>(&[]), None);
    }

    #[test]
    fn addresses_are_those_of_the_home_network() {
        for (ip, good) in [
            ("127.0.0.1", false),
            ("169.254.3.4", false),
            ("192.168.0.7", true),
            ("100.90.1.2", true),
            ("::1", false),
            ("fe80::1", false),
            ("fd00::7", true),
        ] {
            assert_eq!(is_reachable(ip.parse().unwrap()), good, "{ip}");
        }
        for name in ["docker0", "br-3fa1", "veth12ab", "virbr0", "vEthernet (WSL)"] {
            assert!(is_inner(name), "{name}");
        }
        for name in ["eth0", "enp3s0", "wlan0", "en0", "Wi-Fi", "Ethernet", "tailscale0", "bridge0"] {
            assert!(!is_inner(name), "{name}");
        }
        assert!(own_addresses().iter().all(|ip| is_reachable(*ip)));
    }
}
