//! QUIC on a socket whose way is open. The receiver's key comes from the code, so a host knows it without a certificate.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::Context as _;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{Connection, Endpoint, EndpointConfig, RecvStream, SendStream, TokioRuntime, TransportConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring, verify_tls13_signature_with_raw_key};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::AlwaysResolvesServerRawPublicKeys;
use rustls::sign::{CertifiedKey, SigningKey};
use rustls::version::TLS13;
use rustls::{ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::UdpSocket;
use tokio::runtime::Handle;
use tokio::time::timeout;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;

const ALPN: &[u8] = b"mimvox/receiver/1";
const LIMIT: Duration = Duration::from_secs(5);
/// For the last message on a slow line: a connection that is closed takes what is not acknowledged with it.
const LINGER: Duration = Duration::from_secs(5);
/// A program that ends without the last packet leaves the other side to wait for 30 s.
const GOODBYE: Duration = Duration::from_secs(1);
static OPEN: LazyLock<TaskTracker> = LazyLock::new(TaskTracker::new);

/// Before a program ends: once the other sides know.
pub async fn left() {
    OPEN.close();
    let _ = timeout(GOODBYE, OPEN.wait()).await;
}
/// Before 32 random bytes, a private Ed25519 key in PKCS #8 (RFC 8410).
const PKCS8: [u8; 16] = [0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 4, 0x22, 4, 0x20];

fn key(seed: &[u8; 32]) -> anyhow::Result<Arc<dyn SigningKey>> {
    let der = PrivateKeyDer::Pkcs8([&PKCS8[..], seed].concat().into());
    Ok(ring::sign::any_eddsa_type(match &der {
        PrivateKeyDer::Pkcs8(der) => der,
        _ => unreachable!("made above"),
    })?)
}

#[derive(Debug)]
struct Known {
    key: SubjectPublicKeyInfoDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Known {
    fn verify_server_cert(
        &self,
        shown: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if shown.as_ref() == self.key.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("another receiver".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("QUIC has no TLS 1.2".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        _: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature_with_raw_key(
            message,
            &self.key,
            signed,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

fn transport() -> Arc<TransportConfig> {
    let mut transport = TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(10)));
    Arc::new(transport)
}

pub(super) async fn connect(socket: UdpSocket, to: SocketAddr, seed: &[u8; 32]) -> anyhow::Result<Stream> {
    let provider = Arc::new(ring::default_provider());
    let key = key(seed)?.public_key().context("no public key")?.into_owned();
    let mut tls = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Known { key, provider }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(transport());
    let endpoint = Endpoint::new(EndpointConfig::default(), None, socket.into_std()?, Arc::new(TokioRuntime))?;
    let connection = timeout(LIMIT, endpoint.connect_with(config, to, "receiver")?).await??;
    let (send, recv) = connection.open_bi().await?;
    Ok(Stream { send: Some(send), recv, connection, endpoint, open: OPEN.token() })
}

pub(super) async fn accept(socket: UdpSocket, from: SocketAddr, seed: &[u8; 32]) -> anyhow::Result<Stream> {
    let key = key(seed)?;
    let public = key.public_key().context("no public key")?.as_ref().to_vec();
    let certified = Arc::new(CertifiedKey::new(vec![CertificateDer::from(public)], key));
    let mut tls = ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_protocol_versions(&[&TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(certified)));
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(transport()).max_incoming(8).incoming_buffer_size_total(1 << 20);
    let endpoint = Endpoint::new(EndpointConfig::default(), Some(config), socket.into_std()?, Arc::new(TokioRuntime))?;
    let greeted = async {
        loop {
            let incoming = endpoint.accept().await.context("closed")?;
            let at = incoming.remote_address();
            if SocketAddr::new(at.ip().to_canonical(), at.port()) != from {
                incoming.ignore();
                continue;
            }
            let connection = incoming.await?;
            let (send, recv) = connection.accept_bi().await?;
            endpoint.set_server_config(None);
            return anyhow::Ok((send, recv, connection));
        }
    };
    let (send, recv, connection) = timeout(LIMIT, greeted).await??;
    Ok(Stream { send: Some(send), recv, connection, endpoint, open: OPEN.token() })
}

pub struct Stream {
    send: Option<SendStream>,
    recv: RecvStream,
    connection: Connection,
    endpoint: Endpoint,
    open: TaskTrackerToken,
}

impl Stream {
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    fn send(&mut self) -> Pin<&mut SendStream> {
        Pin::new(self.send.as_mut().expect("taken only by drop"))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let (Some(mut send), Ok(rt)) = (self.send.take(), Handle::try_current()) else { return };
        let (connection, endpoint, open) = (self.connection.clone(), self.endpoint.clone(), self.open.clone());
        rt.spawn(async move {
            let _ = send.finish();
            let _ = timeout(LINGER, send.stopped()).await;
            connection.close(0u32.into(), b"");
            endpoint.wait_idle().await;
            drop(open);
        });
    }
}

impl AsyncRead for Stream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.recv), cx, buf)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(self.send(), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(self.send(), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(self.send(), cx)
    }
}
