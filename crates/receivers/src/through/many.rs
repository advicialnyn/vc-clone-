//! One of the two networks gives another outside port for each destination. Its side opens many sockets, the other one
//! knocks at many ports from its one socket, and two of them meet.

use std::collections::hash_map::RandomState;
use std::future::poll_fn;
use std::hash::BuildHasher;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::task::Poll;
use std::time::Duration;

use tokio::io::ReadBuf;
use tokio::net::UdpSocket;
use tokio::sync::Semaphore;
use tokio::time::{Instant, interval, sleep, sleep_until, timeout, timeout_at};

use super::meet::{Asked, Cookie, Room, Told};
use super::{ASK_AGAIN, ASK_LIMIT, Attempt, Keys, NoWay, PUNCH_EVERY, Signs, Taken, find, send, socket, waited};

const LOOKS: usize = 4;
const LOOK_TURNS: usize = 3;
const SOCKETS: usize = 256;
/// Of each side. 256 sockets and 2048 knocks at random ports miss each other in 0.03 % of all tries.
const PACKETS: usize = 2048;
const EVERY: Duration = Duration::from_millis(4);
const LIMIT: Duration = Duration::from_secs(10);
/// Measured with a phone network: ports one after another, hit within 1500 after 20 to 43 knocks.
const NEAR: u16 = 1500;
const NEAR_PACKETS: usize = 512;
const FIRST_PORT: u16 = 1024;
const MAX_FOUND: usize = 4;
/// A host asks again every 30 s, and so many sockets and ports cost the routers more than one knock.
const REST: Duration = Duration::from_secs(600);

static GAVE_UP: Mutex<Option<Instant>> = Mutex::new(None);
static OPENED: Semaphore = Semaphore::const_new(1);

/// A quarter of the files that this program may open: macOS lets an app have 256.
fn most_sockets() -> usize {
    #[cfg(unix)]
    if let Some(files) = rustix::process::getrlimit(rustix::process::Resource::Nofile).current {
        return SOCKETS.min(usize::try_from(files / 4).unwrap_or(SOCKETS));
    }
    SOCKETS
}

/// A socket with an error is asked again with the next packet that is sent.
async fn hear<'a>(sockets: &[UdpSocket], bytes: &'a mut [u8; 2048]) -> (usize, &'a [u8], SocketAddr) {
    let (i, len, from) = poll_fn(|cx| {
        for (i, socket) in sockets.iter().enumerate() {
            let mut buf = ReadBuf::new(bytes);
            if let Poll::Ready(Ok(from)) = socket.poll_recv_from(cx, &mut buf) {
                return Poll::Ready((i, buf.filled().len(), from));
            }
        }
        Poll::Pending
    })
    .await;
    (i, &bytes[..len], SocketAddr::new(from.ip().to_canonical(), from.port()))
}

/// The outside addresses this network gave, when each destination gets another port; else none. The meeting point answers
/// at two ports, so a network that changes the port only with the address is not seen.
pub(super) async fn look(servers: &[SocketAddr]) -> Vec<SocketAddr> {
    let Some(first) = servers.iter().find(|at| at.is_ipv4()) else { return Vec::new() };
    let both = [*first, SocketAddr::new(first.ip(), first.port().saturating_add(1))];
    let sockets: Vec<_> = (0..LOOKS).map_while(|_| socket().ok()).collect();
    let question = Asked::Find.write(&Room::default(), &Cookie::default(), b"");
    let mut seen = vec![[None; 2]; sockets.len()];
    let mut bytes = [0; 2048];
    for _ in 0..LOOK_TURNS {
        for (socket, seen) in sockets.iter().zip(&seen) {
            for (to, _) in both.iter().zip(seen).filter(|(_, seen)| seen.is_none()) {
                send(socket, &question, *to).await;
            }
        }
        let until = Instant::now() + ASK_AGAIN;
        while seen.as_flattened().contains(&None)
            && let Ok((i, bytes, from)) = timeout_at(until, hear(&sockets, &mut bytes)).await
        {
            if let Some(n) = both.iter().position(|at| *at == from)
                && let Some(Told::Cookie(_, at)) = Told::read(bytes)
            {
                seen[i][n] = Some(at);
            }
        }
    }
    let strict = seen.iter().any(|seen| matches!(seen, [Some(one), Some(other)] if one != other));
    if strict { seen.into_iter().flatten().flatten().collect() } else { Vec::new() }
}

/// Ports near those that were seen, then any others.
fn guesses(seen: &[u16]) -> Vec<u16> {
    let (Some(low), Some(high)) = (seen.iter().min(), seen.iter().max()) else { return Vec::new() };
    let near = low.saturating_sub(NEAR).max(FIRST_PORT)..=high.saturating_add(NEAR);
    let order = RandomState::new();
    let shuffled = |mut ports: Vec<u16>| {
        ports.sort_by_cached_key(|port| order.hash_one(port));
        ports
    };
    let mut ports = shuffled(near.collect());
    ports.truncate(NEAR_PACKETS);
    let rest = (FIRST_PORT..=u16::MAX).filter(|port| !ports.contains(port)).collect();
    ports.extend(shuffled(rest));
    ports.truncate(PACKETS);
    ports
}

/// The socket and the address where both sides hear each other. `knocks`: from which socket, and where to.
async fn knock(
    sockets: &[UdpSocket],
    signs: &Signs,
    knocks: impl Iterator<Item = (usize, SocketAddr)>,
) -> Option<(usize, SocketAddr)> {
    let mut knocks = knocks.take(PACKETS);
    let mut found: Vec<(usize, SocketAddr)> = Vec::new();
    let mut bytes = [0; 2048];
    // Late ticks are caught up: a clock of Windows moves every 16 ms.
    let (mut turn, mut again) = (interval(EVERY), interval(PUNCH_EVERY));
    let until = Instant::now() + LIMIT;
    loop {
        tokio::select! {
            () = sleep_until(until) => return None,
            _ = turn.tick(), if found.is_empty() => if let Some((i, to)) = knocks.next() {
                send(&sockets[i], &signs.knock, to).await;
            },
            _ = again.tick() => for (i, to) in &found {
                send(&sockets[*i], &signs.knock, *to).await;
            },
            (i, bytes, from) = hear(sockets, &mut bytes) => {
                match signs.take(&sockets[i], bytes, from, found.contains(&(i, from))).await {
                    Taken::Knock if found.len() < MAX_FOUND && !found.contains(&(i, from)) => found.push((i, from)),
                    Taken::Way => return Some((i, from)),
                    _ => {}
                }
            }
        }
    }
}

/// Both sides meet once more, as only fresh ports help, and tell each other whether their network is a strict one.
pub(super) async fn dial(
    socket: UdpSocket,
    servers: &[SocketAddr],
    keys: &Keys,
    attempt: &Attempt,
) -> Option<(UdpSocket, SocketAddr)> {
    if GAVE_UP.lock().unwrap().is_some_and(|at| at.elapsed() < REST) {
        return None;
    }
    let (keys, attempt) = keys.again(attempt);
    let mine = look(servers).await;
    let sealed = keys.sealed(true, &attempt, &mine);
    let asked = async {
        loop {
            match find(&socket, servers, &keys, &sealed).await {
                // The receiver looks at its own network at the same time.
                Err(NoWay::Nobody) => sleep(ASK_AGAIN).await,
                met => return met.ok(),
            }
        }
    };
    let met = timeout(ASK_LIMIT, asked).await.ok()??;
    let way = tried(socket, &Signs::of(&keys, true, &attempt), &mine, met.at, &met.places).await?;
    if way.is_none() {
        *GAVE_UP.lock().unwrap() = Some(Instant::now());
    }
    way
}

pub(super) async fn accept(
    socket: UdpSocket,
    servers: &[SocketAddr],
    keys: &Keys,
    attempt: &Attempt,
) -> Option<(UdpSocket, SocketAddr)> {
    let (keys, attempt) = keys.again(attempt);
    let mine = look(servers).await;
    let sealed = || keys.sealed(false, &attempt, &mine);
    let asked = waited(&socket, servers, &keys, sealed, |met| met.attempt == attempt, |_| {});
    let met = timeout(ASK_LIMIT, asked).await.ok()??;
    tried(socket, &Signs::of(&keys, false, &attempt), &mine, met.at, &met.places).await?
}

/// None when it was not tried: neither network is strict, or both are. `at` is what the meeting point says and `theirs`
/// what the other side says, so neither of them alone can send the knocks somewhere else.
async fn tried(
    socket: UdpSocket,
    signs: &Signs,
    mine: &[SocketAddr],
    at: SocketAddr,
    theirs: &[SocketAddr],
) -> Option<Option<(UdpSocket, SocketAddr)>> {
    match (mine, theirs) {
        ([], [_, ..]) => {
            let seen: Vec<_> = theirs.iter().filter(|seen| seen.ip() == at.ip()).map(SocketAddr::port).collect();
            let knocks = guesses(&seen).into_iter().map(|port| (0, SocketAddr::new(at.ip(), port)));
            let way = knock(std::slice::from_ref(&socket), signs, knocks).await;
            Some(way.map(|(_, at)| (socket, at)))
        }
        ([_, ..], []) => {
            drop(socket);
            let _one = OPENED.try_acquire().ok()?;
            let mut sockets: Vec<_> = (0..most_sockets()).map_while(|_| super::socket().ok()).collect();
            let knocks = (0..sockets.len()).cycle().map(|i| (i, at));
            let way = knock(&sockets, signs, knocks).await;
            Some(way.map(|(i, at)| (sockets.swap_remove(i), at)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
