//! A direct connection through firewalls and home routers. The meeting point tells both sides where the other is, both
//! send at once so that each firewall takes the other's packets for answers, and QUIC runs on that socket.

mod many;
mod meet;
mod quic;

use std::collections::VecDeque;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use blake2::{Blake2s256, Digest};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};

use crate::address::Code;
use crate::receiver::own_addresses;
use meet::{Asked, Cookie, MAX_SEALED, Room, Told};
pub use quic::{Stream, left};

/// `host:port` of the meeting point; none yet, except in a build made with `MIMVOX_MEET` set.
const MEETING: Option<&str> = option_env!("MIMVOX_MEET");
/// Most routers forget a UDP address after 30 s or more without a packet, some after 20.
const STAY: Duration = Duration::from_secs(15);
const ASK_AGAIN: Duration = Duration::from_millis(500);
const ASK_LIMIT: Duration = Duration::from_secs(4);
/// Then the meeting point counts as not there, until it answers.
const SILENCE: Duration = Duration::from_secs(2);
const MORE_FINDS: usize = 2;
const PUNCH_EVERY: Duration = Duration::from_millis(100);
const PUNCH_LIMIT: Duration = Duration::from_secs(8);
const MAX_PLACES: usize = 8;
const MAX_ATTEMPTS: usize = 8;
const MAX_KNOWN: usize = 256;
const PUNCH: u8 = 7;
const HEARD: u8 = 8;
const GO: u8 = 9;
/// Set in every QUIC packet and in none of ours.
const QUIC_BIT: u8 = 0x40;

/// Why there is no direct connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoWay {
    /// The meeting point does not answer: it is off, or this network lets no UDP out.
    NoMeeting,
    /// The meeting point does not know the receiver: it is off, or its network lets no UDP out.
    Nobody,
    /// Both are there, and no packet of one reaches the other.
    Blocked,
}

impl fmt::Display for NoWay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoMeeting => "the meeting point does not answer",
            Self::Nobody => "the receiver is not at the meeting point",
            Self::Blocked => "the networks let no direct connection through",
        })
    }
}

/// The meeting point; `MIMVOX_MEET` names another one, or none when it is empty. Without one nothing here runs.
pub fn meeting() -> Option<String> {
    std::env::var("MIMVOX_MEET").ok().or(MEETING.map(str::to_owned)).filter(|at| !at.is_empty())
}

type Attempt = [u8; 16];

#[derive(Clone)]
struct Keys {
    room: Room,
    seal: [u8; 32],
    punch: [u8; 32],
    quic: [u8; 32],
}

impl Keys {
    fn of(code: &Code) -> Self {
        Self {
            room: *code.stretched(b"mimvox receiver room 1").first_chunk().expect("32 bytes"),
            seal: code.stretched(b"mimvox receiver seal 1"),
            punch: code.stretched(b"mimvox receiver punch 1"),
            quic: code.stretched(b"mimvox receiver quic 1"),
        }
    }

    /// The addresses inside a network are nobody's business but the other side's.
    fn sealed(&self, host: bool, attempt: &Attempt, places: &[SocketAddr]) -> Vec<u8> {
        let mut plain = attempt.to_vec();
        places.iter().take(MAX_PLACES).for_each(|at| meet::put(&mut plain, *at));
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce).expect("the system gives random numbers");
        let cipher = ChaCha20Poly1305::new(&self.seal.into());
        let sealed = cipher.encrypt(&Nonce::from(nonce), Payload { msg: &plain, aad: &[u8::from(host)] });
        let sealed = [&nonce[..], &sealed.expect("a short text")].concat();
        debug_assert!(sealed.len() <= MAX_SEALED);
        sealed
    }

    fn opened(&self, host: bool, sealed: &[u8]) -> Option<(Attempt, Vec<SocketAddr>)> {
        let (nonce, sealed) = sealed.split_first_chunk::<12>()?;
        let cipher = ChaCha20Poly1305::new(&self.seal.into());
        let plain = cipher.decrypt(&Nonce::from(*nonce), Payload { msg: sealed, aad: &[u8::from(host)] }).ok()?;
        let (attempt, mut rest) = plain.split_first_chunk().map(|(attempt, rest)| (*attempt, rest))?;
        let mut places = Vec::new();
        while let Some((at, more)) = meet::get(rest) {
            places.push(at);
            rest = more;
        }
        Some((attempt, places))
    }

    /// The room and the attempt for the same two to meet once more.
    fn again(&self, attempt: &Attempt) -> (Self, Attempt) {
        let hash = Blake2s256::new().chain_update(self.punch).chain_update(b"again").chain_update(attempt).finalize();
        let (room, attempt) = hash.split_at(16);
        (Self { room: room.try_into().expect("16 bytes"), ..self.clone() }, attempt.try_into().expect("16 bytes"))
    }

    fn punch(&self, kind: u8, host: bool, attempt: &Attempt) -> Vec<u8> {
        let hash =
            Blake2s256::new().chain_update(self.punch).chain_update([kind, u8::from(host)]).chain_update(attempt);
        [&meet::packet(kind)[..], &hash.finalize()[..16]].concat()
    }
}

/// Every address of the computer, IPv6 and IPv4.
fn socket() -> std::io::Result<UdpSocket> {
    let bound = |domain, any: SocketAddr| {
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
        if domain == Domain::IPV6 {
            socket.set_only_v6(false)?;
        }
        socket.set_nonblocking(true)?;
        socket.bind(&any.into())?;
        UdpSocket::from_std(socket.into())
    };
    bound(Domain::IPV6, (Ipv6Addr::UNSPECIFIED, 0).into())
        .or_else(|_| bound(Domain::IPV4, (Ipv4Addr::UNSPECIFIED, 0).into()))
}

async fn send(socket: &UdpSocket, bytes: &[u8], to: SocketAddr) {
    let to = match to {
        SocketAddr::V4(v4) if socket.local_addr().is_ok_and(|own| own.is_ipv6()) => {
            (v4.ip().to_ipv6_mapped(), v4.port()).into()
        }
        to => to,
    };
    let _ = socket.send_to(bytes, to).await;
}

async fn hear<'a>(socket: &UdpSocket, bytes: &'a mut [u8; 2048]) -> (&'a [u8], SocketAddr) {
    loop {
        // Windows gives the "port unreachable" of an earlier packet as an error here.
        match socket.recv_from(bytes).await {
            Ok((len, from)) => return (&bytes[..len], SocketAddr::new(from.ip().to_canonical(), from.port())),
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
}

/// The addresses of the meeting point, asked in turn. IPv4 first: the outside address of IPv6 is the computer's own, which
/// the sealed part has.
async fn find_meeting(meeting: &str) -> Option<Vec<SocketAddr>> {
    let mut found: Vec<_> = timeout(ASK_LIMIT, tokio::net::lookup_host(meeting)).await.ok()?.ok()?.collect();
    found.sort_by_key(SocketAddr::is_ipv6);
    (!found.is_empty()).then_some(found)
}

fn own_places(socket: &UdpSocket) -> Vec<SocketAddr> {
    let port = socket.local_addr().map_or(0, |own| own.port());
    own_addresses().into_iter().map(|ip| SocketAddr::new(ip, port)).collect()
}

struct Met {
    attempt: Attempt,
    /// As the meeting point sees the other side, and what the other side says itself.
    at: SocketAddr,
    places: Vec<SocketAddr>,
}

fn met(keys: &Keys, host: bool, at: SocketAddr, sealed: &[u8]) -> Option<Met> {
    let (attempt, places) = keys.opened(!host, sealed)?;
    Some(Met { attempt, at, places })
}

/// What one side sends to the other in one attempt, and what it takes for the other side's.
struct Signs {
    host: bool,
    knock: Vec<u8>,
    heard: Vec<u8>,
    go: Vec<u8>,
    their_knock: Vec<u8>,
    their_heard: Vec<u8>,
    their_go: Vec<u8>,
}

enum Taken {
    Knock,
    /// The other side hears this one, and both take this way.
    Way,
    Nothing,
}

impl Signs {
    fn of(keys: &Keys, host: bool, attempt: &Attempt) -> Self {
        let [knock, heard, go] = [PUNCH, HEARD, GO].map(|kind| keys.punch(kind, host, attempt));
        let [their_knock, their_heard, their_go] = [PUNCH, HEARD, GO].map(|kind| keys.punch(kind, !host, attempt));
        Self { host, knock, heard, go, their_knock, their_heard, their_go }
    }

    /// The host decides; the receiver takes what the host has taken. `known`: the other side may be there.
    async fn take(&self, socket: &UdpSocket, bytes: &[u8], from: SocketAddr, known: bool) -> Taken {
        let quic = bytes.first().is_some_and(|b| b & QUIC_BIT != 0);
        if bytes == self.their_knock {
            send(socket, &self.heard, from).await;
            Taken::Knock
        } else if self.host && bytes == self.their_heard {
            send(socket, &self.go, from).await;
            Taken::Way
        } else if !self.host && (bytes == self.their_go || quic && known) {
            Taken::Way
        } else {
            Taken::Nothing
        }
    }
}

/// The host's side.
pub async fn dial(meeting: &str, code: &Code) -> Result<Stream, NoWay> {
    let keys = Keys::of(code);
    let servers = find_meeting(meeting).await.ok_or(NoWay::NoMeeting)?;
    let socket = socket().map_err(|_| NoWay::NoMeeting)?;
    let mut attempt = [0; 16];
    getrandom::fill(&mut attempt).expect("the system gives random numbers");
    let sealed = keys.sealed(true, &attempt, &own_places(&socket));
    let peer = timeout(ASK_LIMIT, find(&socket, &servers, &keys, &sealed)).await.map_err(|_| NoWay::NoMeeting)??;
    let (socket, place) = match punch(&socket, &Signs::of(&keys, true, &attempt), peer).await {
        Some(place) => (socket, place),
        None => many::dial(socket, &servers, &keys, &attempt).await.ok_or(NoWay::Blocked)?,
    };
    quic::connect(socket, place, &keys.quic).await.map_err(|_| NoWay::Blocked)
}

async fn find(socket: &UdpSocket, servers: &[SocketAddr], keys: &Keys, sealed: &[u8]) -> Result<Met, NoWay> {
    let question = |cookie: &Cookie| Asked::Find.write(&keys.room, cookie, sealed);
    let mut cookie = Cookie::default();
    let mut bytes = [0; 2048];
    for server in servers.iter().cycle() {
        send(socket, &question(&cookie), *server).await;
        let until = Instant::now() + ASK_AGAIN;
        while let Ok((bytes, from)) = timeout_at(until, hear(socket, &mut bytes)).await {
            match Told::read(bytes).filter(|_| from == *server) {
                Some(Told::Cookie(new, _)) if new != cookie => {
                    cookie = new;
                    send(socket, &question(&cookie), *server).await;
                }
                Some(Told::Nobody) => return Err(NoWay::Nobody),
                Some(Told::Peer { at, sealed: theirs }) => {
                    if let Some(met) = met(keys, true, at, theirs) {
                        // Each makes the meeting point tell the receiver again, whose packet may be lost.
                        for _ in 0..MORE_FINDS {
                            send(socket, &question(&cookie), *server).await;
                        }
                        return Ok(met);
                    }
                }
                _ => {}
            }
        }
    }
    Err(NoWay::NoMeeting)
}

/// Where the other side is heard and hears this one.
async fn punch(socket: &UdpSocket, signs: &Signs, with: Met) -> Option<SocketAddr> {
    let Met { at, mut places, .. } = with;
    places.retain(|place| *place != at);
    places.push(at);
    let mut bytes = [0; 2048];
    let mut turn = interval(PUNCH_EVERY);
    turn.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let until = Instant::now() + PUNCH_LIMIT;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(until) => return None,
            _ = turn.tick() => for place in &places {
                send(socket, &signs.knock, *place).await;
            },
            (bytes, from) = hear(socket, &mut bytes) => {
                let known = places.contains(&from);
                match signs.take(socket, bytes, from, known).await {
                    Taken::Knock if !known && places.len() < 2 * MAX_PLACES => places.push(from),
                    Taken::Way => return Some(from),
                    _ => {}
                }
            }
        }
    }
}

/// What the receiver knows of the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The meeting point was not heard yet.
    Asking,
    /// A host with the code finds this computer.
    Known,
    NoAnswer,
    /// The last host that looked for it did not get through.
    Blocked,
}

pub enum News {
    Host(Stream),
    Standing(Standing),
}

/// The receiver's side: hosts that came through, as long as this is kept.
pub struct Waiting {
    streams: mpsc::Receiver<Stream>,
    standing: watch::Receiver<Standing>,
    _task: JoinSet<()>,
}

impl Waiting {
    pub fn start(meeting: String, code: &Code) -> Self {
        let (tx, streams) = mpsc::channel(1);
        let (tell, standing) = watch::channel(Standing::Asking);
        let mut task = JoinSet::new();
        task.spawn(wait(meeting, Keys::of(code), tx, tell));
        Self { streams, standing, _task: task }
    }

    pub async fn next(&mut self) -> News {
        tokio::select! {
            Some(stream) = self.streams.recv() => News::Host(stream),
            Ok(()) = self.standing.changed() => News::Standing(*self.standing.borrow_and_update()),
            else => std::future::pending().await,
        }
    }
}

fn now(tell: &watch::Sender<Standing>, standing: Standing) {
    tell.send_if_modified(|before| std::mem::replace(before, standing) != standing);
}

async fn wait(meeting: String, keys: Keys, streams: mpsc::Sender<Stream>, tell: watch::Sender<Standing>) {
    let mut attempts = JoinSet::new();
    let mut known: VecDeque<Attempt> = VecDeque::new();
    loop {
        let (Ok(socket), Some(servers)) = (socket(), find_meeting(&meeting).await) else {
            now(&tell, Standing::NoAnswer);
            tokio::time::sleep(STAY).await;
            continue;
        };
        let sealed = || keys.sealed(false, &Attempt::default(), &own_places(&socket));
        let standing = |standing| {
            if standing != Standing::Known || *tell.borrow() != Standing::Blocked {
                now(&tell, standing);
            }
        };
        let new = |met: &Met| !known.contains(&met.attempt);
        let Some(met) = waited(&socket, &servers, &keys, sealed, new, standing).await else { continue };
        known.push_back(met.attempt);
        if known.len() > MAX_KNOWN {
            known.pop_front();
        }
        while attempts.try_join_next().is_some() {}
        if attempts.len() < MAX_ATTEMPTS {
            let (keys, streams, tell) = (keys.clone(), streams.clone(), tell.clone());
            attempts.spawn(async move {
                let attempt = met.attempt;
                let way = match punch(&socket, &Signs::of(&keys, false, &attempt), met).await {
                    Some(place) => Some((socket, place)),
                    None => many::accept(socket, &servers, &keys, &attempt).await,
                };
                let stream = match way {
                    Some((socket, place)) => quic::accept(socket, place, &keys.quic).await.ok(),
                    None => None,
                };
                now(&tell, if stream.is_some() { Standing::Known } else { Standing::Blocked });
                if let Some(stream) = stream {
                    let _ = streams.send(stream).await;
                }
            });
        }
    }
}

/// The next host that looks for this receiver; none when the meeting point stopped answering.
async fn waited(
    socket: &UdpSocket,
    servers: &[SocketAddr],
    keys: &Keys,
    sealed: impl Fn() -> Vec<u8>,
    new: impl Fn(&Met) -> bool,
    tell: impl Fn(Standing),
) -> Option<Met> {
    let mut cookie = Cookie::default();
    let mut bytes = [0; 2048];
    let mut again = ASK_AGAIN;
    let mut turns = servers.iter().cycle();
    let mut server = turns.next()?;
    loop {
        send(socket, &Asked::Here.write(&keys.room, &cookie, &sealed()), *server).await;
        let mut until = Instant::now() + again;
        let mut answered = false;
        while let Ok((bytes, from)) = timeout_at(until, hear(socket, &mut bytes)).await {
            match Told::read(bytes).filter(|_| from == *server) {
                Some(Told::Cookie(new, _)) if new != cookie => {
                    cookie = new;
                    answered = true;
                    break;
                }
                Some(Told::Waiting) => {
                    tell(Standing::Known);
                    answered = true;
                    until = Instant::now() + STAY;
                }
                Some(Told::Peer { at, sealed }) => {
                    if let Some(met) = met(keys, false, at, sealed).filter(&new) {
                        return Some(met);
                    }
                }
                _ => {}
            }
        }
        if answered {
            again = ASK_AGAIN;
            continue;
        }
        server = turns.next()?;
        again *= 2;
        if again > SILENCE {
            tell(Standing::NoAnswer);
        }
        if again > STAY {
            return None;
        }
    }
}

#[cfg(test)]
mod tests;
