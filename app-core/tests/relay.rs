//! Spec 8, `tls_relay`: expected certificate passes bytes both ways; another certificate with the
//! same name is refused before any FFmpeg byte reaches the server; one connection only; the
//! VPS dropping closes the FFmpeg side.

use screen_share_core::tls_relay::{RelayError, RelayMeter, Side, Timeouts, embedded, start, start_metered, start_with};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

fn certificate() -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let c = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    (c.cert.der().clone(), PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(c.key_pair.serialize_der())))
}

enum Server {
    Echo,
    /// Reads `n` bytes, then drops the connection.
    DropAfter(usize),
    /// Completes the handshake and reads, but never answers.
    Silent,
    /// Reads 1 KiB every 50 ms (~20 KB/s): an upload that can't keep up.
    Slow,
    /// Completes the handshake and never reads again: the upload is stalled.
    Stalled,
}

/// TLS server on localhost. Counts application bytes received.
async fn server(cert: CertificateDer<'static>, key: PrivateKeyDer<'static>, mode: Server) -> (u16, Arc<AtomicUsize>) {
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("localhost:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(AtomicUsize::new(0));
    let counter = received.clone();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let Ok(mut tls) = acceptor.accept(tcp).await else { return };
        let mut buffer = [0u8; 4096];
        if matches!(mode, Server::Stalled) {
            std::future::pending::<()>().await;
        }
        loop {
            let want = if matches!(mode, Server::Slow) { 1024 } else { buffer.len() };
            let n = match tls.read(&mut buffer[..want]).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            let total = counter.fetch_add(n, Ordering::SeqCst) + n;
            match mode {
                Server::Echo => {
                    if tls.write_all(&buffer[..n]).await.is_err() {
                        return;
                    }
                }
                Server::DropAfter(limit) if total >= limit => return,
                Server::Slow => tokio::time::sleep(Duration::from_millis(50)).await,
                Server::DropAfter(_) | Server::Silent | Server::Stalled => {}
            }
        }
    });
    (port, received)
}

#[tokio::test]
async fn expected_certificate_passes_bytes_both_ways() {
    let (cert, key) = certificate();
    let (port, _) = server(cert.clone(), key, Server::Echo).await;
    let (local, task) = start("localhost".into(), port, cert).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    let request = b"OPTIONS rtsp://127.0.0.1/x RTSP/1.0\r\n\r\n";
    ffmpeg.write_all(request).await.unwrap();
    let mut back = vec![0u8; request.len()];
    timeout(Duration::from_secs(5), ffmpeg.read_exact(&mut back)).await.unwrap().unwrap();
    assert_eq!(&back, request);
    drop(ffmpeg);
    assert!(matches!(timeout(Duration::from_secs(5), task).await.unwrap().unwrap(), Ok(Side::Ffmpeg)));
}

#[tokio::test]
async fn other_certificate_with_same_name_is_refused_and_no_byte_arrives() {
    let (expected, _) = certificate();
    let (other, other_key) = certificate(); // same name "localhost", different key
    let (port, received) = server(other, other_key, Server::Echo).await;
    let (local, task) = start("localhost".into(), port, expected).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    ffmpeg.write_all(b"ANNOUNCE rtsp://app:TOKEN@127.0.0.1/x RTSP/1.0\r\n\r\n").await.unwrap();
    let result = timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert!(matches!(result, Err(RelayError::CertificateMismatch)), "{result:?}");
    let mut buffer = [0u8; 16];
    let n = timeout(Duration::from_secs(5), ffmpeg.read(&mut buffer)).await.unwrap().unwrap_or(0);
    assert_eq!(n, 0, "the FFmpeg side is closed");
    assert_eq!(received.load(Ordering::SeqCst), 0, "no FFmpeg byte reached the server");
}

#[tokio::test]
async fn accepts_only_one_connection() {
    let (cert, key) = certificate();
    let (port, _) = server(cert.clone(), key, Server::Echo).await;
    let (local, _task) = start("localhost".into(), port, cert).await.unwrap();
    let _first = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(TcpStream::connect(("127.0.0.1", local)).await.is_err(), "the listener is gone after the first");
}

#[tokio::test]
async fn vps_dropping_closes_the_ffmpeg_side() {
    let (cert, key) = certificate();
    let (port, _) = server(cert.clone(), key, Server::DropAfter(4)).await;
    let (local, task) = start("localhost".into(), port, cert).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    ffmpeg.write_all(b"data").await.unwrap();
    let mut buffer = [0u8; 16];
    let n = timeout(Duration::from_secs(5), ffmpeg.read(&mut buffer)).await.expect("FFmpeg side closed in time").unwrap_or(0);
    assert_eq!(n, 0);
    let result = timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    // A clean close or a reset without close_notify: both mean the VPS went away.
    assert!(matches!(result, Ok(Side::Server) | Err(RelayError::Network(_))), "{result:?}");
}

// live6ix's pinned certificate stayed behind (issue #23): the embedded pin matches no server, so
// the relay refuses any certificate and no byte leaves for a server nobody chose.
#[tokio::test]
async fn embedded_pin_refuses_every_server() {
    let (cert, key) = certificate();
    let (port, received) = server(cert, key, Server::Echo).await;
    let (local, task) = start("localhost".into(), port, embedded()).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    ffmpeg.write_all(b"data").await.unwrap();
    let result = timeout(Duration::from_secs(5), task).await.unwrap().unwrap();
    assert!(matches!(result, Err(RelayError::CertificateMismatch)), "{result:?}");
    assert_eq!(received.load(Ordering::SeqCst), 0, "no FFmpeg byte reached the server");
}

fn short() -> Timeouts {
    Timeouts { connect: Duration::from_millis(500), answer: Duration::from_millis(500), stall: Duration::from_millis(500) }
}

#[tokio::test]
async fn server_that_never_completes_the_handshake_is_network_down() {
    let (cert, _) = certificate();
    let listener = TcpListener::bind("localhost:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _held = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await; // accepts TCP, never speaks TLS
        drop(tcp);
    });
    let (local, task) = start_with("localhost".into(), port, cert, short()).await.unwrap();
    let _ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    let result = timeout(Duration::from_secs(5), task).await.expect("relay gave up in time").unwrap();
    assert!(matches!(result, Err(RelayError::Network(ref e)) if e.kind() == std::io::ErrorKind::TimedOut), "{result:?}");
}

#[tokio::test]
async fn server_that_never_answers_is_network_down() {
    let (cert, key) = certificate();
    let (port, received) = server(cert.clone(), key, Server::Silent).await;
    let (local, task) = start_with("localhost".into(), port, cert, short()).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    ffmpeg.write_all(b"OPTIONS rtsp://127.0.0.1/x RTSP/1.0

").await.unwrap();
    let result = timeout(Duration::from_secs(5), task).await.expect("relay gave up in time").unwrap();
    assert!(matches!(result, Err(RelayError::Network(ref e)) if e.kind() == std::io::ErrorKind::TimedOut), "{result:?}");
    assert!(received.load(Ordering::SeqCst) > 0, "the request did reach the server");
}

/// Writes 16 KiB every 10 ms (~1.6 MB/s, about a 13 Mbit/s live) for `ms`.
async fn paced(ffmpeg: &mut TcpStream, ms: u64) {
    let chunk = vec![7u8; 16 * 1024];
    let end = tokio::time::Instant::now() + Duration::from_millis(ms);
    while tokio::time::Instant::now() < end {
        if ffmpeg.write_all(&chunk).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Share of one second the relay's writes to the server were blocked, after 3 s filled the buffers.
async fn blocked_share(mode: Server) -> f64 {
    let (cert, key) = certificate();
    let (port, _) = server(cert.clone(), key, mode).await;
    let meter = Arc::new(RelayMeter::default());
    let (local, _task) = start_metered("localhost".into(), port, cert, Timeouts::default(), meter.clone()).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    paced(&mut ffmpeg, 3000).await;
    let (before, t) = (meter.sample(), std::time::Instant::now());
    paced(&mut ffmpeg, 1000).await;
    let after = meter.sample();
    // Bytes count when a write completes: against a slow reader, Linux and macOS wake the writer only
    // once half the send buffer drained, so no write may finish inside the 1 s window itself.
    assert!(after.bytes > 0, "bytes are counted");
    after.blocked_ns.saturating_sub(before.blocked_ns) as f64 / t.elapsed().as_nanos() as f64
}

#[tokio::test]
async fn the_meter_tells_a_full_upload_from_one_with_room() {
    let slow = blocked_share(Server::Slow).await;
    assert!(slow > 0.5, "a server reading ~20 KB/s keeps the relay's writes blocked: {slow}");
    let fast = blocked_share(Server::Silent).await;
    assert!(fast < 0.2, "a server reading at once leaves the writes instant: {fast}");
}

#[tokio::test]
async fn a_fully_stalled_upload_reads_as_blocked_though_no_write_completes() {
    let (cert, key) = certificate();
    let (port, _) = server(cert.clone(), key, Server::Stalled).await;
    let meter = Arc::new(RelayMeter::default());
    let (local, _task) = start_metered("localhost".into(), port, cert, Timeouts::default(), meter.clone()).await.unwrap();
    let mut ffmpeg = TcpStream::connect(("127.0.0.1", local)).await.unwrap();
    // The relay's write blocks once the buffers are full, so this stops being read: bound the warm-up.
    let _ = timeout(Duration::from_millis(3500), paced(&mut ffmpeg, 3000)).await;
    let (before, t) = (meter.sample(), std::time::Instant::now());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let after = meter.sample();
    assert_eq!(after.bytes, before.bytes, "no write completes in the window");
    let share = after.blocked_ns.saturating_sub(before.blocked_ns) as f64 / t.elapsed().as_nanos() as f64;
    assert!(share > 0.8, "a write stuck in flight counts as blocked: {share}");
}
