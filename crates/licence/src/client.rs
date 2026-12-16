use crate::{Receipt, State, Store, open};
use ed25519_dalek::VerifyingKey;
use std::io::Read;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const SERVER: &str = "https://hevlich.com/mimvox/licence";

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Active,
    Moved,
    Revoked,
    NotAccepted,
    /// An English technical reason for the log; it never holds a licence, a name or a device id.
    Unreachable(String),
}

pub fn server() -> String {
    #[cfg(feature = "licence-dev")]
    if let Ok(server) = std::env::var("MIMVOX_LICENCE_SERVER") {
        return server;
    }
    SERVER.to_owned()
}

/// Blocking; call it on a thread of its own. Only a valid receipt for this licence and device is ever saved.
pub fn check(store: &Store, keys: &[VerifyingKey], server: &str, take: bool) -> Outcome {
    check_within(store, keys, server, take, TIMEOUT, MAX_BODY)
}

fn unreachable(reason: &str) -> Outcome {
    Outcome::Unreachable(reason.to_owned())
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn endpoint(server: &str) -> Result<reqwest::Url, &'static str> {
    let url = reqwest::Url::parse(server).map_err(|_| "the server address is not a URL")?;
    match url.scheme() {
        "https" => {}
        "http" if url.host_str().is_some_and(is_loopback) => {}
        _ => return Err("the server address is neither https nor a local http address"),
    }
    reqwest::Url::parse(&format!("{}/v1/check", server.trim_end_matches('/')))
        .map_err(|_| "the server address is not a URL")
}

fn tls() -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone()).map_err(|e| e.to_string())?;
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

fn failure(error: &reqwest::Error) -> Outcome {
    unreachable(if error.is_timeout() {
        "the request timed out"
    } else if error.is_connect() {
        "could not connect to the server"
    } else {
        "the request failed"
    })
}

fn read_body(mut response: reqwest::blocking::Response, limit: u64, deadline: Instant) -> Result<String, Outcome> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if Instant::now() >= deadline {
            return Err(unreachable("the reply timed out"));
        }
        match response.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(unreachable("the reply could not be read")),
        }
        if bytes.len() as u64 > limit {
            return Err(unreachable("the reply is too large"));
        }
    }
    String::from_utf8(bytes).map_err(|_| unreachable("the reply is not text"))
}

fn check_within(
    store: &Store,
    keys: &[VerifyingKey],
    server: &str,
    take: bool,
    timeout: Duration,
    limit: u64,
) -> Outcome {
    let deadline = Instant::now() + timeout;
    let Some((licence, text)) = store.licence_text(keys) else { return Outcome::NotAccepted };
    let url = match endpoint(server) {
        Ok(url) => url,
        Err(reason) => return unreachable(reason),
    };
    let Ok(device) = store.device() else { return unreachable("the device id is unavailable") };
    let tls = match tls() {
        Ok(tls) => tls,
        Err(_) => return unreachable("TLS could not be set up"),
    };
    let Ok(client) = reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
    else {
        return unreachable("the HTTP client could not be built");
    };
    let request = serde_json::json!({
        "v": 1,
        "licence": text,
        "device": device,
        "take": take,
        "app": env!("CARGO_PKG_VERSION"),
    });
    let response = match client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(request.to_string())
        .send()
    {
        Ok(response) => response,
        Err(e) => return failure(&e),
    };
    let status = response.status();
    let body = match read_body(response, limit, deadline) {
        Ok(body) => body,
        Err(outcome) => return outcome,
    };
    match status.as_u16() {
        200 => {}
        400 => {
            let refused = serde_json::from_str::<serde_json::Value>(&body)
                .is_ok_and(|v| v.get("error").and_then(|e| e.as_str()) == Some("not_a_licence"));
            return if refused { Outcome::NotAccepted } else { unreachable("the server refused the request") };
        }
        _ => return Outcome::Unreachable(format!("the server answered {status}")),
    }
    let Ok(receipt) = open::<Receipt>(&body, keys) else { return unreachable("the reply is not a signed receipt") };
    if receipt.licence != licence.id || receipt.device != device {
        return unreachable("the receipt is for another licence or device");
    }
    let saved = store.save_receipt(&body);
    match receipt.state {
        State::Active if saved.is_err() => unreachable("the receipt could not be saved"),
        State::Active => Outcome::Active,
        State::Moved => Outcome::Moved,
        State::Revoked => Outcome::Revoked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Licence, Mode, seal};
    use ed25519_dalek::SigningKey;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Instant;

    fn fixture() -> (tempfile::TempDir, Store, SigningKey) {
        let dir = tempfile::tempdir().unwrap();
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = SigningKey::from_bytes(&seed);
        let store = Store::new(&dir.path().join("data"), &dir.path().join("config"));
        let licence = Licence { v: 1, id: "lic-1".into(), number: 7, name: "Ada".into(), issued: "2026-12-16".into() };
        store.save_licence(&seal(&licence, &key)).unwrap();
        let receipt = Receipt {
            v: 1,
            licence: "lic-1".into(),
            device: store.device().unwrap(),
            state: State::Active,
            at: "now".into(),
        };
        store.save_receipt(&seal(&receipt, &key)).unwrap();
        store.set_commercial(true).unwrap();
        (dir, store, key)
    }

    fn keep_commercial(store: &Store, key: &SigningKey, server: &str, timeout: Duration, limit: u64) {
        let keys = [key.verifying_key()];
        let started = Instant::now();
        let outcome = check_within(store, &keys, server, true, timeout, limit);
        assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "took {:?}", started.elapsed());
        assert_eq!(store.mode(&keys), Mode::Commercial { number: 7 });
    }

    #[test]
    fn no_answer_ends_at_the_limit() {
        let (_dir, store, key) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let _held = std::thread::spawn(move || {
            let _conn = listener.accept();
            std::thread::sleep(Duration::from_secs(10));
        });
        keep_commercial(&store, &key, &server, Duration::from_millis(300), MAX_BODY);
    }

    #[test]
    fn a_dripping_body_ends_at_the_limit() {
        let (_dir, store, key) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let _drip = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n");
            for _ in 0..100 {
                if conn.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        keep_commercial(&store, &key, &server, Duration::from_millis(500), MAX_BODY);
    }

    #[test]
    fn a_stalled_body_ends_at_the_limit() {
        let (_dir, store, key) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let _stall = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nx");
            std::thread::sleep(Duration::from_secs(10));
        });
        keep_commercial(&store, &key, &server, Duration::from_millis(500), MAX_BODY);
    }

    #[test]
    fn a_small_limit_refuses_a_long_reply() {
        let (_dir, store, key) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let _reply = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n");
            let _ = conn.write_all(&[b'x'; 100]);
        });
        keep_commercial(&store, &key, &server, Duration::from_secs(2), 50);
    }

    #[test]
    fn plain_http_is_for_loopback_only() {
        for ok in
            ["http://localhost:1", "http://127.0.0.1:1", "http://[::1]:1", "https://hevlich.com/x", "http://127.1.2.3"]
        {
            assert!(endpoint(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://hevlich.com",
            "http://192.0.2.1",
            "http://localhost.example.com",
            "ftp://127.0.0.1",
            "127.0.0.1",
            "",
        ] {
            assert!(endpoint(bad).is_err(), "{bad}");
        }
        assert_eq!(endpoint("https://hevlich.com/mimvox/licence/").unwrap().path(), "/mimvox/licence/v1/check");
    }

    #[cfg(not(feature = "licence-dev"))]
    #[test]
    fn the_server_is_fixed_without_the_dev_feature() {
        assert_eq!(server(), SERVER);
    }

    #[cfg(feature = "licence-dev")]
    #[test]
    fn the_dev_feature_reads_the_environment() {
        unsafe { std::env::set_var("MIMVOX_LICENCE_SERVER", "http://127.0.0.1:9") };
        assert_eq!(server(), "http://127.0.0.1:9");
        unsafe { std::env::remove_var("MIMVOX_LICENCE_SERVER") };
        assert_eq!(server(), SERVER);
    }
}
