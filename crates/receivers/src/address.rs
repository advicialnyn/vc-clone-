//! The address and code of a receiver.

use std::fmt;

use blake2::{Blake2s256, Digest};

use crate::PORT;

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LETTERS: usize = 26;
/// So many letters without `mimvox://` are meant as a code.
const LIKELY: usize = 20;
const LABEL: &[u8] = b"mimvox receiver 1";
const SCHEME: &str = "mimvox://";
const CARD_SCHEME: &str = "mimvox-card://";

/// 130 random bits, five to a letter.
#[derive(Clone, PartialEq, Eq)]
pub struct Code([u8; LETTERS]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Address {
    Net {
        /// Without the brackets of an IPv6 address.
        host: String,
        port: u16,
        code: Code,
    },
    /// The code alone, for the way through the meeting point.
    Code(Code),
    /// Another card of this computer.
    Card(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressError {
    NotAnAddress,
    NoCode,
    BadCode,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAnAddress => "not the address of a receiver",
            Self::NoCode => "the address has no code",
            Self::BadCode => "the code has a wrong length or letter",
        })
    }
}

impl std::error::Error for AddressError {}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Code(..)")
    }
}

fn letter(c: char) -> Option<u8> {
    let c = match c.to_ascii_uppercase() {
        'O' => '0',
        'I' | 'L' => '1',
        c => c,
    };
    ALPHABET.iter().position(|&a| char::from(a) == c).map(|i| i as u8)
}

impl Code {
    pub fn random() -> Self {
        let mut bits = [0; LETTERS];
        getrandom::fill(&mut bits).expect("the system gives random numbers");
        Self(bits.map(|b| b & 31))
    }

    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let letters: Vec<u8> = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(letter)
            .collect::<Option<_>>()
            .ok_or(AddressError::BadCode)?;
        letters.try_into().map(Self).map_err(|_| AddressError::BadCode)
    }

    /// As it is shown: `XXXXX-XXXXX-XXXXX-XXXXX-XXXXXX`.
    pub fn grouped(&self) -> String {
        let mut shown = String::with_capacity(LETTERS + 4);
        for (i, &b) in self.0.iter().enumerate() {
            if i % 5 == 0 && (5..25).contains(&i) {
                shown.push('-');
            }
            shown.push(char::from(ALPHABET[usize::from(b)]));
        }
        shown
    }

    /// The key of the connection: BLAKE2s of the label and the 130 bits, first letter first, filled up with zeros.
    pub(crate) fn key(&self) -> [u8; 32] {
        self.stretched(LABEL)
    }

    pub(crate) fn stretched(&self, label: &[u8]) -> [u8; 32] {
        let mut bits = [0u8; 17];
        for (i, &b) in self.0.iter().enumerate() {
            let wide = u16::from(b) << (11 - i * 5 % 8);
            bits[i * 5 / 8] |= (wide >> 8) as u8;
            if let Some(next) = bits.get_mut(i * 5 / 8 + 1) {
                *next |= wide as u8;
            }
        }
        Blake2s256::new().chain_update(label).chain_update(bits).finalize().into()
    }
}

fn place(host: &str, port: u16) -> String {
    if host.contains(':') { format!("{SCHEME}[{host}]:{port}") } else { format!("{SCHEME}{host}:{port}") }
}

/// The line a person gives to the host.
pub fn line(host: &str, port: u16, code: &Code) -> String {
    format!("{}/{}", place(host, port), code.grouped())
}

fn after<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    text.get(..scheme.len()).filter(|s| s.eq_ignore_ascii_case(scheme)).map(|_| &text[scheme.len()..])
}

fn host_and_port(text: &str) -> Option<(&str, u16)> {
    let (host, port) = match text.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']')?;
            host.split('%').next()?.parse::<std::net::Ipv6Addr>().ok()?;
            (host, if port.is_empty() { None } else { Some(port.strip_prefix(':')?) })
        }
        None => match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
    };
    let port = match port {
        Some(p) => p.parse().ok().filter(|p| *p != 0)?,
        None => PORT,
    };
    let plain = |c: char| !c.is_whitespace() && !c.is_control() && !"/@?#[]".contains(c);
    (!host.is_empty() && host.chars().all(plain)).then_some((host, port))
}

pub fn parse(text: &str) -> Result<Address, AddressError> {
    let text = text.trim();
    if let Some(card) = after(text, CARD_SCHEME) {
        return card.parse().map(Address::Card).map_err(|_| AddressError::NotAnAddress);
    }
    let Some(rest) = after(text, SCHEME) else {
        let plain = |c: char| c.is_ascii_alphanumeric() || c.is_whitespace() || c == '-';
        let likely = text.chars().all(plain) && text.chars().filter(char::is_ascii_alphanumeric).count() >= LIKELY;
        return if likely { Code::parse(text).map(Address::Code) } else { Err(AddressError::NotAnAddress) };
    };
    let (place, code) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = host_and_port(place).ok_or(AddressError::NotAnAddress)?;
    if code.trim().is_empty() {
        return Err(AddressError::NoCode);
    }
    Ok(Address::Net { host: host.to_owned(), port, code: Code::parse(code)? })
}

impl Address {
    /// With the code, unlike `Display`.
    pub fn full(&self) -> String {
        match self {
            Self::Net { host, port, code } => line(host, *port, code),
            Self::Code(code) => code.grouped(),
            Self::Card(_) => self.to_string(),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net { host, port, .. } => f.write_str(&place(host, *port)),
            Self::Code(_) => Ok(()),
            Self::Card(n) => write!(f, "{CARD_SCHEME}{n}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "0123456789ABCDEFGHJKMNPQRS";

    fn code() -> Code {
        Code::parse(TEXT).unwrap()
    }

    #[test]
    fn a_code_comes_back_from_what_is_shown() {
        for _ in 0..50 {
            let code = Code::random();
            assert_eq!(Code::parse(&code.grouped()).unwrap(), code);
        }
        assert_ne!(Code::random(), Code::random());
        assert_eq!(code().grouped(), "01234-56789-ABCDE-FGHJK-MNPQRS");
    }

    #[test]
    fn a_code_is_read_as_people_write_it() {
        for text in
            ["o1234 56789 abcde fghjk mnpqrs", " Oi23-4567-89AB-CDEF-GHJK-MNPQ-RS\n", "0L23456789ABCDEFGHJKMNPQRS"]
        {
            assert_eq!(Code::parse(text).unwrap(), code(), "{text}");
        }
        for text in
            ["", "01234", "0123456789ABCDEFGHJKMNPQRSS", "U123456789ABCDEFGHJKMNPQRS", "é123456789ABCDEFGHJKMNPQRS"]
        {
            assert_eq!(Code::parse(text), Err(AddressError::BadCode), "{text}");
        }
    }

    #[test]
    fn every_letter_of_the_code_changes_the_key() {
        let mut keys = std::collections::HashSet::from([code().key()]);
        for i in 0..LETTERS {
            for bit in 0..5 {
                let mut other = code();
                other.0[i] ^= 1 << bit;
                assert!(keys.insert(other.key()), "letter {i}, bit {bit}");
            }
        }
    }

    #[test]
    fn an_address_comes_back_from_its_line() {
        for (host, port) in [("192.168.0.7", 7862), ("my-pc.local", 80), ("fd00::7", 7862), ("fe80::1%eth0", 9)] {
            let made = Address::Net { host: host.into(), port, code: code() };
            assert_eq!(parse(&made.full()).unwrap(), made);
        }
        let alone = Address::Code(code());
        assert_eq!((parse(&alone.full()).unwrap(), alone.to_string()), (alone, String::new()));
        assert_eq!(parse("mimvox-card://1").unwrap(), Address::Card(1));
        assert_eq!(Address::Card(1).full(), "mimvox-card://1");
    }

    #[test]
    fn an_address_is_read_as_people_paste_it() {
        let want = Address::Net { host: "10.0.0.2".into(), port: 7862, code: code() };
        for text in [
            " mimvox://10.0.0.2:7862/01234-56789-ABCDE-FGHJK-MNPQRS\r\n",
            "MIMVOX://10.0.0.2/01234 56789 abcde fghjk mnpqrs",
        ] {
            assert_eq!(parse(text).unwrap(), want, "{text}");
        }
    }

    #[test]
    fn what_is_wrong_with_an_address_is_told_apart() {
        use AddressError::*;
        for (text, why) in [
            ("", NotAnAddress),
            ("http://10.0.0.2:7862/x", NotAnAddress),
            ("01234-56789", NotAnAddress),
            ("01234-56789-ABCDE-FGHJK-MNPQR", BadCode),
            ("01234-56789-ABCDE-FGHJK-MNPQRU", BadCode),
            ("mimvox://", NotAnAddress),
            ("mimvox://:7862/x", NotAnAddress),
            ("mimvox://10.0.0.2:0/x", NotAnAddress),
            ("mimvox://10.0.0.2:78620/x", NotAnAddress),
            ("mimvox://fd00::7/x", NotAnAddress),
            ("mimvox://[fd00::7/x", NotAnAddress),
            ("mimvox://[10.0.0.2]:1/x", NotAnAddress),
            ("mimvox://my pc:1/x", NotAnAddress),
            ("mimvox-card://", NotAnAddress),
            ("mimvox-card://-1", NotAnAddress),
            ("mimvox://10.0.0.2:7862", NoCode),
            ("mimvox://10.0.0.2:7862/ ", NoCode),
            ("mimvox://10.0.0.2:7862/01234", BadCode),
        ] {
            assert_eq!(parse(text), Err(why), "{text}");
        }
    }

    #[test]
    fn the_code_shows_only_when_asked_for() {
        let address = Address::Net { host: "h".into(), port: 1, code: code() };
        assert_eq!(address.to_string(), "mimvox://h:1");
        assert!(!format!("{address:?} {:?}", code()).contains("0123"));
    }
}
