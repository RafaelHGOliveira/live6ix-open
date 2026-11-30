//! The App's network listener (spec "The App's HTTP server", issue #27): on every interface, IPv4
//! and IPv6 (the IPv6 path, issue #32), it serves the Viewers the Viewer page, WHEP (proxied to
//! MediaMTX on loopback) and the Viewer socket.
//!
//! The link is `http://<address>:<port>/<secret>`. The Link secret is 26 characters of `[a-z2-7]`
//! (130 bits from the OS's CSPRNG), new for each Live, compared in constant time. Every route sits
//! under it: the page at `/<secret>`, its files at `/<secret>/static/`, WHEP at `/<secret>/direct`
//! and the socket at `/api/ws/<secret>` (where page.js opens it). A request without it, or with a
//! wrong one, gets an empty 404, the same as a path that doesn't exist.
use crate::control::{Command, Event};
use crate::direct::{self, Reader};
use crate::local::{base32, close, file, not_found, same_secret, FILES};
use crate::protocol::{self, StreamState};
use crate::reports::Report;
use crate::room::{self, Declared};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The port the listener asks for first; taken, any free one (a new Live is a new link anyway).
pub const PORT: u16 = 8190;
/// 26 × 5 = 130 bits: the spec's 128 and a little more.
const SECRET_CHARS: usize = 26;
/// The first message must come within this (LIMITS.md, `hello`).
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// One message (LIMITS.md): above it the socket closes with 1009.
const MAX_MESSAGE: usize = 1 << 20;
/// A WHEP offer (LIMITS.md): more is 413.
const MAX_SDP: usize = 65_536;
/// Viewer sockets at once (LIMITS.md, `maxViewerSockets`): one more closes with `FULL`.
const MAX_SOCKETS: usize = 20;
/// No viewer `hello` in time, or another message first.
const NO_HELLO: u16 = 4400;
const FULL: u16 = 4429;
/// How long `end` waits for the Viewers to get their `ended`.
const END_WAIT: Duration = Duration::from_secs(1);

/// The running listener. Dropping it stops serving; `end` tells the Viewers first.
pub struct Network {
    addr: SocketAddr,
    shared: Arc<Shared>,
    server: JoinHandle<()>,
    /// The same routes on IPv6, when the PC has it.
    server6: Option<JoinHandle<()>>,
    forward: JoinHandle<()>,
}

struct Shared {
    secret: String,
    commands: mpsc::UnboundedSender<Command>,
    hub: Mutex<Hub>,
}

struct Hub {
    next: u64,
    sockets: Vec<Socket>,
    /// The Viewers' `state` (`viewer_state`), as last sent.
    state: String,
    /// Where WHEP goes now; none while no MediaMTX runs.
    reader: Option<Reader>,
    /// What the session was last told (`Command::Room`).
    room: Vec<Declared>,
}

struct Socket {
    id: u64,
    out: mpsc::UnboundedSender<Out>,
    declared: Option<Declared>,
}

enum Out {
    Text(String),
    /// The Live ends: `ended`, then the socket closes.
    End,
}

impl Network {
    /// Binds every IPv4 interface on `port` (taken: any free port; 0: any), and every IPv6 one on
    /// the same port when it can, and serves until dropped or `end`ed. The session's `events` give the Viewers their `state` and WHEP its MediaMTX;
    /// the Viewers' declarations go to the session as `Command::Room`.
    pub async fn start(port: u16, events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>) -> std::io::Result<Network> {
        let listener = match tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
            Err(_) if port != 0 => tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
            bound => bound?,
        };
        let addr = listener.local_addr()?;
        let hub = Hub { next: 0, sockets: Vec::new(), state: waiting(), reader: None, room: Vec::new() };
        let shared = Arc::new(Shared { secret: base32(SECRET_CHARS), commands, hub: Mutex::new(hub) });
        let app = Router::new()
            .route("/{secret}", get(viewer_page))
            .route("/{secret}/static/{file}", get(static_file))
            .route("/{secret}/direct", post(offer).layer(DefaultBodyLimit::max(MAX_SDP)))
            .route("/{secret}/direct/{session}", delete(hang_up))
            .route("/api/ws/{secret}", get(socket))
            .method_not_allowed_fallback(|| async { not_found() })
            .with_state(shared.clone());
        let server6 = ipv6_listener(addr.port()).map(|listener| {
            let app = app.clone();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            })
        });
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let forward = tokio::spawn(forward(events, shared.clone()));
        Ok(Network { addr, shared, server, server6, forward })
    }

    /// Whether it serves on IPv6 too.
    pub fn on_ipv6(&self) -> bool {
        self.server6.is_some()
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// This Live's Link secret, for the links the Reach module builds.
    pub fn secret(&self) -> &str {
        &self.shared.secret
    }

    /// The link on `ip`.
    pub fn link_on(&self, ip: IpAddr) -> String {
        let host = SocketAddr::new(ip, self.port());
        format!("http://{host}/{}", self.shared.secret)
    }

    /// The LAN link: this PC's address on the network its default route goes through.
    pub fn link(&self) -> String {
        self.link_on(IpAddr::V4(lan_ip()))
    }

    /// End stream: every Viewer gets `ended` (the App closed) and its socket closes, within `END_WAIT`.
    pub async fn end(self) {
        for socket in &self.shared.hub.lock().unwrap().sockets {
            let _ = socket.out.send(Out::End);
        }
        let deadline = tokio::time::Instant::now() + END_WAIT;
        while !self.shared.hub.lock().unwrap().sockets.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.server.abort();
        if let Some(server6) = &self.server6 {
            server6.abort();
        }
        self.forward.abort();
    }
}

/// Every IPv6 interface on `port`, beside IPv4's: a socket of its own, IPv6 only (Linux would
/// otherwise take IPv4's port on it too). None where the PC has no IPv6 or the port is taken.
fn ipv6_listener(port: u16) -> Option<tokio::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).ok()?;
    socket.set_only_v6(true).ok()?;
    // As std's bind does on Unix; on Windows the option would let another program take the port.
    #[cfg(unix)]
    socket.set_reuse_address(true).ok()?;
    socket.set_nonblocking(true).ok()?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into()).ok()?;
    socket.listen(1024).ok()?;
    tokio::net::TcpListener::from_std(socket.into()).ok()
}

/// The address the OS routes an outside address from (no packet is sent); loopback with no route.
pub fn lan_ip() -> Ipv4Addr {
    let routed = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|udp| {
        udp.connect("192.0.2.1:9")?;
        udp.local_addr()
    });
    match routed {
        Ok(SocketAddr::V4(addr)) if !addr.ip().is_unspecified() => *addr.ip(),
        _ => Ipv4Addr::LOCALHOST,
    }
}

fn waiting() -> String {
    r#"{"type":"state","state":"waiting"}"#.into()
}

/// The `state` a Viewer gets (state-viewer.json, live-control's `viewerState`): `streaming` with
/// the codec on air, `restarting` while it starts or Restarts (the page drops its WHEP and connects
/// again on the next `streaming`), `waiting` otherwise (stopped, Replay only, an error).
fn viewer_state(state: &protocol::State) -> String {
    match (state.state, state.codec) {
        (StreamState::Streaming, Some(codec)) => serde_json::json!({ "type": "state", "state": "streaming", "codec": codec }).to_string(),
        (StreamState::Streaming | StreamState::Restarting, _) => r#"{"type":"state","state":"restarting"}"#.into(),
        _ => waiting(),
    }
}

fn viewer_hello(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|m| m["type"] == "hello" && m["role"] == "viewer")
}

async fn forward(mut events: mpsc::UnboundedReceiver<Event>, shared: Arc<Shared>) {
    while let Some(event) = events.recv().await {
        let mut hub = shared.hub.lock().unwrap();
        match event {
            Event::State(state) => {
                let text = viewer_state(&state);
                if text != hub.state {
                    for socket in &hub.sockets {
                        let _ = socket.out.send(Out::Text(text.clone()));
                    }
                    hub.state = text;
                }
            }
            Event::Reader(reader) => hub.reader = reader,
            _ => {}
        }
    }
}

impl Shared {
    fn ours(&self, secret: &str) -> bool {
        same_secret(secret, &self.secret)
    }

    /// A Viewer joins: `hello_ok`, the `state` and the `count`. None when the Live is full.
    fn join(&self, out: mpsc::UnboundedSender<Out>) -> Option<u64> {
        let mut hub = self.hub.lock().unwrap();
        if hub.sockets.len() >= MAX_SOCKETS {
            return None;
        }
        for text in [r#"{"type":"hello_ok"}"#.to_string(), hub.state.clone(), room::viewer_count(&hub.room, None)] {
            let _ = out.send(Out::Text(text));
        }
        hub.next += 1;
        let id = hub.next;
        hub.sockets.push(Socket { id, out, declared: None });
        Some(id)
    }

    fn leave(&self, id: u64) {
        let mut hub = self.hub.lock().unwrap();
        hub.sockets.retain(|socket| socket.id != id);
        self.changed(&mut hub);
    }

    /// A Viewer's message: its `capabilities`, or its `playback` report while it declares
    /// `watching` (issue #29); anything else is ignored (chat: #28).
    fn take(&self, id: u64, text: &str) {
        let mut hub = self.hub.lock().unwrap();
        if let Some(report) = Report::parse(text) {
            let watching = hub.sockets.iter().any(|socket| socket.id == id && socket.declared.as_ref().is_some_and(|d| d.watching));
            if watching {
                let _ = self.commands.send(Command::Report { socket: id, report });
            }
            return;
        }
        let Some(declared) = Declared::parse(text, &format!("c{id}")) else { return };
        if let Some(socket) = hub.sockets.iter_mut().find(|socket| socket.id == id) {
            socket.declared = Some(declared);
        }
        self.changed(&mut hub);
    }

    /// When what the Viewers declare changed: the session hears it, every Viewer gets its `count`.
    fn changed(&self, hub: &mut Hub) {
        let room: Vec<Declared> = hub.sockets.iter().filter_map(|socket| socket.declared.clone()).collect();
        if room == hub.room {
            return;
        }
        let _ = self.commands.send(Command::Room(room.clone()));
        hub.room = room;
        for socket in &hub.sockets {
            let tab = socket.declared.as_ref().map(|d| d.tab.as_str());
            let _ = socket.out.send(Out::Text(room::viewer_count(&hub.room, tab)));
        }
    }
}

async fn viewer_page(State(shared): State<Arc<Shared>>, Path(secret): Path<String>) -> Response {
    let Some((_, bytes)) = FILES.iter().find(|(name, _)| *name == "index.html").filter(|_| shared.ours(&secret)) else { return not_found() };
    // The page's files under the secret too: page.js imports the rest relative to itself.
    let html = String::from_utf8_lossy(bytes).replace("\"/static/", &format!("\"/{}/static/", shared.secret));
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_FRAME_OPTIONS, "DENY"),
        // The secret is in the path: no other site ever sees it.
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    (headers, html).into_response()
}

async fn static_file(State(shared): State<Arc<Shared>>, Path((secret, name)): Path<(String, String)>) -> Response {
    if !shared.ours(&secret) {
        return not_found();
    }
    file(&name, &[(header::REFERRER_POLICY, "no-referrer")])
}

/// A Viewer's WHEP offer, to MediaMTX's WHEP on loopback with its read secret; the answer comes back
/// with a `Location` under the Link secret. No MediaMTX running: 404, as a path not ready.
async fn offer(State(shared): State<Arc<Shared>>, Path(secret): Path<String>, body: Bytes) -> Response {
    let reader = shared.hub.lock().unwrap().reader.clone();
    let Some(reader) = reader.filter(|_| shared.ours(&secret)) else { return not_found() };
    let Ok(sdp) = String::from_utf8(body.to_vec()) else { return StatusCode::BAD_REQUEST.into_response() };
    let answer = reader.endpoint.offer(&reader.path, sdp).await;
    match (answer.sdp, answer.session) {
        (Some(sdp), Some(session)) if answer.status == 201 => {
            let headers = [(header::CONTENT_TYPE, "application/sdp".to_string()), (header::LOCATION, format!("/{}/direct/{session}", shared.secret))];
            (StatusCode::CREATED, headers, sdp).into_response()
        }
        _ => StatusCode::from_u16(answer.status).ok().filter(|s| s.is_client_error() || s.is_server_error()).unwrap_or(StatusCode::BAD_GATEWAY).into_response(),
    }
}

/// A Viewer leaving: its WHEP session ends in MediaMTX.
async fn hang_up(State(shared): State<Arc<Shared>>, Path((secret, session)): Path<(String, String)>) -> Response {
    let reader = shared.hub.lock().unwrap().reader.clone();
    let Some(reader) = reader.filter(|_| shared.ours(&secret) && direct::valid_session(&session)) else { return not_found() };
    reader.endpoint.delete(&reader.path, &session).await;
    StatusCode::OK.into_response()
}

async fn socket(State(shared): State<Arc<Shared>>, Path(secret): Path<String>, upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Response {
    let (true, Ok(upgrade)) = (shared.ours(&secret), upgrade) else { return not_found() };
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |ws| run_viewer(ws, shared))
}

/// One Viewer's socket, from its `hello` until either side closes or the Live ends.
async fn run_viewer(mut ws: WebSocket, shared: Arc<Shared>) {
    let hello = tokio::time::timeout(HELLO_WAIT, ws.recv()).await;
    if !matches!(&hello, Ok(Some(Ok(Message::Text(t)))) if viewer_hello(t)) {
        close(&mut ws, NO_HELLO).await;
        return;
    }
    let (out_tx, mut out) = mpsc::unbounded_channel();
    let Some(id) = shared.join(out_tx) else {
        close(&mut ws, FULL).await;
        return;
    };
    let (mut sink, mut stream) = ws.split();
    loop {
        tokio::select! {
            next = out.recv() => match next {
                Some(Out::Text(text)) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Some(Out::End) | None => {
                    let _ = sink.send(Message::Text(r#"{"type":"ended","reason":"app_closed"}"#.into())).await;
                    close(&mut sink, 1000).await;
                    break;
                }
            },
            message = stream.next() => match message {
                Some(Ok(Message::Text(text))) => shared.take(id, &text),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    shared.leave(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Codec, State};
    use tokio_tungstenite::tungstenite;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    async fn started() -> (Network, mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Command>) {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (commands, commands_rx) = mpsc::unbounded_channel();
        (Network::start(0, events, commands).await.unwrap(), events_tx, commands_rx)
    }

    /// The link on loopback, split: `http://127.0.0.1:<port>` and the secret.
    fn parts(network: &Network) -> (String, String) {
        let link = network.link_on(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let (base, secret) = link.rsplit_once('/').unwrap();
        (base.to_string(), secret.to_string())
    }

    fn client() -> reqwest::Client {
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    /// The next text message, as JSON, within 2 s; a close frame comes back as `{"close": code}`.
    async fn next(ws: &mut Ws) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), ws.next()).await.expect("a message in time") {
                Some(Ok(tungstenite::Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
                Some(Ok(tungstenite::Message::Close(frame))) => return serde_json::json!({ "close": frame.map(|f| u16::from(f.code)) }),
                Some(Ok(_)) => continue,
                other => panic!("the socket ended: {other:?}"),
            }
        }
    }

    async fn send(ws: &mut Ws, text: &str) {
        ws.send(tungstenite::Message::Text(text.into())).await.unwrap();
    }

    async fn viewer(network: &Network) -> Ws {
        let (base, secret) = parts(network);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("{}/api/ws/{secret}", base.replace("http", "ws"))).await.unwrap();
        send(&mut ws, &fixture("hello-viewer")).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "hello_ok" }));
        ws
    }

    #[tokio::test]
    async fn the_link_carries_a_fresh_130_bit_secret_on_every_interface() {
        let (a, _events, _commands) = started().await;
        let (b, _events_b, _commands_b) = started().await;
        assert_eq!(a.addr.ip(), IpAddr::V4(Ipv4Addr::UNSPECIFIED), "every interface");
        let (_, secret) = parts(&a);
        assert!(secret.len() == 26 && secret.bytes().all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c)), "{secret}");
        assert_ne!(secret, parts(&b).1, "new for each Live");
        assert_eq!(a.link(), format!("http://{}:{}/{secret}", lan_ip(), a.port()));
    }

    #[tokio::test]
    async fn the_viewer_page_is_served_on_ipv6_too_on_the_same_port() {
        let (network, _events, _commands) = started().await;
        assert!(network.on_ipv6(), "this host has IPv6 loopback");
        let link = network.link_on(IpAddr::V6(Ipv6Addr::LOCALHOST));
        assert_eq!(link, format!("http://[::1]:{}/{}", network.port(), network.secret()), "the address in brackets");
        let page = client().get(&link).send().await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let wrong = client().get(format!("http://[::1]:{}/{}", network.port(), "a".repeat(26))).send().await.unwrap();
        assert_eq!(wrong.status(), StatusCode::NOT_FOUND, "behind the secret as on IPv4");
    }

    #[tokio::test]
    async fn without_the_secret_every_route_is_an_empty_404() {
        let (network, _events, _commands) = started().await;
        let (base, secret) = parts(&network);
        let wrong: String = secret.chars().rev().collect();
        let http = client();
        for (method, path) in [
            ("GET", "/".to_string()),
            ("GET", format!("/{wrong}")),
            ("GET", format!("/{}", &secret[..25])),
            ("GET", "/static/page.js".to_string()),
            ("GET", format!("/{wrong}/static/page.js")),
            ("POST", format!("/{wrong}/direct")),
            ("DELETE", format!("/{wrong}/direct/0b1c2d3e")),
            ("GET", format!("/api/ws/{wrong}")),
            ("GET", format!("/{secret}/direct")),
            ("PUT", format!("/{secret}")),
        ] {
            let r = http.request(method.parse().unwrap(), format!("{base}{path}")).body("v=0").send().await.unwrap();
            assert_eq!(r.status(), 404, "{method} {path}");
            assert_eq!(r.bytes().await.unwrap().len(), 0, "{method} {path}: nothing in the body");
        }
        let page = http.get(format!("{base}/{secret}")).send().await.unwrap();
        assert_eq!((page.status().as_u16(), page.headers()["referrer-policy"].to_str().unwrap()), (200, "no-referrer"));
        let html = page.text().await.unwrap();
        assert!(html.contains(&format!(r#"<script type="module" src="/{secret}/static/page.js">"#)) && !html.contains("\"/static/"), "the files under the secret");
        let script = http.get(format!("{base}/{secret}/static/page.js")).send().await.unwrap();
        assert_eq!(script.status(), 200);
    }

    #[tokio::test]
    async fn a_viewer_gets_the_state_its_count_and_the_end() {
        let (network, events, mut commands) = started().await;
        let mut ws = viewer(&network).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "state", "state": "waiting" }));
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "count", "watching": 0, "viewers": [] }));
        send(&mut ws, &fixture("capabilities")).await;
        let Some(Command::Room(room)) = commands.recv().await else { panic!("the room") };
        assert_eq!((room.len(), room[0].codecs.as_slice()), (1, &[Codec::Av1, Codec::H264][..]));
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "count", "watching": 1, "viewers": [{ "name": "Dalua", "you": true }] }));
        let state: State = serde_json::from_str(&fixture("state")).unwrap();
        events.send(Event::State(State { state: StreamState::Streaming, ..state.clone() })).unwrap();
        assert_eq!(next(&mut ws).await, serde_json::from_str::<Value>(&fixture("state-viewer")).unwrap(), "streaming, and in what");
        events.send(Event::State(State { state: StreamState::Restarting, ..state.clone() })).unwrap();
        assert_eq!(next(&mut ws).await["state"], "restarting");
        events.send(Event::State(State { state: StreamState::Replay, ..state })).unwrap();
        assert_eq!(next(&mut ws).await["state"], "waiting", "Replay only is off air");
        network.end().await;
        assert_eq!(next(&mut ws).await, serde_json::from_str::<Value>(&fixture("ended")).unwrap());
        assert_eq!(next(&mut ws).await, serde_json::json!({ "close": 1000 }));
        assert_eq!(commands.recv().await, Some(Command::Room(vec![])), "nobody left");
    }

    #[tokio::test]
    async fn a_watching_viewer_s_stats_reports_reach_the_session() {
        let (network, _events, mut commands) = started().await;
        let mut ws = viewer(&network).await;
        send(&mut ws, &fixture("playback")).await;
        send(&mut ws, &fixture("capabilities").replace(r#""watching": true"#, r#""watching": false"#)).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(room)) if !room[0].watching), "the report before it was dropped");
        send(&mut ws, &fixture("playback")).await;
        send(&mut ws, &fixture("capabilities")).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(room)) if room[0].watching), "nor one while it doesn't watch");
        send(&mut ws, &fixture("playback")).await;
        let report = Report::parse(&fixture("playback")).unwrap();
        let Some(Command::Report { socket, report: got }) = commands.recv().await else { panic!("the report") };
        assert_eq!(got, report);
        let mut other = viewer(&network).await;
        send(&mut other, &fixture("capabilities").replace("Dalua", "tavinho").replace("1b9d6bcd", "7c0e2f4a")).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(_))));
        send(&mut other, &fixture("playback")).await;
        let Some(Command::Report { socket: second, .. }) = commands.recv().await else { panic!("the second report") };
        assert_ne!(socket, second, "each socket counts apart");
    }

    #[tokio::test]
    async fn a_socket_must_say_hello_as_a_viewer() {
        let (network, _events, mut commands) = started().await;
        let (base, secret) = parts(&network);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("{}/api/ws/{secret}", base.replace("http", "ws"))).await.unwrap();
        send(&mut ws, &fixture("hello-host").replace("HOST_KEY", "x")).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "close": NO_HELLO }));
        assert!(commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn whep_goes_to_mediamtx_only_while_one_runs() {
        use crate::platform::testing::{FAKE_WHEP, FAKE_WHEP_SECRET, WHEP_REQUESTS};
        let (network, events, _commands) = started().await;
        let (base, secret) = parts(&network);
        let http = client();
        assert_eq!(http.post(format!("{base}/{secret}/direct")).body("v=0").send().await.unwrap().status(), 404, "no MediaMTX yet");
        let path = "network-whep-test";
        events.send(Event::Reader(Some(Reader { endpoint: direct::Endpoint::new(0, *FAKE_WHEP, FAKE_WHEP_SECRET), path: path.into() }))).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let answer = http.post(format!("{base}/{secret}/direct?token=")).header("Content-Type", "application/sdp").body("v=0 offer").send().await.unwrap();
        assert_eq!(answer.status(), 201);
        let location = answer.headers()["location"].to_str().unwrap().to_string();
        assert!(location.starts_with(&format!("/{secret}/direct/0b1c2d3e-")), "{location}");
        assert_eq!(answer.text().await.unwrap(), "v=0\r\no=- answer\r\n");
        assert_eq!(http.post(format!("{base}/{secret}/direct")).body("refuse").send().await.unwrap().status(), 400, "MediaMTX's refusal, as it is: the codec");
        assert_eq!(http.delete(format!("{base}{location}")).send().await.unwrap().status(), 200);
        let seen: Vec<_> = WHEP_REQUESTS.lock().unwrap().iter().filter(|r| r.path.starts_with(&format!("/{path}/"))).cloned().collect();
        assert_eq!(seen.iter().map(|r| (r.method.as_str(), r.path.split('/').nth(2).unwrap())).collect::<Vec<_>>(), [("POST", "whep"), ("POST", "whep"), ("DELETE", "whep")]);
        assert_eq!(seen[0].body, "v=0 offer");
        assert!(seen.iter().all(|r| r.authorization.starts_with("Basic ")), "with MediaMTX's read secret");
        assert_eq!(seen[2].path, format!("/{path}/whep/{}", location.rsplit('/').next().unwrap()));
        events.send(Event::Reader(None)).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(http.post(format!("{base}/{secret}/direct")).body("v=0").send().await.unwrap().status(), 404, "MediaMTX stopped");
    }
}
