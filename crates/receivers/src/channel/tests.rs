use super::*;
use crate::wire::{Hello, State};
use tokio::io::DuplexStream;

const BIG: usize = 3 * PIECE_SENT + 77;

fn folder(dir: &tempfile::TempDir) -> Folder {
    Folder { path: FullPath::full(dir.path()).unwrap(), private: true, max_file: 1 << 24 }
}

fn cancel(id: u64) -> Message {
    Message::Cancel { id }
}

async fn file(dir: &tempfile::TempDir, bytes: &[u8]) -> HashedFile {
    let path = FullPath::full(dir.path().join("in.wav")).unwrap();
    path.write(bytes).unwrap();
    hashed(&path).await.unwrap()
}

async fn joined(a: DuplexStream, b: DuplexStream, dir: &tempfile::TempDir) -> ((Sender, Receiver), (Sender, Receiver)) {
    let code = Code::random();
    let (host, receiver) = tokio::join!(connect(a, &code, folder(dir)), accept(b, &code, folder(dir)));
    (host.unwrap(), receiver.unwrap())
}

async fn pair(dir: &tempfile::TempDir) -> ((Sender, Receiver), (Sender, Receiver)) {
    let (a, b) = tokio::io::duplex(1 << 16);
    joined(a, b, dir).await
}

async fn message(rx: &mut Receiver) -> Message {
    match rx.recv().await.unwrap() {
        Incoming::Message(m) => m,
        other => panic!("{other:?}"),
    }
}

/// A side that has the code but writes what it likes.
async fn hostile(dir: &tempfile::TempDir) -> (Writer<DuplexStream>, Receiver, Sender) {
    let (a, b) = tokio::io::duplex(1 << 23);
    let code = Code::random();
    let host = async {
        let (write, noise) = handshake(a, &code, true).await.unwrap();
        let mut writer = Writer { write, noise: Arc::new(noise), nonce: 0 };
        writer.message(&Message::Ping).await;
        writer
    };
    let (writer, receiver) = tokio::join!(host, accept(b, &code, folder(dir)));
    let (tx, rx) = receiver.unwrap();
    (writer, rx, tx)
}

impl Writer<DuplexStream> {
    async fn sealed(&mut self, plain: &[u8]) {
        let mut sealed = vec![0; SEALED_MAX];
        let len = self.noise.write_message(self.nonce, plain, &mut sealed).unwrap();
        self.nonce += 1;
        self.write.write_all(&(len as u16).to_be_bytes()).await.unwrap();
        self.write.write_all(&sealed[..len]).await.unwrap();
    }

    async fn message(&mut self, m: &Message) {
        self.frame(MESSAGE, &serde_json::to_vec(m).unwrap()).await.unwrap();
    }
}

fn left_in(dir: &tempfile::TempDir) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n != "in.wav").collect()
}

#[tokio::test]
async fn messages_and_files_arrive_as_they_were_sent() {
    let dir = tempfile::tempdir().unwrap();
    let ((host, mut from_receiver), (receiver, mut from_host)) = pair(&dir).await;
    let hello = Message::Hello(Hello {
        protocol: 1,
        app: "0.13.3".into(),
        name: "Příliš žluťoučký".into(),
        system: String::new(),
        state: Some(State::default()),
        ..Hello::default()
    });
    let long = Message::Run { id: 1, op: "synth".into(), params: "x".repeat(900_000).into(), files: vec![] };
    let bytes: Vec<u8> = (0..BIG).map(|i| (i * 31 % 251) as u8).collect();
    let sent = async {
        host.send(&hello).await.unwrap();
        host.send(&long).await.unwrap();
        host.send_file(file(&dir, &bytes).await).await.unwrap();
        host.send_file(file(&dir, b"").await).await.unwrap();
        host.send(&cancel(7)).await.unwrap();
    };
    let heard = async {
        assert_eq!(message(&mut from_host).await, hello);
        assert_eq!(message(&mut from_host).await, long);
        for want in [&bytes[..], b""] {
            let Incoming::File(got) = from_host.recv().await.unwrap() else { panic!() };
            assert_eq!(got.size, want.len() as u64);
            assert!(std::fs::read(got.file.path()).unwrap() == want);
        }
        assert_eq!(message(&mut from_host).await, cancel(7));
    };
    tokio::join!(sent, heard);
    receiver.send(&cancel(8)).await.unwrap();
    assert_eq!(message(&mut from_receiver).await, cancel(8));
    assert!(left_in(&dir).is_empty());
}

#[tokio::test]
async fn a_message_passes_a_long_file() {
    let dir = tempfile::tempdir().unwrap();
    let ((host, _from_receiver), (_receiver, mut from_host)) = pair(&dir).await;
    let long = file(&dir, &vec![5; 20 * PIECE_SENT]).await;
    let sending = tokio::spawn({
        let host = host.clone();
        async move { host.send_file(long).await }
    });
    while from_host.file.is_none() {
        let _ = timeout(Duration::from_millis(1), from_host.recv()).await;
    }
    let stop = cancel(1);
    let (sent, got) = tokio::join!(host.send(&stop), from_host.recv());
    sent.unwrap();
    assert!(matches!(got.unwrap(), Incoming::Message(Message::Cancel { id: 1 })));
    assert!(matches!(from_host.recv().await.unwrap(), Incoming::File(_)));
    sending.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_wrong_code_gets_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = tokio::io::duplex(1 << 16);
    let (codes, folder) = ((Code::random(), Code::random()), folder(&dir));
    let (host, receiver) = tokio::join!(connect(a, &codes.0, folder.clone()), accept(b, &codes.1, folder.clone()));
    assert!(matches!(host, Err(Fault::Refused)));
    assert!(matches!(receiver, Err(Fault::Refused)));

    for hello in [&b"GET / HTTP/1.1\r\n\r\n"[..], &[0xff; 200], &[0; 200]] {
        let (mut a, b) = tokio::io::duplex(1 << 16);
        a.write_all(hello).await.unwrap();
        assert!(matches!(accept(b, &codes.1, folder.clone()).await, Err(Fault::Refused)));
        let mut answer = Vec::new();
        a.read_to_end(&mut answer).await.unwrap();
        assert!(answer.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_repeated_handshake_does_not_prove_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let code = Code::random();
    let mut heard = [0; 2 + HANDSHAKE_LEN];
    let (a, mut b) = tokio::io::duplex(1 << 16);
    let listening = async { b.read_exact(&mut heard).await.map(|_| drop(b)) };
    let _ = tokio::join!(connect(a, &code, folder(&dir)), listening);

    for more in [&b""[..], &[0, 40], &[0; 42]] {
        let (mut a, b) = tokio::io::duplex(1 << 16);
        a.write_all(&heard).await.unwrap();
        a.write_all(more).await.unwrap();
        assert!(matches!(accept(b, &code, folder(&dir)).await, Err(Fault::Silent | Fault::Refused)));
    }
}

#[tokio::test(start_paused = true)]
async fn a_handshake_without_an_answer_ends_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let (_a, b) = tokio::io::duplex(1 << 16);
    assert!(matches!(accept(b, &Code::random(), folder(&dir)).await, Err(Fault::Silent)));
    let (_a, b) = tokio::io::duplex(1 << 16);
    assert!(matches!(connect(b, &Code::random(), folder(&dir)).await, Err(Fault::Silent)));
    assert_eq!(start.elapsed(), 2 * HANDSHAKE_LIMIT);
}

#[tokio::test]
async fn bytes_changed_on_the_way_end_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (a, mut a_far) = tokio::io::duplex(1 << 16);
    let (mut b_far, b) = tokio::io::duplex(1 << 16);
    let wire = tokio::spawn(async move {
        let mut shake = [0; 2 + HANDSHAKE_LEN];
        a_far.read_exact(&mut shake).await.unwrap();
        b_far.write_all(&shake).await.unwrap();
        b_far.read_exact(&mut shake).await.unwrap();
        a_far.write_all(&shake).await.unwrap();
        for change in [0, 1] {
            let mut len = [0; 2];
            a_far.read_exact(&mut len).await.unwrap();
            let mut sealed = vec![0; usize::from(u16::from_be_bytes(len))];
            a_far.read_exact(&mut sealed).await.unwrap();
            sealed[9] ^= change;
            b_far.write_all(&len).await.unwrap();
            b_far.write_all(&sealed).await.unwrap();
        }
        let _ = tokio::io::copy_bidirectional(&mut a_far, &mut b_far).await;
    });
    let ((host, _rx), (_tx, mut from_host)) = joined(a, b, &dir).await;
    host.send(&cancel(1)).await.unwrap();
    assert!(matches!(from_host.recv().await, Err(Fault::Broken(_))));
    drop((host, _rx, _tx, from_host));
    wire.await.unwrap();
}

#[tokio::test]
async fn hostile_lengths_and_files_end_the_connection() {
    let sha = "0".repeat(64);
    let announce = |size| serde_json::to_vec(&Message::File { sha256: sha.clone(), size }).unwrap();
    let framed = |kind: u8, payload: &[u8]| {
        let mut f = (payload.len() as u32 + 1).to_be_bytes().to_vec();
        f.push(kind);
        f.extend_from_slice(payload);
        f
    };
    let cases: Vec<Vec<u8>> = vec![
        vec![0, 0, 0, 0],
        vec![0xff, 0xff, 0xff, 0xff, 0],
        (PAYLOAD_MAX as u32 + 2).to_be_bytes().to_vec(),
        framed(2, b"x"),
        framed(MESSAGE, b"{"),
        framed(MESSAGE, br#"{"t":"format_disk"}"#),
        framed(MESSAGE, b"\xff\xfe"),
        framed(PIECE, b"x"),
        framed(MESSAGE, &announce(u64::MAX)),
        framed(MESSAGE, &announce((1 << 24) + 1)),
        framed(MESSAGE, &announce(0)),
        [framed(MESSAGE, &announce(5)), framed(MESSAGE, &announce(5))].concat(),
        [framed(MESSAGE, &announce(5)), framed(PIECE, b"123456")].concat(),
        [framed(MESSAGE, &announce(5)), framed(PIECE, b"")].concat(),
        [framed(MESSAGE, &announce(5)), framed(PIECE, b"12345")].concat(),
    ];
    for case in cases {
        let dir = tempfile::tempdir().unwrap();
        let (mut host, mut rx, _tx) = hostile(&dir).await;
        host.sealed(&case).await;
        let got = rx.recv().await;
        assert!(matches!(got, Err(Fault::Broken(_))), "{:?}: {got:?}", String::from_utf8_lossy(&case));
        drop(rx);
        assert!(left_in(&dir).is_empty());
    }
}

#[tokio::test]
async fn a_file_cut_in_the_middle_is_never_given_out() {
    for host_sends in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let ((host, from_receiver), (receiver, from_host)) = pair(&dir).await;
        let long = file(&dir, &vec![9; 20 * PIECE_SENT]).await;
        let (sender, other_end, mut reader) =
            if host_sends { (host, from_receiver, from_host) } else { (receiver, from_host, from_receiver) };
        let sending = tokio::spawn(async move { sender.send_file(long).await });
        while reader.file.as_ref().is_none_or(|f| f.left == f.size) {
            let _ = timeout(Duration::from_millis(1), reader.recv()).await;
        }
        assert_eq!(left_in(&dir).len(), 1);
        drop(other_end);
        assert!(matches!(sending.await.unwrap(), Err(Fault::Lost(_))));
        assert!(matches!(reader.recv().await, Err(Fault::Lost(_))));
        drop(reader);
        assert!(left_in(&dir).is_empty());
    }
}

#[tokio::test]
async fn a_file_that_cannot_be_written_here_leaves_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let ((host, _rx), (_tx, mut from_host)) = pair(&dir).await;
    from_host.files_into(FullPath::full(dir.path().join("gone")).unwrap());
    let long = file(&dir, &[1; BIG]).await;
    let sha = long.sha256.clone();
    let sent = async {
        host.send_file(long).await.unwrap();
        host.send(&cancel(2)).await.unwrap();
    };
    let heard = async {
        assert!(matches!(from_host.recv().await.unwrap(), Incoming::Failed { sha256, .. } if sha256 == sha));
        assert_eq!(message(&mut from_host).await, cancel(2));
    };
    tokio::join!(sent, heard);
}

#[tokio::test]
async fn what_was_sent_arrives_when_the_sender_leaves_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let ((host, rx), (_tx, mut from_host)) = pair(&dir).await;
    host.send(&cancel(3)).await.unwrap();
    drop((host, rx));
    assert_eq!(message(&mut from_host).await, cancel(3));
    assert!(matches!(from_host.recv().await, Err(Fault::Lost(_))));
}

#[tokio::test(start_paused = true)]
async fn a_quiet_connection_stays_and_a_silent_one_ends_after_30_s() {
    let dir = tempfile::tempdir().unwrap();
    let ((_host, mut from_receiver), (_receiver, mut from_host)) = pair(&dir).await;
    let quiet = async { tokio::join!(from_receiver.recv(), from_host.recv()) };
    assert!(timeout(Duration::from_secs(3600), quiet).await.is_err());

    let (_host, mut rx, tx) = hostile(&dir).await;
    let start = Instant::now();
    assert!(matches!(rx.recv().await, Err(Fault::Lost(_))));
    assert_eq!(start.elapsed(), SILENCE);
    drop(rx);
    assert!(tx.send(&cancel(1)).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_slow_file_is_not_silence() {
    let dir = tempfile::tempdir().unwrap();
    let (mut host, mut rx, _tx) = hostile(&dir).await;
    let bytes = [4; 10];
    let sha256 = hex(&Sha256::digest(bytes));
    let slow = async {
        host.message(&Message::File { sha256, size: 10 }).await;
        for b in bytes {
            tokio::time::sleep(Duration::from_secs(29)).await;
            host.frame(PIECE, &[b]).await.unwrap();
        }
    };
    let (_, got) = tokio::join!(slow, rx.recv());
    assert!(matches!(got.unwrap(), Incoming::File(_)));
}

#[tokio::test(start_paused = true)]
async fn a_side_that_is_gone_is_told_from_one_that_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let limit = Duration::from_secs(3);
    let ((_host, mut from_receiver), (receiver, mut from_host)) = pair(&dir).await;
    let both = tokio::spawn(async move { tokio::join!(from_receiver.recv(), from_host.recv()) });
    assert!(receiver.alive(limit).await);
    both.abort();

    let (_host, mut rx, tx) = hostile(&dir).await;
    let reading = tokio::spawn(async move { rx.recv().await.map(|_| ()) });
    assert!(!tx.alive(limit).await);
    reading.abort();
}

#[tokio::test]
async fn dropping_the_receiver_frees_a_sender_that_is_stuck() {
    let dir = tempfile::tempdir().unwrap();
    let ((host, rx), _stuck) = pair(&dir).await;
    let long = file(&dir, &vec![1; 20 * PIECE_SENT]).await;
    let sending = tokio::spawn(async move { host.send_file(long).await });
    tokio::task::yield_now().await;
    drop(rx);
    assert!(sending.await.unwrap().is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn a_private_file_is_for_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mode = |private| {
        let file = Folder { private, ..folder(&dir) }.create().unwrap();
        file.as_file().metadata().unwrap().permissions().mode() & 0o777
    };
    let plain = dir.path().join("plain");
    std::fs::write(&plain, "").unwrap();
    assert_eq!(mode(true), 0o600);
    assert_eq!(mode(false), plain.metadata().unwrap().permissions().mode() & 0o777);
}
