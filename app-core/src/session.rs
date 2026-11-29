//! Session on the VPS (spec 3.2, 4, 5): create it, keep the WebSocket as `app`.
use crate::protocol::{Incoming, Outgoing};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::time::Duration;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Created {
    pub id: String,
    pub host_key: String,
    pub publish_token: String,
}

#[derive(Debug, PartialEq)]
pub enum CreateError {
    InvalidInvite,
    /// Session limit or too many attempts: the server's message, shown as is.
    Refused(String),
    Network(String),
}

#[derive(Deserialize)]
struct ErrorBody {
    message: Option<String>,
}

/// What the app puts the fields into (a URL, the Direct-mode MediaMTX YAML) never needs more: live-control
/// makes 10-character base32 ids and 43-character base64url keys.
pub fn well_formed(created: &Created) -> bool {
    [&created.id, &created.host_key, &created.publish_token]
        .iter()
        .all(|f| (1..=64).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
}

pub async fn create(client: &reqwest::Client, base: &str, invite: &str, version: &str) -> Result<Created, CreateError> {
    let response = client
        .post(format!("{base}/api/sessions"))
        // The server refuses apps below its minimum (auto-update spec 6). The caller passes its own
        // crate's version: this file lives in app-core, whose CARGO_PKG_VERSION is not the app's.
        .json(&serde_json::json!({ "invite": invite, "version": version }))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| CreateError::Network(e.to_string()))?;
    match response.status().as_u16() {
        201 => {
            let created = response.json::<Created>().await.map_err(|e| CreateError::Network(e.to_string()))?;
            if well_formed(&created) { Ok(created) } else { Err(CreateError::Refused("The server sent an invalid session.".into())) }
        }
        401 => Err(CreateError::InvalidInvite),
        429 | 503 => {
            let message = response.json::<ErrorBody>().await.ok().and_then(|b| b.message);
            Err(CreateError::Refused(message.unwrap_or_else(|| "The server refused the stream.".into())))
        }
        status => Err(CreateError::Network(format!("HTTP {status}"))),
    }
}

/// 1, 2, 4, 8, 16, then 30 s (spec 5).
pub fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64.checked_shl(attempt).unwrap_or(u64::MAX).min(30))
}

/// (viewer link, host link with the key in the fragment).
pub fn links(base: &str, created: &Created) -> (String, String) {
    (format!("{base}/{}", created.id), format!("{base}/{}#{}", created.id, created.host_key))
}

fn ws_url(base: &str) -> String {
    if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    }
}

type Stream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub struct Connection {
    ws: Stream,
    last_activity: Instant,
}

#[derive(Debug)]
pub enum ConnectError {
    Closed(Option<u16>),
    Network(String),
}

/// An `Incoming` is large since the host feeds (`AnnounceState`); one is moved per message, so no box.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum Event {
    Message(Incoming),
    Closed(Option<u16>),
}

/// Connects as `app`: the secret goes in the first message, never in the URL.
pub async fn connect(base: &str, id: &str, token: &str) -> Result<Connection, ConnectError> {
    let url = format!("{}/api/ws/{id}", ws_url(base));
    let (ws, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| ConnectError::Network("timeout".into()))?
        .map_err(|e| ConnectError::Network(e.to_string()))?;
    let mut c = Connection { ws, last_activity: Instant::now() };
    let hello = Outgoing::Hello { role: "app".into(), secret: token.into(), host: true };
    c.send(&hello).await.map_err(ConnectError::Network)?;
    loop {
        match tokio::time::timeout(Duration::from_secs(10), c.next()).await {
            Ok(Event::Message(Incoming::HelloOk)) => return Ok(c),
            Ok(Event::Message(_)) => continue,
            Ok(Event::Closed(code)) => return Err(ConnectError::Closed(code)),
            Err(_) => return Err(ConnectError::Network("no hello_ok".into())),
        }
    }
}

/// A send that stays Pending (a full TCP buffer on a dead path with no RST) would suspend the caller's
/// `select!` with its keepalive, idle check and commands; past this the connection is dropped and redone.
const SEND_TIMEOUT: Duration = Duration::from_secs(15);

impl Connection {
    pub async fn send(&mut self, message: &Outgoing) -> Result<(), String> {
        let text = serde_json::to_string(message).expect("messages serialize");
        self.send_frame(Message::text(text)).await
    }

    /// Keepalive: the server answers with a pong, which `next` counts as activity.
    pub async fn ping(&mut self) -> Result<(), String> {
        self.send_frame(Message::Ping(Vec::new().into())).await
    }

    async fn send_frame(&mut self, frame: Message) -> Result<(), String> {
        match tokio::time::timeout(SEND_TIMEOUT, self.ws.send(frame)).await {
            Ok(sent) => sent.map_err(|e| e.to_string()),
            Err(_) => Err("send timeout".into()),
        }
    }

    /// Time since anything (message, ping, pong) last arrived.
    pub fn idle_for(&self) -> Duration {
        self.last_activity.elapsed()
    }

    pub async fn next(&mut self) -> Event {
        loop {
            let frame = self.ws.next().await;
            if matches!(frame, Some(Ok(_))) {
                self.last_activity = Instant::now();
            }
            match frame {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(m) = serde_json::from_str::<Incoming>(t.as_str()) {
                        return Event::Message(m);
                    }
                }
                Some(Ok(Message::Close(frame))) => return Event::Closed(frame.map(|f| u16::from(f.code))),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Event::Closed(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_well_formed_session_fields_pass() {
        let ok = Created { id: "abcdefghij".into(), host_key: "A-b_9".repeat(8), publish_token: "x".repeat(64) };
        assert!(well_formed(&ok));
        for bad in ["", "a\"b", "a\nrunOnInit: x", "a b", "a/b", "a#b", "é", &"x".repeat(65)] {
            assert!(!well_formed(&Created { id: bad.into(), ..ok.clone() }), "id {bad:?}");
            assert!(!well_formed(&Created { host_key: bad.into(), ..ok.clone() }), "host_key {bad:?}");
            assert!(!well_formed(&Created { publish_token: bad.into(), ..ok.clone() }), "publish_token {bad:?}");
        }
    }

    /// A peer that completes the handshake and never reads (a dead path with no RST): `send` gives up
    /// instead of holding its caller's `select!` for as long as the kernel's buffer stays full.
    #[tokio::test(start_paused = true)]
    async fn send_gives_up_when_the_peer_never_reads() {
        use crate::protocol::Source;
        let listener = tokio::net::TcpListener::bind("localhost:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            std::future::pending::<()>().await;
        });
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://localhost:{port}")).await.unwrap();
        let mut c = Connection { ws, last_activity: Instant::now() };
        let big = Outgoing::Thumbnail { source: Source::Monitor { index: 0 }, jpeg: Some("x".repeat(262_144)), minimized: None };
        let started = tokio::time::Instant::now();
        let mut failed = None;
        for _ in 0..10_000 {
            if let Err(e) = c.send(&big).await {
                failed = Some(e);
                break;
            }
        }
        let e = failed.expect("a full send buffer must end in Err");
        assert!(e.contains("timeout"), "{e}");
        assert!(started.elapsed() >= SEND_TIMEOUT, "gave up after {:?}", started.elapsed());
        server.abort();
    }
}
