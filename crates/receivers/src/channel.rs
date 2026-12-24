//! The connection of a host and a receiver, the same on both sides: Noise, frames, files, and whether the other is there.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::time::Duration;

use mimvox_engine_client::path::FullPath;
use sha2::{Digest, Sha256};
use snow::{HandshakeState, StatelessTransportState};
use tempfile::NamedTempFile;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::address::Code;
use crate::wire::Message;

const NOISE: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
/// Both messages of the handshake: a public key and the seal of an empty payload.
const HANDSHAKE_LEN: usize = 48;
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(10);
const PING_AFTER: Duration = Duration::from_secs(10);
const SILENCE: Duration = Duration::from_secs(30);

const SEALED_MAX: usize = 65_535;
const SEAL: usize = 16;
const MESSAGE: u8 = 0;
const PIECE: u8 = 1;
const PAYLOAD_MAX: usize = 1 << 20;
/// Small enough for a `cancel` to pass between two pieces on a slow connection.
const PIECE_SENT: usize = 128 << 10;

#[derive(Debug)]
pub enum Fault {
    /// Another code, or something else than Mimvox at this address.
    Refused,
    /// No answer to the handshake in time.
    Silent,
    /// The connection broke or was ended.
    Lost(String),
    /// The other side did not keep to the protocol.
    Broken(&'static str),
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused => f.write_str("the code was not accepted"),
            Self::Silent => f.write_str("no answer"),
            Self::Lost(why) => write!(f, "the connection was lost: {why}"),
            Self::Broken(why) => write!(f, "the other side sent {why}"),
        }
    }
}

impl std::error::Error for Fault {}

fn lost(e: impl fmt::Display) -> Fault {
    Fault::Lost(e.to_string())
}

/// Where files that come in are written, as temporary files that go when they are dropped.
#[derive(Clone, Debug)]
pub struct Folder {
    pub path: FullPath,
    /// Readable by the owner only.
    pub private: bool,
    /// A larger file ends the connection.
    pub max_file: u64,
}

impl Folder {
    fn create(&self) -> io::Result<NamedTempFile> {
        let mut options = tempfile::Builder::new();
        options.prefix(".mimvox-").suffix(".part");
        #[cfg(unix)]
        if !self.private {
            use std::os::unix::fs::PermissionsExt;
            options.permissions(std::fs::Permissions::from_mode(0o666));
        }
        options.tempfile_in(&self.path)
    }
}

/// An open file, so it stays what it was when its name is given to another.
#[derive(Debug)]
pub struct HashedFile {
    pub sha256: String,
    pub size: u64,
    pub(crate) file: File,
    /// Where it begins, for a part of a larger file.
    pub(crate) start: u64,
}

pub async fn hashed(path: &FullPath) -> io::Result<HashedFile> {
    let file = path.open()?;
    tokio::task::spawn_blocking(move || HashedFile::read(file)).await?
}

impl HashedFile {
    pub(crate) fn read(mut file: File) -> io::Result<Self> {
        let mut hash = Sha256::new();
        let size = io::copy(&mut file, &mut hash)?;
        Ok(Self { sha256: hex(&hash.finalize()), size, file, start: 0 })
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
pub enum Incoming {
    Message(Message),
    File(Received),
    /// A file that could not be written here, as on a full disk. The connection goes on.
    Failed {
        sha256: String,
        error: io::Error,
    },
}

/// Whole, and with the hash it was announced with.
#[derive(Debug)]
pub struct Received {
    pub sha256: String,
    pub size: u64,
    pub file: NamedTempFile,
}

type Sent = oneshot::Sender<()>;
type Queued = (Vec<u8>, Option<Sent>);

/// `send` and `send_file` return when all of it was given to the system, so what was sent arrives also when the
/// connection is dropped right after.
#[derive(Clone)]
pub struct Sender {
    messages: mpsc::Sender<Queued>,
    files: mpsc::Sender<(HashedFile, Sent)>,
    heard: watch::Receiver<Instant>,
}

impl Sender {
    pub async fn send(&self, message: &Message) -> Result<(), Fault> {
        let (sent, done) = oneshot::channel();
        self.messages.send((encoded(message)?, Some(sent))).await.map_err(|_| closed())?;
        done.await.map_err(|_| closed())
    }

    /// Messages may pass between the pieces of the file: what must follow it is sent after this returns.
    pub async fn send_file(&self, file: HashedFile) -> Result<(), Fault> {
        let (sent, done) = oneshot::channel();
        self.files.send((file, sent)).await.map_err(|_| closed())?;
        done.await.map_err(|_| closed())
    }

    /// Whether anything comes from the other side within `limit` after a ping.
    pub async fn alive(&self, limit: Duration) -> bool {
        let mut heard = self.heard.clone();
        heard.borrow_and_update();
        let answer = async { self.send(&Message::Ping).await.is_ok() && heard.changed().await.is_ok() };
        timeout(limit, answer).await.unwrap_or(false)
    }
}

fn closed() -> Fault {
    lost("closed")
}

fn encoded(message: &Message) -> Result<Vec<u8>, Fault> {
    let json = serde_json::to_vec(message).map_err(lost)?;
    if json.len() > PAYLOAD_MAX { Err(Fault::Broken("a message that is too long")) } else { Ok(json) }
}

/// Dropping it ends the connection.
pub struct Receiver {
    read: Box<dyn AsyncRead + Send + Unpin>,
    noise: Arc<StatelessTransportState>,
    nonce: u64,
    sealed: Vec<u8>,
    open: Vec<u8>,
    heard: watch::Sender<Instant>,
    file: Option<FileIn>,
    folder: Folder,
    pong: mpsc::WeakSender<Queued>,
    end: CancellationToken,
    _end: DropGuard,
}

struct FileIn {
    sha256: String,
    size: u64,
    left: u64,
    hash: Sha256,
    file: io::Result<NamedTempFile>,
}

pub async fn connect<S>(stream: S, code: &Code, folder: Folder) -> Result<(Sender, Receiver), Fault>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (stream, noise) =
        timeout(HANDSHAKE_LIMIT, handshake(stream, code, true)).await.map_err(|_| Fault::Silent)??;
    let (tx, rx) = open(stream, noise, folder);
    tx.send(&Message::Ping).await?;
    Ok((tx, rx))
}

/// A side without the code gets no answer. The first message of the handshake can be a repeat of one that was listened
/// to, so the code is proven by what comes after it: the ping of `connect`.
pub async fn accept<S>(stream: S, code: &Code, folder: Folder) -> Result<(Sender, Receiver), Fault>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let proven = async {
        let (stream, noise) = handshake(stream, code, false).await?;
        let (tx, mut rx) = open(stream, noise, folder);
        rx.first().await.map_err(|_| Fault::Refused)?;
        Ok((tx, rx))
    };
    timeout(HANDSHAKE_LIMIT, proven).await.map_err(|_| Fault::Silent)?
}

async fn handshake<S>(mut stream: S, code: &Code, host: bool) -> Result<(S, StatelessTransportState), Fault>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let key = code.key();
    let builder = snow::Builder::new(NOISE.parse().map_err(lost)?).psk(0, &key).map_err(lost)?;
    let mut noise = if host { builder.build_initiator() } else { builder.build_responder() }.map_err(lost)?;
    if host {
        say(&mut stream, &mut noise).await?;
        hear(&mut stream, &mut noise).await?;
    } else {
        hear(&mut stream, &mut noise).await?;
        say(&mut stream, &mut noise).await?;
    }
    Ok((stream, noise.into_stateless_transport_mode().map_err(lost)?))
}

async fn say(stream: &mut (impl AsyncWrite + Unpin), noise: &mut HandshakeState) -> Result<(), Fault> {
    let mut out = [0; 2 + HANDSHAKE_LEN];
    out[..2].copy_from_slice(&(HANDSHAKE_LEN as u16).to_be_bytes());
    noise.write_message(&[], &mut out[2..]).map_err(lost)?;
    stream.write_all(&out).await.map_err(|_| Fault::Refused)?;
    stream.flush().await.map_err(|_| Fault::Refused)
}

async fn hear(stream: &mut (impl AsyncRead + Unpin), noise: &mut HandshakeState) -> Result<(), Fault> {
    let mut len = [0; 2];
    let mut message = [0; HANDSHAKE_LEN];
    stream.read_exact(&mut len).await.map_err(|_| Fault::Refused)?;
    if usize::from(u16::from_be_bytes(len)) != HANDSHAKE_LEN {
        return Err(Fault::Refused);
    }
    stream.read_exact(&mut message).await.map_err(|_| Fault::Refused)?;
    noise.read_message(&message, &mut []).map(|_| ()).map_err(|_| Fault::Refused)
}

fn open<S>(stream: S, noise: StatelessTransportState, folder: Folder) -> (Sender, Receiver)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (read, write) = tokio::io::split(stream);
    let noise = Arc::new(noise);
    let (messages, messages_out) = mpsc::channel(64);
    let (files, files_out) = mpsc::channel(1);
    let (heard, heard_by) = watch::channel(Instant::now());
    let end = CancellationToken::new();
    let writer = Writer { write, noise: noise.clone(), nonce: 0 };
    tokio::spawn({
        let end = end.clone();
        async move {
            tokio::select! {
                biased;
                () = end.cancelled() => {}
                r = writer.run(messages_out, files_out) => if r.is_err() { end.cancel() },
            }
        }
    });
    let receiver = Receiver {
        read: Box::new(read),
        noise,
        nonce: 0,
        sealed: Vec::new(),
        open: Vec::new(),
        heard,
        file: None,
        folder,
        pong: messages.downgrade(),
        _end: end.clone().drop_guard(),
        end,
    };
    (Sender { messages, files, heard: heard_by }, receiver)
}

struct Writer<W> {
    write: W,
    noise: Arc<StatelessTransportState>,
    nonce: u64,
}

struct Sending {
    file: File,
    left: u64,
    sent: Sent,
}

impl<W: AsyncWrite + Unpin> Writer<W> {
    async fn run(
        mut self,
        mut messages: mpsc::Receiver<Queued>,
        mut files: mpsc::Receiver<(HashedFile, Sent)>,
    ) -> io::Result<()> {
        let mut now: Option<Sending> = None;
        let (mut more_messages, mut more_files) = (true, true);
        while more_messages || more_files || now.is_some() {
            tokio::select! {
                biased;
                next = messages.recv(), if more_messages => match next {
                    Some((json, sent)) => {
                        self.frame(MESSAGE, &json).await?;
                        sent.map(|s| s.send(()));
                    }
                    None => more_messages = false,
                },
                next = files.recv(), if more_files && now.is_none() => match next {
                    Some((file, sent)) => now = self.announce(file, sent).await?,
                    None => more_files = false,
                },
                () = std::future::ready(()), if now.is_some() => {
                    if let Some(sending) = now.take() {
                        now = self.piece(sending).await?;
                    }
                }
                () = tokio::time::sleep(PING_AFTER) => self.frame(MESSAGE, &serde_json::to_vec(&Message::Ping)?).await?,
            }
        }
        self.write.shutdown().await
    }

    async fn announce(&mut self, from: HashedFile, sent: Sent) -> io::Result<Option<Sending>> {
        let HashedFile { mut file, sha256, size, start } = from;
        file.seek(SeekFrom::Start(start))?;
        self.frame(MESSAGE, &serde_json::to_vec(&Message::File { sha256, size })?).await?;
        Ok(Sending { file, left: size, sent }.unless_done())
    }

    async fn piece(&mut self, mut sending: Sending) -> io::Result<Option<Sending>> {
        let mut piece = vec![0; sending.left.min(PIECE_SENT as u64) as usize];
        sending.file.read_exact(&mut piece)?;
        self.frame(PIECE, &piece).await?;
        sending.left -= piece.len() as u64;
        Ok(sending.unless_done())
    }

    async fn frame(&mut self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut plain = Vec::with_capacity(5 + payload.len());
        plain.extend_from_slice(&(payload.len() as u32 + 1).to_be_bytes());
        plain.push(kind);
        plain.extend_from_slice(payload);
        let mut sealed = vec![0; 2 + SEALED_MAX];
        for part in plain.chunks(SEALED_MAX - SEAL) {
            let len = self.noise.write_message(self.nonce, part, &mut sealed[2..]).map_err(io::Error::other)?;
            self.nonce += 1;
            sealed[..2].copy_from_slice(&(len as u16).to_be_bytes());
            self.write(&sealed[..2 + len]).await?;
        }
        timeout(SILENCE, self.write.flush()).await?
    }

    async fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match timeout(SILENCE, self.write.write(bytes)).await?? {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n => bytes = &bytes[n..],
            }
        }
        Ok(())
    }
}

impl Sending {
    fn unless_done(self) -> Option<Self> {
        if self.left > 0 {
            return Some(self);
        }
        let _ = self.sent.send(());
        None
    }
}

impl Receiver {
    /// Safe to drop and call again, as in `select!`. It has to be waited on all the time: it answers pings and finds
    /// out that the other side is gone.
    pub async fn recv(&mut self) -> Result<Incoming, Fault> {
        loop {
            while let Some((kind, payload)) = self.frame()? {
                if let Some(incoming) = self.take(kind, &payload)? {
                    return Ok(incoming);
                }
            }
            if !self.unseal()? {
                self.fill().await?;
            }
        }
    }

    async fn first(&mut self) -> Result<(), Fault> {
        while !self.unseal()? {
            self.fill().await?;
        }
        Ok(())
    }

    /// Files that are announced after this go there.
    pub fn files_into(&mut self, path: FullPath) {
        self.folder.path = path;
    }

    async fn fill(&mut self) -> Result<(), Fault> {
        self.sealed.reserve(SEALED_MAX);
        let until = *self.heard.borrow() + SILENCE;
        let read = tokio::select! {
            biased;
            r = timeout_at(until, self.read.read_buf(&mut self.sealed)) => r,
            () = self.end.cancelled() => return Err(closed()),
        };
        match read {
            Ok(Ok(0)) => Err(lost("ended by the other side")),
            Ok(Ok(_)) => {
                self.heard.send_replace(Instant::now());
                Ok(())
            }
            Ok(Err(e)) => Err(lost(e)),
            Err(_) => Err(lost("nothing heard for 30 s")),
        }
    }

    /// Opens the next sealed message when all of it is here.
    fn unseal(&mut self) -> Result<bool, Fault> {
        let Some(len) = self.sealed.first_chunk().map(|b| usize::from(u16::from_be_bytes(*b))) else {
            return Ok(false);
        };
        let Some(sealed) = self.sealed.get(2..2 + len) else { return Ok(false) };
        let start = self.open.len();
        self.open.resize(start + len, 0);
        let opened = self
            .noise
            .read_message(self.nonce, sealed, &mut self.open[start..])
            .map_err(|_| Fault::Broken("bytes that were changed on the way"))?;
        self.nonce += 1;
        self.open.truncate(start + opened);
        self.sealed.drain(..2 + len);
        Ok(true)
    }

    fn frame(&mut self) -> Result<Option<(u8, Vec<u8>)>, Fault> {
        let Some(len) = self.open.first_chunk().map(|b| u32::from_be_bytes(*b) as usize) else { return Ok(None) };
        if len == 0 || len > PAYLOAD_MAX + 1 {
            return Err(Fault::Broken("a frame of a wrong length"));
        }
        let Some(frame) = self.open.get(4..4 + len) else { return Ok(None) };
        let (kind, payload) = (frame[0], frame[1..].to_vec());
        self.open.drain(..4 + len);
        Ok(Some((kind, payload)))
    }

    fn take(&mut self, kind: u8, payload: &[u8]) -> Result<Option<Incoming>, Fault> {
        match kind {
            MESSAGE => {
                match serde_json::from_slice(payload).map_err(|_| Fault::Broken("a message that is not known"))? {
                    Message::Ping => {
                        if let Some(pong) = self.pong.upgrade() {
                            let _ = pong.try_send((encoded(&Message::Pong)?, None));
                        }
                        Ok(None)
                    }
                    Message::Pong => Ok(None),
                    Message::File { sha256, size } => self.announced(sha256, size),
                    message => Ok(Some(Incoming::Message(message))),
                }
            }
            PIECE => self.piece(payload),
            _ => Err(Fault::Broken("a frame of a kind that is not known")),
        }
    }

    fn announced(&mut self, sha256: String, size: u64) -> Result<Option<Incoming>, Fault> {
        if self.file.is_some() {
            return Err(Fault::Broken("a file inside another"));
        }
        if size > self.folder.max_file {
            return Err(Fault::Broken("a file that is too large"));
        }
        self.file = Some(FileIn { sha256, size, left: size, hash: Sha256::new(), file: self.folder.create() });
        self.whole()
    }

    fn piece(&mut self, piece: &[u8]) -> Result<Option<Incoming>, Fault> {
        let file = self.file.as_mut().ok_or(Fault::Broken("a piece of no file"))?;
        if piece.is_empty() || piece.len() as u64 > file.left {
            return Err(Fault::Broken("a piece of a wrong length"));
        }
        file.left -= piece.len() as u64;
        file.hash.update(piece);
        if let Ok(to) = &mut file.file
            && let Err(e) = to.write_all(piece)
        {
            file.file = Err(e);
        }
        self.whole()
    }

    fn whole(&mut self) -> Result<Option<Incoming>, Fault> {
        let Some(FileIn { sha256, size, hash, file, .. }) = self.file.take_if(|f| f.left == 0) else {
            return Ok(None);
        };
        if hex(&hash.finalize()) != sha256 {
            return Err(Fault::Broken("a file that is not the one it announced"));
        }
        Ok(Some(match file {
            Ok(file) => Incoming::File(Received { sha256, size, file }),
            Err(error) => Incoming::Failed { sha256, error },
        }))
    }
}

#[cfg(test)]
mod tests;
