//! The packets of the meeting point, as docs/protocol/11-receivers.md describes them. `packets.txt` has one example of
//! each; the program that answers is tested with the same file.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

/// The first two bits are 0, so QUIC drops what comes late.
const MAGIC: [u8; 4] = [0x01, b'm', b'v', b'x'];
/// No answer is longer than a question, so nobody can use the meeting point to multiply a flood.
const ASKED: usize = 256;
pub const MAX_SEALED: usize = 200;

pub type Room = [u8; 16];
pub type Cookie = [u8; 16];

#[derive(Clone, Copy)]
pub enum Asked {
    /// A receiver waits here.
    Here = 1,
    /// A host looks for it.
    Find = 2,
}

#[derive(Debug, PartialEq)]
pub enum Told<'a> {
    /// To be sent along, as the proof that the sender gets what is sent to its address, and that address as seen there.
    Cookie(Cookie, SocketAddr),
    Waiting,
    Nobody,
    /// The other one: its outside address and what it sealed for this side.
    Peer {
        at: SocketAddr,
        sealed: &'a [u8],
    },
}

/// 16 bytes of address, IPv4 as `::ffff:a.b.c.d`, and 2 of port.
pub fn put(out: &mut Vec<u8>, at: SocketAddr) {
    let ip = match at.ip() {
        IpAddr::V4(ip) => ip.to_ipv6_mapped(),
        IpAddr::V6(ip) => ip,
    };
    out.extend_from_slice(&ip.octets());
    out.extend_from_slice(&at.port().to_be_bytes());
}

pub fn get(bytes: &[u8]) -> Option<(SocketAddr, &[u8])> {
    let (ip, rest) = bytes.split_first_chunk::<16>()?;
    let (port, rest) = rest.split_first_chunk::<2>()?;
    Some((SocketAddr::new(Ipv6Addr::from(*ip).to_canonical(), u16::from_be_bytes(*port)), rest))
}

pub fn packet(kind: u8) -> Vec<u8> {
    [&MAGIC[..], &[kind]].concat()
}

impl Asked {
    pub fn write(self, room: &Room, cookie: &Cookie, sealed: &[u8]) -> Vec<u8> {
        let mut out = [&packet(self as u8), &room[..], cookie, &[sealed.len() as u8], sealed].concat();
        out.resize(ASKED, 0);
        out
    }
}

impl<'a> Told<'a> {
    pub fn read(bytes: &'a [u8]) -> Option<Self> {
        let (kind, rest) = bytes.strip_prefix(&MAGIC)?.split_first()?;
        match kind {
            3 => rest.split_first_chunk().and_then(|(cookie, rest)| Some(Self::Cookie(*cookie, get(rest)?.0))),
            4 => Some(Self::Waiting),
            5 => Some(Self::Nobody),
            6 => get(rest).map(|(at, sealed)| Self::Peer { at, sealed }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(name: &str) -> Vec<u8> {
        let line = include_str!("packets.txt").lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": "));
        let hex = line.unwrap_or_else(|| panic!("no {name}"));
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn the_examples_are_what_this_side_writes_and_reads() {
        let (room, cookie) = (b"the room of both", b"a cookie of ours");
        for (name, asked, sealed) in [("here", Asked::Here, &b"receiver"[..]), ("find", Asked::Find, b"host")] {
            let mut want = example(name);
            want.resize(ASKED, 0);
            assert_eq!(asked.write(room, cookie, sealed), want, "{name}");
        }
        let v4 = Told::Peer { at: "198.51.100.7:4000".parse().unwrap(), sealed: b"receiver" };
        let v6 = Told::Peer { at: "[2001:db8::7]:4000".parse().unwrap(), sealed: b"host" };
        for (name, told) in [
            ("cookie", Told::Cookie(*cookie, "198.51.100.9:6000".parse().unwrap())),
            ("waiting", Told::Waiting),
            ("nobody", Told::Nobody),
            ("peer-v4", v4),
            ("peer-v6", v6),
        ] {
            assert_eq!(Told::read(&example(name)), Some(told), "{name}");
        }
        for bytes in [&b""[..], b"\x01mv", b"\x01mvx", b"\x01mvx\x03short", b"\x01mvx\x06short", b"\x01mvx\x09"] {
            assert_eq!(Told::read(bytes), None);
        }
    }
}
