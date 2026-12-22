//! Why a receiver gives no answer, in the words of the link's `state` event.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::time::{Instant, timeout_at};

const LIMIT: Duration = Duration::from_secs(10);

pub const UNREACHABLE: &str = "unreachable";
pub const CLOSED: &str = "closed";
pub const FIREWALL: &str = "firewall";
pub const SILENT: &str = "silent";
pub const NOT_ALLOWED: &str = "not_allowed";

/// Whether the network knows a computer at an address, asked right after a connection to it was tried.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
enum There {
    Yes,
    No,
    /// In this network, but the system has not even asked it: macOS does so while Mimvox has no permission.
    NotAsked,
    /// Not in a network of this computer, so nobody here can tell.
    Unknown,
}

/// Connects, or says why not. `left` is a receiver that was connected a moment ago: the network still knows a computer
/// that has just been turned off, and no firewall was in its way.
pub(crate) async fn dial(host: &str, port: u16, left: bool) -> Result<TcpStream, &'static str> {
    let until = Instant::now() + LIMIT;
    let addresses = match timeout_at(until, tokio::net::lookup_host((host, port))).await {
        Ok(Ok(found)) => found.collect::<Vec<_>>(),
        _ => return Err(UNREACHABLE),
    };
    let mut why = UNREACHABLE;
    for address in addresses {
        let error = match timeout_at(until, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => Some(e),
            Err(_) => None,
        };
        why = match reason(error.as_ref(), || neighbour(address)).await {
            FIREWALL if left => UNREACHABLE,
            why => why,
        };
    }
    Err(why)
}

/// `error` is none when nothing at all came back.
async fn reason<F: Future<Output = There>>(error: Option<&io::Error>, there: impl FnOnce() -> F) -> &'static str {
    let kind = error.map(io::Error::kind);
    match kind {
        Some(io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset) => return CLOSED,
        Some(io::ErrorKind::PermissionDenied) => return NOT_ALLOWED,
        Some(io::ErrorKind::NetworkUnreachable | io::ErrorKind::NetworkDown) => return UNREACHABLE,
        _ => {}
    }
    match there().await {
        There::Yes => FIREWALL,
        There::No => UNREACHABLE,
        There::NotAsked if kind == Some(io::ErrorKind::HostUnreachable) => NOT_ALLOWED,
        There::NotAsked | There::Unknown => SILENT,
    }
}

async fn neighbour(address: SocketAddr) -> There {
    tokio::task::spawn_blocking(move || match address.ip().to_canonical() {
        IpAddr::V4(ip) => known(ip),
        IpAddr::V6(_) => There::Unknown,
    })
    .await
    .unwrap_or(There::Unknown)
}

#[cfg(target_os = "linux")]
fn known(ip: std::net::Ipv4Addr) -> There {
    in_table(&std::fs::read_to_string("/proc/net/arp").unwrap_or_default(), ip)
}

/// The kernel keeps a line without `ATF_COM` for an address that nobody answered for.
#[cfg(any(target_os = "linux", test))]
fn in_table(table: &str, ip: std::net::Ipv4Addr) -> There {
    let ip = ip.to_string();
    let mut flags =
        table.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).filter(|l| l.first() == Some(&&*ip));
    match flags.next().and_then(|l| u32::from_str_radix(l.get(2)?.trim_start_matches("0x"), 16).ok()) {
        Some(flags) if flags & 2 != 0 => There::Yes,
        Some(_) => There::No,
        None => There::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn known(ip: std::net::Ipv4Addr) -> There {
    let asked = std::process::Command::new("/usr/sbin/arp").arg("-n").arg(ip.to_string()).output();
    match asked.map_or(There::Unknown, |o| in_answer(&String::from_utf8_lossy(&o.stdout))) {
        There::Unknown if beside(ip) => There::NotAsked,
        found => found,
    }
}

#[cfg(any(target_os = "macos", test))]
fn in_answer(arp: &str) -> There {
    match arp.split(") at ").nth(1) {
        Some(at) if at.starts_with("(incomplete)") => There::No,
        Some(_) => There::Yes,
        None => There::Unknown,
    }
}

/// In a network this computer is in.
#[cfg(any(windows, target_os = "macos"))]
fn beside(ip: std::net::Ipv4Addr) -> bool {
    if_addrs::get_if_addrs().unwrap_or_default().iter().any(|i| match &i.addr {
        if_addrs::IfAddr::V4(own) => {
            let mask = u32::from(own.netmask);
            !own.ip.is_loopback() && mask != u32::MAX && u32::from(own.ip) & mask == u32::from(ip) & mask
        }
        if_addrs::IfAddr::V6(_) => false,
    })
}

#[cfg(windows)]
fn known(ip: std::net::Ipv4Addr) -> There {
    use windows_sys::Win32::NetworkManagement::IpHelper::SendARP;
    // Windows gives the same error for a computer that is off and one in another network.
    if !beside(ip) {
        return There::Unknown;
    }
    let (mut mac, mut len) = ([0u8; 8], 8u32);
    // SAFETY: `mac` has the `len` bytes that are said to be there.
    let answer = unsafe { SendARP(u32::from_ne_bytes(ip.octets()), 0, mac.as_mut_ptr().cast(), &mut len) };
    if answer == 0 && len > 0 { There::Yes } else { There::No }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn known(_: std::net::Ipv4Addr) -> There {
    There::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn each_way_of_not_answering_has_its_reason() {
        let kind = |kind| Some(io::Error::from(kind));
        for (error, there, why) in [
            (kind(io::ErrorKind::ConnectionRefused), There::Yes, CLOSED),
            (kind(io::ErrorKind::ConnectionRefused), There::Unknown, CLOSED),
            (kind(io::ErrorKind::PermissionDenied), There::Yes, NOT_ALLOWED),
            (kind(io::ErrorKind::NetworkUnreachable), There::Unknown, UNREACHABLE),
            (None, There::Yes, FIREWALL),
            // firewalld answers that there is no way to the computer, which has answered for its address.
            (kind(io::ErrorKind::HostUnreachable), There::Yes, FIREWALL),
            (kind(io::ErrorKind::HostUnreachable), There::No, UNREACHABLE),
            (kind(io::ErrorKind::TimedOut), There::No, UNREACHABLE),
            (None, There::Unknown, SILENT),
            (kind(io::ErrorKind::HostUnreachable), There::Unknown, SILENT),
            (kind(io::ErrorKind::HostUnreachable), There::NotAsked, NOT_ALLOWED),
        ] {
            assert_eq!(reason(error.as_ref(), || async move { there }).await, why, "{error:?} {there:?}");
        }
    }

    #[test]
    fn the_tables_of_neighbours_are_read() {
        let table = "IP address       HW type     Flags       HW address            Mask     Device
192.168.0.18     0x1         0x2         d4:5d:64:62:f7:fa     *        eth0
192.168.0.188    0x1         0x0         00:00:00:00:00:00     *        eth0
192.168.0.1      0x1         0x6         3c:78:95:1e:d5:48     *        eth0
";
        for (ip, there) in
            [([192, 168, 0, 18], There::Yes), ([192, 168, 0, 188], There::No), ([192, 168, 0, 1], There::Yes)]
        {
            assert_eq!(in_table(table, ip.into()), there, "{ip:?}");
        }
        assert_eq!(in_table(table, [192, 168, 0, 8].into()), There::Unknown);
        for (said, there) in [
            ("? (192.168.0.5) at d4:5d:64:62:f7:fa on en0 ifscope [ethernet]\n", There::Yes),
            ("? (192.168.0.77) at (incomplete) on en0 ifscope [ethernet]\n", There::No),
            ("10.1.2.3 (10.1.2.3) -- no entry\n", There::Unknown),
        ] {
            assert_eq!(in_answer(said), there, "{said}");
        }
    }
}
