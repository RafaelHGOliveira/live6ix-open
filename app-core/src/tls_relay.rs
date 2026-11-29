//! TLS relay with a pinned certificate (spec 3.1, proven in R6).
//! FFmpeg speaks plain RTSP to 127.0.0.1:<port>; the relay carries the bytes over TLS to the server
//! and accepts only the embedded certificate, byte for byte. No Windows store, no name or
//! expiry check: the pinned DER is the whole identity.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::crypto::{self, CryptoProvider};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, CertificateError, ClientConfig, DigitallySignedStruct, SignatureScheme};

#[derive(Debug)]
struct Pinned {
    cert: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if end_entity.as_ref() == self.cert.as_ref() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure))
        }
    }

    // The handshake signature still proves the server holds the pinned certificate's key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[derive(Debug)]
pub enum RelayError {
    /// The server presented a certificate other than the pinned one. Not worth retrying.
    CertificateMismatch,
    Network(io::Error),
}

impl std::fmt::Display for RelayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelayError::CertificateMismatch => write!(f, "the server presented a different certificate than expected"),
            RelayError::Network(e) => write!(f, "network: {e}"),
        }
    }
}

/// Which side ended the relay first.
#[derive(Debug, PartialEq)]
pub enum Side {
    Ffmpeg,
    Server,
}

/// Pinned in place of live6ix's certificate, which stayed in live6ix: no server presents these
/// bytes, so the relay refuses every server.
const NO_PIN: &[u8] = b"live6ix-local pins no relay certificate";

/// The certificate the server must present, inside the `.exe`: none (`NO_PIN`). Debug builds accept
/// `SCREEN_SHARE_CERT=<pem>` to point at a local MediaMTX; release builds ignore it.
pub fn embedded() -> CertificateDer<'static> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SCREEN_SHARE_CERT") {
        return parse_pem(&std::fs::read(path).expect("SCREEN_SHARE_CERT readable")).expect("SCREEN_SHARE_CERT is PEM");
    }
    CertificateDer::from(NO_PIN)
}

pub fn parse_pem(pem: &[u8]) -> io::Result<CertificateDer<'static>> {
    CertificateDer::from_pem_slice(pem).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

pub fn connector(pinned: CertificateDer<'static>) -> TlsConnector {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { cert: pinned, provider }))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

fn is_mismatch(e: &io::Error) -> bool {
    matches!(
        e.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(_))
    )
}

/// How long the relay waits before calling the network down. Without them a VPS that accepts TCP
/// but never answers (or stops reading) would leave the stream in "Restarting" or "Streaming"
/// forever: FFmpeg's RTSP muxer has no timeout of its own.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// TCP connect plus TLS handshake.
    pub connect: Duration,
    /// From the handshake to the server's first byte (FFmpeg sends OPTIONS right away).
    pub answer: Duration,
    /// A write to either side that does not finish: the other end stopped reading.
    pub stall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts { connect: Duration::from_secs(10), answer: Duration::from_secs(15), stall: Duration::from_secs(15) }
    }
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what.to_string())
}

async fn connect_tls(
    host: &str,
    port: u16,
    pinned: CertificateDer<'static>,
    limit: Duration,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, RelayError> {
    let name = ServerName::try_from(host.to_string()).map_err(|e| RelayError::Network(io::Error::other(e)))?;
    let attempt = async {
        let tcp = TcpStream::connect((host, port)).await.map_err(RelayError::Network)?;
        tcp.set_nodelay(true).map_err(RelayError::Network)?;
        match connector(pinned).connect(name, tcp).await {
            Ok(t) => Ok(t),
            Err(e) if is_mismatch(&e) => Err(RelayError::CertificateMismatch),
            Err(e) => Err(RelayError::Network(e)),
        }
    };
    timeout(limit, attempt).await.map_err(|_| RelayError::Network(timed_out("the server did not complete the TLS handshake")))?
}

/// TLS handshake only, without sending application bytes. Used to check the pin.
pub async fn handshake(host: &str, port: u16, pinned: CertificateDer<'static>) -> Result<(), RelayError> {
    connect_tls(host, port, pinned, Timeouts::default().connect).await.map(|_| ())
}

/// What the relay sent toward the VPS (live-diagnostics spec 3.1): bytes, and the time its writes
/// spent blocked. With room in the socket's send buffer a write returns at once, so the time grows
/// only while the network can't take the bytes: a full upload, not a slow encoder. A write still
/// in flight counts up to the moment of the sample, so a fully stalled upload reads as blocked too.
#[derive(Debug)]
pub struct RelayMeter {
    epoch: Instant,
    bytes: AtomicU64,
    blocked_ns: AtomicU64,
    /// Nanoseconds since `epoch` plus one when the write in flight began; 0 when none is.
    writing_since: AtomicU64,
}

impl Default for RelayMeter {
    fn default() -> Self {
        RelayMeter { epoch: Instant::now(), bytes: AtomicU64::new(0), blocked_ns: AtomicU64::new(0), writing_since: AtomicU64::new(0) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RelaySample {
    pub bytes: u64,
    pub blocked_ns: u64,
}

impl RelayMeter {
    pub fn sample(&self) -> RelaySample {
        let since = self.writing_since.load(Ordering::Acquire);
        let now = self.epoch.elapsed().as_nanos() as u64;
        // `writing_since` is read first: a write that ends between the loads adds its time to
        // `blocked_ns` and the in-flight part is then counted twice at worst, never lost.
        let in_flight = if since == 0 { 0 } else { now.saturating_sub(since - 1) };
        RelaySample { bytes: self.bytes.load(Ordering::Relaxed), blocked_ns: self.blocked_ns.load(Ordering::Relaxed) + in_flight }
    }

    fn begin(&self) {
        self.writing_since.store(self.epoch.elapsed().as_nanos() as u64 + 1, Ordering::Release);
    }

    /// Ends the write in flight, whatever its outcome, and counts its whole duration.
    fn end(&self, began: Instant, bytes: u64) {
        self.blocked_ns.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.writing_since.store(0, Ordering::Release);
    }
}

/// Copies until end of stream. `first` limits the wait for the first byte; every write must finish
/// within `stall`. `meter`: only the FFmpeg → VPS direction counts.
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(mut from: R, mut to: W, first: Option<Duration>, stall: Duration, meter: Option<&RelayMeter>) -> io::Result<()> {
    let mut buffer = vec![0u8; 16 * 1024];
    let mut first = first;
    loop {
        let n = match first.take() {
            Some(limit) => timeout(limit, from.read(&mut buffer)).await.map_err(|_| timed_out("the server did not answer"))??,
            None => from.read(&mut buffer).await?,
        };
        if n == 0 {
            return Ok(());
        }
        let began = Instant::now();
        if let Some(m) = meter {
            m.begin();
        }
        let write = async {
            to.write_all(&buffer[..n]).await?;
            to.flush().await
        };
        let done = timeout(stall, write).await;
        if let Some(m) = meter {
            m.end(began, if matches!(done, Ok(Ok(()))) { n as u64 } else { 0 });
        }
        done.map_err(|_| timed_out("the other side stopped reading"))??;
    }
}

/// Listens on 127.0.0.1 at a free port and serves **one** connection: the child FFmpeg.
/// Returns the port and the task, which ends when either side closes.
/// FFmpeg bytes are read only after the handshake with the pinned certificate succeeds.
pub async fn start(host: String, port: u16, pinned: CertificateDer<'static>) -> io::Result<(u16, JoinHandle<Result<Side, RelayError>>)> {
    start_with(host, port, pinned, Timeouts::default()).await
}

pub async fn start_with(
    host: String,
    port: u16,
    pinned: CertificateDer<'static>,
    limits: Timeouts,
) -> io::Result<(u16, JoinHandle<Result<Side, RelayError>>)> {
    start_metered(host, port, pinned, limits, Arc::default()).await
}

/// `start_with`, counting what goes to the VPS in `meter` (live-diagnostics spec 3.1).
pub async fn start_metered(
    host: String,
    port: u16,
    pinned: CertificateDer<'static>,
    limits: Timeouts,
    meter: Arc<RelayMeter>,
) -> io::Result<(u16, JoinHandle<Result<Side, RelayError>>)> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let local = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        let (mut ffmpeg, _) = listener.accept().await.map_err(RelayError::Network)?;
        drop(listener); // one connection only
        ffmpeg.set_nodelay(true).map_err(RelayError::Network)?;
        let tls = connect_tls(&host, port, pinned, limits.connect).await?;
        // Whichever side ends first ends both: the VPS dropping closes FFmpeg's side, so it exits.
        let (ffmpeg_read, ffmpeg_write) = ffmpeg.split();
        let (tls_read, tls_write) = tokio::io::split(tls);
        tokio::select! {
            r = pump(ffmpeg_read, tls_write, None, limits.stall, Some(&meter)) => r.map(|_| Side::Ffmpeg).map_err(RelayError::Network),
            r = pump(tls_read, ffmpeg_write, Some(limits.answer), limits.stall, None) => r.map(|_| Side::Server).map_err(RelayError::Network),
        }
    });
    Ok((local, task))
}
