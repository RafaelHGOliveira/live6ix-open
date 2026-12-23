//! The App's network listener (spec "The App's HTTP server", issue #27): on every interface, IPv4
//! and IPv6 (the IPv6 path, issue #32), it serves the Viewers the Viewer page, WHEP (answered by
//! the in-process media hub, `media`) and the Viewer socket.
//!
//! The link is `http://<address>:<port>/<secret>`. The Link secret is 26 characters of `[a-z2-7]`
//! (130 bits from the OS's CSPRNG), new for each Live, compared in constant time. Every route sits
//! under it: the page at `/<secret>`, its files at `/<secret>/static/`, WHEP at `/<secret>/direct`
//! and the socket at `/api/ws/<secret>` (where page.js opens it). A request without it, or with a
//! wrong one, gets an empty 404, the same as a path that doesn't exist.
//!
//! Who gets in, what they hear and which WHEP offers are answered is the room's (`room::Room`): here
//! are its messages on a socket, the pings that tell a dead one, and the closes.
use crate::door::{self, Door, Guests, Peer};
use crate::interfaces::Interfaces;
use crate::media;
use crate::local::{base32, close, not_found, policy, same_secret, static_file_response, FILES};
use crate::room::{self, BUSY, FULL, HELLO_WAIT, NO_HELLO, Out, QUEUE, REMOVED, Refused, Room};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use futures_util::{SinkExt, StreamExt};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The port the listener asks for first; taken, any free one (a new Live is a new link anyway).
pub const PORT: u16 = 8190;
/// 26 × 5 = 130 bits: the spec's 128 and a little more.
const SECRET_CHARS: usize = 26;
/// One message (LIMITS.md): above it the socket closes with 1009.
const MAX_MESSAGE: usize = 1 << 20;
/// A WHEP offer (LIMITS.md): more is 413.
pub(crate) const MAX_SDP: usize = 65_536;
/// How long a page has to close its side after the App's last message, within `Room::end`'s wait.
const LAST_WORD_WAIT: Duration = Duration::from_millis(500);

/// How long a connection has for a whole request (its body too), from its start or the last answer: an
/// open port gets connections that never ask for anything, with no link.
const REQUEST_WAIT: Duration = Duration::from_secs(15);
/// Connections at once, and from one address (`door::Guests`). The 15 Viewers may all be behind one:
/// a browser opens 6 for the page's files, beside the Viewer socket.
const CONNECTIONS: usize = 640;
const CONNECTIONS_PER_IP: usize = 160;
/// How often a Viewer socket is pinged (the browser answers by itself), and how long one may give no
/// sign of life: a laptop that went to sleep would otherwise stay in the room, watching, until the
/// next message to it failed.
const PING: Duration = Duration::from_secs(20);
const SILENT: Duration = Duration::from_secs(50);

/// Where the listener opens, and its waits and limits: the App's (`default`), or a test's shorter ones.
#[derive(Debug, Clone, Copy)]
struct Limits {
    on: Interfaces,
    request: Duration,
    connections: usize,
    per_ip: usize,
    ping: Duration,
    silent: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { on: Interfaces::here(), request: REQUEST_WAIT, connections: CONNECTIONS, per_ip: CONNECTIONS_PER_IP, ping: PING, silent: SILENT }
    }
}

/// The running listener. Dropping it stops serving; `end` tells the Viewers first.
pub struct Network {
    addr: SocketAddr,
    shared: Arc<Shared>,
    server: JoinHandle<()>,
    /// The same routes on IPv6, when the PC has it.
    server6: Option<JoinHandle<()>>,
}

struct Shared {
    secret: String,
    limits: Limits,
    room: Room,
}

impl Network {
    /// Binds every IPv4 interface on `port` (taken: any free port; 0: any), and every IPv6 one on
    /// the same port when it can (in a test only loopback's, `Interfaces`), and serves the Viewers of
    /// `room` until dropped or `end`ed.
    pub async fn start(port: u16, room: Room) -> std::io::Result<Network> {
        Network::limited(port, room, Limits::default()).await
    }

    async fn limited(port: u16, room: Room, limits: Limits) -> std::io::Result<Network> {
        let listener = ipv4_listener(port, limits.on).await?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared { secret: base32(SECRET_CHARS), limits, room });
        let app = Router::new()
            .route("/{secret}", get(viewer_page))
            .route("/{secret}/static/{file}", get(static_file))
            .route("/{secret}/direct", post(offer).layer(DefaultBodyLimit::max(MAX_SDP)))
            .route("/{secret}/direct/{session}", delete(hang_up))
            .route("/api/ws/{secret}", get(socket))
            .method_not_allowed_fallback(|| async { not_found() })
            .layer(axum::middleware::from_fn(door::timed))
            .with_state(shared.clone());
        let guests = Guests::new(limits.connections, limits.per_ip);
        let serve = |listener| {
            let (door, app) = (Door::new(listener, guests.clone(), limits.request), app.clone());
            tokio::spawn(async move {
                let _ = axum::serve(door, app.into_make_service_with_connect_info::<Peer>()).await;
            })
        };
        let server6 = ipv6_listener(addr.port(), limits.on).map(serve);
        let server = serve(listener);
        Ok(Network { addr, shared, server, server6 })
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

    /// End stream: every Viewer of the room, on either transport, gets its `ended` (`Room::end`), then the
    /// listener stops.
    pub async fn end(self) {
        self.shared.room.end().await;
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.server.abort();
        if let Some(server6) = &self.server6 {
            server6.abort();
        }
    }
}

/// `on`'s IPv4 interfaces on `port`, or on any free one when it is taken.
pub(crate) async fn ipv4_listener(port: u16, on: Interfaces) -> std::io::Result<tokio::net::TcpListener> {
    match tokio::net::TcpListener::bind((on.v4(), port)).await {
        Err(_) if port != 0 => tokio::net::TcpListener::bind((on.v4(), 0)).await,
        bound => bound,
    }
}

/// `on`'s IPv6 interfaces on `port`, beside IPv4's: a socket of its own, IPv6 only (Linux would
/// otherwise take IPv4's port on it too). None where the PC has no IPv6 or the port is taken.
pub(crate) fn ipv6_listener(port: u16, on: Interfaces) -> Option<tokio::net::TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)).ok()?;
    socket.set_only_v6(true).ok()?;
    // As std's bind does on Unix; on Windows the option would let another program take the port.
    #[cfg(unix)]
    socket.set_reuse_address(true).ok()?;
    socket.set_nonblocking(true).ok()?;
    socket.bind(&SocketAddr::from((on.v6(), port)).into()).ok()?;
    socket.listen(1024).ok()?;
    tokio::net::TcpListener::from_std(socket.into()).ok()
}

/// The address the OS routes an outside address from (no packet is sent); loopback with no route, or
/// when the App is on loopback alone, from where there is none.
pub fn lan_ip() -> Ipv4Addr {
    let routed = std::net::UdpSocket::bind((Interfaces::here().v4(), 0)).and_then(|udp| {
        udp.connect("192.0.2.1:9")?;
        udp.local_addr()
    });
    match routed {
        Ok(SocketAddr::V4(addr)) if !addr.ip().is_unspecified() => *addr.ip(),
        _ => Ipv4Addr::LOCALHOST,
    }
}

/// The query's `token`, if any.
fn query_token(uri: &Uri) -> &str {
    uri.query().unwrap_or_default().split('&').find_map(|pair| pair.strip_prefix("token=")).unwrap_or_default()
}

impl Shared {
    fn ours(&self, secret: &str) -> bool {
        same_secret(secret, &self.secret)
    }
}

async fn viewer_page(State(shared): State<Arc<Shared>>, Path(secret): Path<String>, request: HeaderMap) -> Response {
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
    (headers, [(header::CONTENT_SECURITY_POLICY, policy(&request))], html).into_response()
}

async fn static_file(State(shared): State<Arc<Shared>>, Path((secret, name)): Path<(String, String)>, headers: HeaderMap) -> Response {
    if !shared.ours(&secret) {
        return not_found();
    }
    static_file_response(&name, &headers, &[(header::REFERRER_POLICY, "no-referrer")])
}

/// A Viewer's WHEP offer, to the media hub (`Room::whep`) with the `?token=` of its open Viewer socket;
/// the answer comes back with a `Location` under the Link secret. Past the address's signaling
/// rate, 429.
async fn offer(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path(secret): Path<String>, uri: Uri, body: Bytes) -> Response {
    if !shared.ours(&secret) {
        return not_found();
    }
    if !shared.room.signal(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    match shared.room.whep(query_token(&uri), body.to_vec()).await {
        Ok(media::Session { id, sdp }) => {
            let headers = [(header::CONTENT_TYPE, "application/sdp".to_string()), (header::LOCATION, format!("/{}/direct/{id}", shared.secret))];
            (StatusCode::CREATED, headers, sdp).into_response()
        }
        Err(status) => StatusCode::from_u16(status).ok().filter(|s| s.is_client_error() || s.is_server_error()).unwrap_or(StatusCode::BAD_GATEWAY).into_response(),
    }
}

/// A Viewer leaving: its WHEP session ends in the hub.
async fn hang_up(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path((secret, session)): Path<(String, String)>) -> Response {
    if !shared.ours(&secret) || !media::valid_session(&session) {
        return not_found();
    }
    if !shared.room.signal(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    if !shared.room.hang_up(&session) {
        return not_found();
    }
    StatusCode::OK.into_response()
}

async fn socket(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path(secret): Path<String>, upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Response {
    let (true, Ok(upgrade)) = (shared.ours(&secret), upgrade) else { return not_found() };
    if !shared.room.signal(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |ws| run_viewer(ws, shared, peer.ip()))
}

/// The `removed` message (removed.json), then the close that tells the page not to come back.
async fn remove(ws: &mut (impl SinkExt<Message> + Unpin), banned: bool) {
    let _ = ws.send(Message::Text(serde_json::json!({ "type": "removed", "banned": banned }).to_string().into())).await;
    close(ws, REMOVED).await;
}

/// One Viewer's socket, from its `hello` until either side closes, the Live ends or the Host page
/// removes it.
async fn run_viewer(mut ws: WebSocket, shared: Arc<Shared>, ip: IpAddr) {
    let room = &shared.room;
    let hello = tokio::time::timeout(HELLO_WAIT, ws.recv()).await;
    let Some(browser) = (match &hello {
        Ok(Some(Ok(Message::Text(t)))) => room::viewer_hello(t),
        _ => None,
    }) else {
        close(&mut ws, NO_HELLO).await;
        return;
    };
    let (out_tx, mut out) = mpsc::channel(QUEUE);
    let mut joined = room.join(out_tx.clone(), ip, browser.clone());
    if matches!(joined, Err(Refused::Full)) && room.make_room(browser.as_deref()).await {
        joined = room.join(out_tx.clone(), ip, browser);
    }
    drop(out_tx);
    let id = match joined {
        Ok(id) => id,
        Err(Refused::Banned) => return remove(&mut ws, true).await,
        Err(Refused::Full) => return close(&mut ws, FULL).await,
    };
    room.alive(id);
    let (mut sink, mut stream) = ws.split();
    // Apart, so a peer that takes nothing in (its network gone, or not reading) still runs out of time.
    let writes = async {
        let mut ping = tokio::time::interval_at(Instant::now() + shared.limits.ping, shared.limits.ping);
        loop {
            let next = tokio::select! {
                next = out.recv() => next,
                _ = ping.tick() => Some(Out::Ping),
            };
            match next {
                Some(Out::Ping) => {
                    if sink.send(Message::Ping(Bytes::new())).await.is_err() {
                        break;
                    }
                }
                Some(Out::Text(text)) => {
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Some(Out::Removed(banned)) => {
                    remove(&mut sink, banned).await;
                    break;
                }
                Some(Out::End) => {
                    let _ = sink.send(Message::Text(r#"{"type":"ended","reason":"app_closed"}"#.into())).await;
                    close(&mut sink, 1000).await;
                    break;
                }
                Some(Out::Behind) | None => {
                    close(&mut sink, BUSY).await;
                    break;
                }
            }
        }
    };
    // True: it sent too much or fell behind.
    let reads = async {
        // Anything counts as life, the browser's own answer to a ping first of all.
        while let Ok(Some(Ok(message))) = tokio::time::timeout(shared.limits.silent, stream.next()).await {
            room.alive(id);
            match message {
                Message::Text(text) if !room.take(id, &text) => return true,
                Message::Close(_) => break,
                _ => {}
            }
        }
        false
    };
    let (mut last_word, busy) = tokio::select! {
        _ = writes => (true, false),
        busy = reads => (false, busy),
    };
    if busy {
        // It may be one that doesn't read: the close code is a courtesy.
        last_word = tokio::time::timeout(LAST_WORD_WAIT, close(&mut sink, BUSY)).await.is_ok();
    }
    if last_word {
        // Until the page closes too: with something of its own on the way (a report, the answer to a
        // ping), closing first would reset the connection and lose the `ended` or `removed` just sent.
        let _ = tokio::time::timeout(LAST_WORD_WAIT, async { while let Some(Ok(_)) = stream.next().await {} }).await;
    }
    room.leave(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{Command, Event};
    use crate::protocol::{Codec, State, StreamState};
    use crate::reports::Report;
    use crate::room::{MAX_VIEWERS, SIGNALING, ToRoom};
    use serde_json::Value;
    use std::net::Ipv6Addr;
    use tokio_tungstenite::tungstenite;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// `start` on a room of its own, the session's part played by the test.
    async fn started() -> (Network, mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Command>) {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (commands, commands_rx) = mpsc::unbounded_channel();
        (Network::start(0, Room::start(events, commands)).await.unwrap(), events_tx, commands_rx)
    }

    /// `started`, with these limits and the room's waits.
    async fn limited(limits: Limits, waits: room::Limits) -> (Network, mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Command>) {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (commands, commands_rx) = mpsc::unbounded_channel();
        (Network::limited(0, Room::limited(events, commands, waits), limits).await.unwrap(), events_tx, commands_rx)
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

    /// The next message `want` takes, skipping the others.
    async fn until(ws: &mut Ws, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let m = next(ws).await;
            if want(&m) || m.get("close").is_some() {
                return m;
            }
        }
    }

    async fn send(ws: &mut Ws, text: &str) {
        ws.send(tungstenite::Message::Text(text.into())).await.unwrap();
    }

    /// A socket to the Viewer socket from `from` (127.0.0.2 is loopback too on Linux and Windows).
    async fn connect(network: &Network, from: Ipv4Addr) -> Ws {
        let (_, secret) = parts(network);
        let tcp = tokio::net::TcpSocket::new_v4().unwrap();
        tcp.bind(SocketAddr::new(IpAddr::V4(from), 0)).unwrap();
        let stream = tcp.connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), network.port())).await.unwrap();
        let url = format!("ws://127.0.0.1:{}/api/ws/{secret}", network.port());
        let (ws, _) = tokio_tungstenite::client_async(url, tokio_tungstenite::MaybeTlsStream::Plain(stream)).await.unwrap();
        ws
    }

    /// A Viewer past `hello`, from 127.0.0.1 with the fixture's Browser mark: its socket and WHEP token.
    async fn viewer_with_token(network: &Network) -> (Ws, String) {
        let mut ws = connect(network, Ipv4Addr::LOCALHOST).await;
        send(&mut ws, &fixture("hello-viewer")).await;
        let hello_ok = next(&mut ws).await;
        assert_eq!(hello_ok["type"], "hello_ok");
        let token = hello_ok["token"].as_str().unwrap().to_string();
        assert!(token.len() == 43 && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{token}");
        (ws, token)
    }

    async fn viewer(network: &Network) -> Ws {
        viewer_with_token(network).await.0
    }

    #[tokio::test]
    async fn the_link_carries_a_fresh_130_bit_secret() {
        let (a, _events, _commands) = started().await;
        let (b, _events_b, _commands_b) = started().await;
        let (_, secret) = parts(&a);
        assert!(secret.len() == 26 && secret.bytes().all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(&c)), "{secret}");
        assert_ne!(secret, parts(&b).1, "new for each Live");
        assert_eq!(a.link(), format!("http://{}:{}/{secret}", lan_ip(), a.port()));
    }

    /// `start` in the App as shipped, on every interface: tests/interfaces.rs.
    #[tokio::test]
    async fn it_listens_on_the_interfaces_it_is_given_and_start_gives_it_this_process_s() {
        for on in [Interfaces::Every, Interfaces::Loopback] {
            // Windows would ask for a Firewall rule for this very test.
            if cfg!(windows) && on == Interfaces::Every {
                continue;
            }
            let (network, _events, _commands) = limited(Limits { on, ..Limits::default() }, room::Limits::default()).await;
            assert_eq!(network.addr.ip(), IpAddr::V4(on.v4()), "{on:?}");
        }
        let (network, _events, _commands) = started().await;
        assert_eq!(network.addr.ip(), IpAddr::V4(Interfaces::here().v4()), "start");
    }

    #[tokio::test]
    async fn the_viewer_page_is_served_on_ipv6_too_on_the_same_port() {
        let (network, _events, _commands) = started().await;
        assert!(network.on_ipv6(), "this host has IPv6 loopback");
        let link = network.link_on(IpAddr::V6(Ipv6Addr::LOCALHOST));
        assert_eq!(link, format!("http://[::1]:{}/{}", network.port(), network.secret()), "the address in brackets");
        let page = client().get(&link).send().await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        let policy = page.headers()["content-security-policy"].to_str().unwrap();
        assert!(policy.contains("connect-src 'self' ws:; "), "its address can't be written there, and 'self' isn't the socket's to older Safari: {policy}");
        let wrong = client().get(format!("http://[::1]:{}/{}", network.port(), "a".repeat(26))).send().await.unwrap();
        assert_eq!(wrong.status(), StatusCode::NOT_FOUND, "behind the secret as on IPv4");
        let socket = client().get(format!("http://[::1]:{}/api/ws/{}", network.port(), network.secret())).send().await.unwrap();
        assert_eq!(socket.status(), StatusCode::NOT_FOUND, "the socket gets the peer's address on IPv6 too (500 without it)");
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
        let policy = page.headers()["content-security-policy"].to_str().unwrap();
        assert!(policy.starts_with("default-src 'none'; script-src 'self'; ") && policy.contains(&format!("connect-src 'self' ws://127.0.0.1:{}; ", network.port())), "{policy}");
        let odd = http.get(format!("{base}/{secret}")).header("Host", "x; script-src *").send().await.unwrap();
        assert!(!odd.headers()["content-security-policy"].to_str().unwrap().contains('*'), "nothing of a made-up Host");
        let html = page.text().await.unwrap();
        assert!(html.contains(&format!(r#"<script type="module" src="/{secret}/static/page.js">"#)) && !html.contains("\"/static/"), "the files under the secret");
        let script = http.get(format!("{base}/{secret}/static/page.js")).send().await.unwrap();
        assert_eq!(script.status(), 200);
    }

    #[tokio::test]
    async fn the_viewer_pages_files_are_revalidated_and_the_page_is_not_kept() {
        let (network, _events, _commands) = started().await;
        let (base, secret) = parts(&network);
        let http = client();
        let first = http.get(format!("{base}/{secret}/static/page.js")).send().await.unwrap();
        let tag = first.headers()["etag"].to_str().unwrap().to_string();
        assert!(tag.starts_with("W/\""), "{tag}");
        assert_eq!(first.headers()["cache-control"], "no-cache");
        assert!(!first.bytes().await.unwrap().is_empty());
        for sent in [tag.clone(), tag.trim_start_matches("W/").to_string(), "*".to_string()] {
            let again = http.get(format!("{base}/{secret}/static/page.js")).header("If-None-Match", &sent).send().await.unwrap();
            assert_eq!(again.status(), 304, "{sent}");
            assert_eq!((again.headers()["etag"].to_str().unwrap(), again.headers()["referrer-policy"].to_str().unwrap()), (tag.as_str(), "no-referrer"));
            assert!(again.bytes().await.unwrap().is_empty());
        }
        let page = http.get(format!("{base}/{secret}")).header("If-None-Match", "*").send().await.unwrap();
        assert_eq!((page.status().as_u16(), page.headers()["cache-control"].to_str().unwrap()), (200, "no-store"), "the page carries the secret");
        let wrong: String = secret.chars().rev().collect();
        let other = http.get(format!("{base}/{wrong}/static/page.js")).header("If-None-Match", "*").send().await.unwrap();
        assert_eq!(other.status(), 404, "no 304 without the secret");
    }

    #[tokio::test]
    async fn a_viewer_gets_the_state_the_chat_its_count_and_the_end() {
        let (network, events, mut commands) = started().await;
        let mut ws = viewer(&network).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "state", "state": "waiting" }));
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "chat_history", "messages": [] }));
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
    async fn a_watching_viewer_s_stats_reports_reach_the_session_under_its_first_tab() {
        let (network, _events, mut commands) = started().await;
        let mut ws = viewer(&network).await;
        send(&mut ws, &fixture("playback")).await;
        send(&mut ws, &fixture("capabilities").replace(r#""watching": true"#, r#""watching": false"#)).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(room)) if !room[0].watching), "the report before it was dropped");
        send(&mut ws, &fixture("playback")).await;
        send(&mut ws, &fixture("capabilities").replace("1b9d6bcd", "another0")).await;
        let Some(Command::Room(room)) = commands.recv().await else { panic!("the room") };
        assert!(room[0].watching, "nor one while it doesn't watch");
        assert_eq!(room[0].tab, "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", "a later tab doesn't move the first");
        send(&mut ws, &fixture("playback")).await;
        let report = Report::parse(&fixture("playback")).unwrap();
        let Some(Command::Report { socket, tab, report: got }) = commands.recv().await else { panic!("the report") };
        assert_eq!((got, tab.as_str()), (report, "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed"));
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
        let mut ws = connect(&network, Ipv4Addr::LOCALHOST).await;
        send(&mut ws, &fixture("hello-host").replace("HOST_KEY", "x")).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "close": NO_HELLO }));
        assert!(commands.try_recv().is_err());
    }

    /// WHEP takes only an open Viewer socket's token past the Name gate (issue #28), and only while
    /// the hub has a Stream on air; what the hub refuses comes back as its status.
    #[tokio::test]
    async fn whep_goes_to_the_hub_only_while_a_stream_is_on_air_and_with_a_viewers_token() {
        use crate::media::tests::{Offer as ViewerOffer, Wants};
        use crate::media::{Ingest, Media, Settings};
        use crate::protocol::Codec;
        let (network, events, mut commands) = started().await;
        let (base, secret) = parts(&network);
        let http = client();
        let (mut ws, token) = viewer_with_token(&network).await;
        let post = |query: String, body: String| http.post(format!("{base}/{secret}/direct{query}")).header("Content-Type", "application/sdp").body(body).send();
        assert_eq!(post(format!("?token={token}"), "v=0".into()).await.unwrap().status(), 404, "no hub yet");
        let (hub_commands, _heard) = mpsc::unbounded_channel();
        let ingest = Ingest::bind().unwrap();
        let ports = ingest.ports();
        let media = Media::start(Settings::loopback(), ingest, None, hub_commands).unwrap();
        network.shared.room.set_media(media.handle());
        assert_eq!(post(format!("?token={token}"), "v=0".into()).await.unwrap().status(), 403, "before the Name gate");
        send(&mut ws, &fixture("capabilities")).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(_))));
        let offer = ViewerOffer::new(Wants::media()).await.sdp;
        let other = if token.starts_with('x') { 'y' } else { 'x' }; // the token is random
        for query in ["".to_string(), "?token=".into(), format!("?token={}", &token[1..]), format!("?token={other}{}", &token[1..])] {
            assert_eq!(post(query.clone(), offer.clone()).await.unwrap().status(), 403, "{query}");
        }
        assert_eq!(post(format!("?token={token}"), offer.clone()).await.unwrap().status(), 404, "nothing on air");
        media.handle().on_air(Some(Codec::H264));
        assert_eq!(post(format!("?token={token}"), "not an sdp".into()).await.unwrap().status(), 400, "an offer the hub can't take");
        let answer = post(format!("?token={token}"), offer.clone()).await.unwrap();
        assert_eq!(answer.status(), 201);
        let location = answer.headers()["location"].to_str().unwrap().to_string();
        assert!(location.starts_with(&format!("/{secret}/direct/")) && crate::media::valid_session(location.rsplit('/').next().unwrap()), "{location}");
        let sdp = answer.text().await.unwrap();
        assert!(sdp.contains("m=video") && sdp.contains("H264/90000"), "{sdp}");
        assert_eq!(http.delete(format!("{base}{location}")).send().await.unwrap().status(), 200);
        assert_eq!(http.delete(format!("{base}/{secret}/direct/../x")).send().await.unwrap().status(), 404, "only a plain session reaches the hub");

        // A session left up gets the media, until the Kick cuts it in the hub.
        use crate::media::tests::{Ffmpeg, key_frame};
        let live = ViewerOffer::new(Wants::media()).await;
        let answer = post(format!("?token={token}"), live.sdp.clone()).await.unwrap();
        assert_eq!(answer.status(), 201);
        let mut live = live.answered(&answer.text().await.unwrap());
        live.connected().await;
        let (mut video, mut audio) = (Ffmpeg::video(ports, 1), Ffmpeg::audio(ports, 2));
        let mut send_frames = |from_ms: u64| {
            for (n, payload) in key_frame(Codec::H264).iter().enumerate() {
                video.send(from_ms, n == 2, payload);
            }
            audio.send(from_ms, false, &[0xfc, 0xff, 0xfe]);
        };
        send_frames(0);
        assert!(!live.packets_for(Duration::from_millis(400)).await.is_empty(), "the media reaches the session before the Kick");

        // A Kick takes the token with it, and its media session in the hub.
        events_kick(&events);
        assert_eq!(until(&mut ws, |m| m["type"] == "removed").await, serde_json::json!({ "type": "removed", "banned": false }));
        assert_eq!(post(format!("?token={token}"), offer).await.unwrap().status(), 403, "and its token admits nothing more");
        tokio::time::sleep(Duration::from_millis(100)).await;
        send_frames(33);
        send_frames(66);
        assert!(live.packets_for(Duration::from_millis(400)).await.is_empty(), "nothing reaches the kicked Viewer's session any more");
    }

    /// A plain connection to the listener from `from`, with nothing sent yet.
    async fn raw(network: &Network, from: IpAddr) -> tokio::net::TcpStream {
        let (tcp, to) = match from {
            IpAddr::V4(_) => (tokio::net::TcpSocket::new_v4().unwrap(), IpAddr::V4(Ipv4Addr::LOCALHOST)),
            IpAddr::V6(_) => (tokio::net::TcpSocket::new_v6().unwrap(), IpAddr::V6(Ipv6Addr::LOCALHOST)),
        };
        tcp.bind(SocketAddr::new(from, 0)).unwrap();
        tcp.connect(SocketAddr::new(to, network.port())).await.unwrap()
    }

    /// Whether the listener closes the connection within `wait`, whatever it answers first.
    async fn closes(tcp: &mut tokio::net::TcpStream, wait: Duration) -> bool {
        use tokio::io::AsyncReadExt;
        let mut buf = [0u8; 4096];
        let end = async { while matches!(tcp.read(&mut buf).await, Ok(n) if n > 0) {} };
        tokio::time::timeout(wait, end).await.is_ok()
    }

    #[tokio::test]
    async fn a_connection_that_never_finishes_its_request_is_closed_and_a_socket_or_a_live_request_is_not() {
        use tokio::io::AsyncWriteExt;
        let request = Duration::from_millis(1000);
        let (network, _events, _commands) = limited(Limits { request, ..Limits::default() }, room::Limits::default()).await;
        let secret = network.secret().to_string();
        let mut ws = connect(&network, Ipv4Addr::LOCALHOST).await;
        send(&mut ws, &fixture("hello-viewer")).await;
        for at in [IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)] {
            // Nothing sent, half a header, a body that never comes, and one answered then left idle.
            for sent in ["".to_string(), "GET / HTTP/1.1\r\nHost: x\r\nX-".into(), format!("POST /{}/direct HTTP/1.1\r\nHost: x\r\nContent-Length: 500\r\n\r\nv=0", "a".repeat(26)), format!("GET /{secret} HTTP/1.1\r\nHost: x\r\n\r\n")] {
                let mut tcp = raw(&network, at).await;
                tcp.write_all(sent.as_bytes()).await.unwrap();
                assert!(!closes(&mut tcp, request / 2).await, "{at} {sent:?}: not at once");
                assert!(closes(&mut tcp, Duration::from_secs(5)).await, "{at} {sent:?}: closed");
            }
            // A header a byte at a time doesn't buy more time.
            let mut tcp = raw(&network, at).await;
            let started = Instant::now();
            while tcp.write_all(b"G").await.is_ok() && started.elapsed() < Duration::from_secs(5) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(started.elapsed() < Duration::from_secs(4), "{at}: a slow header is closed too");
        }
        // All that time and more, the Viewer socket with nothing to say stayed open.
        send(&mut ws, &fixture("capabilities")).await;
        assert_eq!(until(&mut ws, |m| m["type"] == "count" && m["watching"] == 1).await["watching"], 1);
    }

    #[tokio::test]
    async fn connections_past_the_limits_are_closed_unanswered_and_15_viewers_behind_one_address_fit() {
        let (network, _events, _commands) = started().await;
        let here = IpAddr::V4(Ipv4Addr::LOCALHOST);
        // What 15 pages open at once: six connections each for the files, and the Viewer socket.
        let mut files = Vec::new();
        for _ in 0..MAX_VIEWERS * 6 {
            files.push(raw(&network, here).await);
        }
        let mut viewers = Vec::new();
        for _ in 0..MAX_VIEWERS {
            let mut ws = connect(&network, Ipv4Addr::LOCALHOST).await;
            send(&mut ws, &fixture("hello-viewer")).await;
            assert_eq!(next(&mut ws).await["type"], "hello_ok");
            viewers.push(ws);
        }
        let quick = Duration::from_secs(2);
        for _ in files.len() + viewers.len()..CONNECTIONS_PER_IP {
            files.push(raw(&network, here).await);
        }
        assert!(closes(&mut raw(&network, here).await, quick).await, "one too many from an address");
        let mut other = raw(&network, IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2))).await;
        assert!(!closes(&mut other, Duration::from_millis(300)).await, "another address keeps its own count");
        files.truncate(10);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!closes(&mut raw(&network, here).await, Duration::from_millis(300)).await, "one that left makes room");

        let (network, _events, _commands) = limited(Limits { connections: 2, ..Limits::default() }, room::Limits::default()).await;
        let _four = raw(&network, here).await;
        let _six = raw(&network, IpAddr::V6(Ipv6Addr::LOCALHOST)).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        for at in [IpAddr::V4(Ipv4Addr::new(127, 0, 0, 3)), IpAddr::V6(Ipv6Addr::LOCALHOST)] {
            assert!(closes(&mut raw(&network, at).await, quick).await, "{at}: one total over both listeners");
        }
    }

    #[tokio::test]
    async fn a_viewer_that_sends_too_much_is_closed_and_a_page_at_its_busiest_is_not() {
        let (network, _events, _commands) = started().await;
        let mut page = viewer(&network).await;
        send(&mut page, &fixture("capabilities")).await;
        // Ten seconds of a page's reports and chat, at once.
        for _ in 0..10 {
            send(&mut page, &fixture("playback")).await;
            send(&mut page, r#"{"type":"chat_send","text":"hi"}"#).await;
        }
        assert_eq!(until(&mut page, |m| m["type"] == "chat").await["text"], "hi");
        let mut flood = connect(&network, Ipv4Addr::new(127, 0, 0, 2)).await;
        send(&mut flood, &fixture("hello-viewer")).await;
        for n in 0..=room::MESSAGES {
            let _ = flood.send(tungstenite::Message::Text(fixture("capabilities").replace("Dalua", &format!("n{n}")).into())).await;
        }
        assert_eq!(until(&mut flood, |_| false).await, serde_json::json!({ "close": BUSY }));
        send(&mut page, r#"{"type":"chat_send","text":"still here"}"#).await;
        assert!(until(&mut page, |m| m["type"] == "count" && m["watching"] == 1).await.get("close").is_none(), "the others stay");
    }

    #[tokio::test]
    async fn a_viewer_that_stopped_reading_holds_at_most_a_queue_and_is_closed() {
        let (network, events, mut commands) = started().await;
        // Its socket's own buffers small, so the listener's writes soon wait.
        let tcp = tokio::net::TcpSocket::new_v4().unwrap();
        tcp.set_recv_buffer_size(4096).unwrap();
        let tcp = tcp.connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), network.port())).await.unwrap();
        let url = format!("ws://127.0.0.1:{}/api/ws/{}", network.port(), network.secret());
        let (mut stuck, _) = tokio_tungstenite::client_async(url, tokio_tungstenite::MaybeTlsStream::Plain(tcp)).await.unwrap();
        send(&mut stuck, &fixture("hello-viewer")).await;
        send(&mut stuck, &fixture("capabilities")).await;
        assert!(matches!(commands.recv().await, Some(Command::Room(room)) if room.len() == 1));
        let text = "x".repeat(room::MAX_CHAT);
        let waiting = || network.shared.room.waiting();
        let mut most = 0;
        for _ in 0..200_000 {
            events.send(Event::ToRoom(ToRoom::Say { text: text.clone() })).unwrap();
            match waiting() {
                Some(Some(n)) => most = most.max(n),
                _ => break,
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(waiting(), Some(None), "its queue is gone, not growing (at most {most} waited)");
        // Whatever it says next closes it; silent, `SILENT` does.
        send(&mut stuck, &fixture("playback")).await;
        let left = async { while !matches!(commands.recv().await, Some(Command::Room(room)) if room.is_empty()) {} };
        tokio::time::timeout(Duration::from_secs(10), left).await.expect("out of the room");
    }

    #[tokio::test]
    async fn a_page_back_from_another_network_takes_its_dead_socket_s_place_in_a_full_live_and_no_one_else_s() {
        let (network, _events, _commands) = limited(Limits::default(), room::Limits { probe: Duration::from_millis(1000), ..Default::default() }).await;
        let hello = async |mark: &str| {
            let mut ws = connect(&network, Ipv4Addr::LOCALHOST).await;
            send(&mut ws, &serde_json::json!({ "type": "hello", "role": "viewer", "browser": mark }).to_string()).await;
            ws
        };
        // Never read again: nothing answers its pings, as from the network the page left.
        let mut dead = hello("mine").await;
        assert_eq!(next(&mut dead).await["type"], "hello_ok");
        // The others read on and say nothing, as tabs waiting for the Stream do.
        for n in 1..MAX_VIEWERS {
            let mut ws = hello(&format!("other-{n}")).await;
            assert_eq!(next(&mut ws).await["type"], "hello_ok");
            tokio::spawn(async move { while let Some(Ok(_)) = ws.next().await {} });
        }
        assert_eq!(next(&mut hello("stranger").await).await, serde_json::json!({ "close": FULL }), "full for anyone else, at once");
        assert_eq!(next(&mut hello("other-1").await).await, serde_json::json!({ "close": FULL }), "a second tab of a browser whose first is there");
        let mut back = hello("mine").await;
        assert_eq!(next(&mut back).await["type"], "hello_ok", "its own place");
        assert_eq!(network.shared.room.sockets(), MAX_VIEWERS);
        tokio::spawn(async move { while let Some(Ok(_)) = back.next().await {} });
        assert_eq!(next(&mut hello("mine").await).await, serde_json::json!({ "close": FULL }), "and it holds it");
    }

    #[tokio::test]
    async fn a_viewer_that_gives_no_sign_of_life_leaves_the_room_and_one_that_only_answers_pings_stays() {
        let (network, _events, mut commands) = limited(Limits { ping: Duration::from_millis(200), silent: Duration::from_millis(1000), ..Limits::default() }, room::Limits::default()).await;
        // Read on, as a browser does: tungstenite answers the pings as it reads.
        let mut quiet = connect(&network, Ipv4Addr::LOCALHOST).await;
        send(&mut quiet, &fixture("hello-viewer")).await;
        send(&mut quiet, &fixture("capabilities")).await;
        let reading = tokio::spawn(async move { while let Some(Ok(_)) = quiet.next().await {} });
        // Never read: no answer ever goes, as from a network that is gone.
        let mut gone = connect(&network, Ipv4Addr::LOCALHOST).await;
        send(&mut gone, &fixture("hello-viewer")).await;
        send(&mut gone, &fixture("capabilities").replace("1b9d6bcd", "7c0e2f4a").replace("Dalua", "gone")).await;
        let mut rooms = Vec::new();
        while rooms.last() != Some(&1) || rooms.len() < 3 {
            if let Command::Room(room) = tokio::time::timeout(Duration::from_secs(10), commands.recv()).await.expect("the one that is gone leaves").unwrap() {
                rooms.push(room.len());
                assert!(room.iter().any(|d| d.name == "Dalua"), "never the one that answers");
            }
        }
        assert_eq!(rooms, [1, 2, 1]);
        tokio::time::sleep(Duration::from_millis(2000)).await;
        assert!(commands.try_recv().is_err() && !reading.is_finished(), "and it stays, with nothing to say");
        drop(gone);
    }

    /// A listener on a room with these waits and a hub streaming H.264 on loopback, FFmpeg's part played here.
    struct OnAir {
        network: Network,
        events: mpsc::UnboundedSender<Event>,
        commands: mpsc::UnboundedReceiver<Command>,
        video: crate::media::tests::Ffmpeg,
        ms: u64,
        _media: crate::media::Media,
    }

    impl OnAir {
        async fn new(waits: room::Limits) -> OnAir {
            use crate::media::{Ingest, Media, Settings};
            let (network, events, commands) = limited(Limits::default(), waits).await;
            let ingest = Ingest::bind().unwrap();
            let ports = ingest.ports();
            let media = Media::start(Settings::loopback(), ingest, None, mpsc::unbounded_channel().0).unwrap();
            network.shared.room.set_media(media.handle());
            media.handle().on_air(Some(Codec::H264));
            OnAir { network, events, commands, video: crate::media::tests::Ffmpeg::video(ports, 1), ms: 0, _media: media }
        }

        /// A Viewer's socket past the Name gate, under this tab and Browser mark, and its WHEP token.
        async fn socket(&self, tab: &str, browser: &str) -> (Ws, String) {
            let mut ws = connect(&self.network, Ipv4Addr::LOCALHOST).await;
            send(&mut ws, &serde_json::json!({ "type": "hello", "role": "viewer", "browser": browser }).to_string()).await;
            let token = next(&mut ws).await["token"].as_str().unwrap().to_string();
            send(&mut ws, &fixture("capabilities").replace("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", tab)).await;
            until(&mut ws, |m| m["type"] == "count" && m["watching"].as_u64() > Some(0)).await;
            (ws, token)
        }

        /// A WHEP session with that token, connected.
        async fn watch(&self, token: &str) -> crate::media::tests::Client {
            use crate::media::tests::{Offer as ViewerOffer, Wants};
            let (base, secret) = parts(&self.network);
            let offer = ViewerOffer::new(Wants::media()).await;
            let answer = client().post(format!("{base}/{secret}/direct?token={token}")).body(offer.sdp.clone()).send().await.unwrap();
            assert_eq!(answer.status(), 201);
            let mut live = offer.answered(&answer.text().await.unwrap());
            live.connected().await;
            live
        }

        /// Whether the media reaches that session now.
        async fn reaches(&mut self, live: &mut crate::media::tests::Client) -> bool {
            live.packets_for(Duration::from_millis(50)).await;
            for (n, payload) in crate::media::tests::key_frame(Codec::H264).iter().enumerate() {
                self.video.send(self.ms, n == 2, payload);
            }
            self.ms += 33;
            !live.packets_for(Duration::from_millis(400)).await.is_empty()
        }

        fn kick(&self, tab: &str, ban: bool) {
            self.events.send(Event::ToRoom(ToRoom::Kick { id: tab.into(), ban })).unwrap();
        }
    }

    #[tokio::test]
    async fn media_with_no_viewer_socket_ends_after_the_grace_and_a_reconnection_within_it_keeps_it() {
        let alone = Duration::from_millis(1500);
        let mut air = OnAir::new(room::Limits { alone, ..Default::default() }).await;
        let (left, token) = air.socket("tab-left", "mark-1").await;
        let mut left_media = air.watch(&token).await;
        let (back, token) = air.socket("tab-back", "mark-2").await;
        let mut back_media = air.watch(&token).await;
        drop((left, back));
        let _again = air.socket("tab-back", "mark-2").await;
        assert!(air.reaches(&mut left_media).await && air.reaches(&mut back_media).await, "the video goes on through a reconnection");
        tokio::time::sleep(alone).await;
        assert!(!air.reaches(&mut left_media).await, "nobody in the room any more: cut");
        assert!(air.reaches(&mut back_media).await, "the one that came back keeps its session");
    }

    #[tokio::test]
    async fn a_kick_and_a_ban_find_the_media_whose_socket_is_gone() {
        let mut air = OnAir::new(room::Limits::default()).await;
        let (kicked, token) = air.socket("tab-kicked", "mark-1").await;
        let mut kicked_media = air.watch(&token).await;
        let (hidden, token) = air.socket("tab-hidden", "mark-2").await;
        let mut hidden_media = air.watch(&token).await;
        let (_seen, _) = air.socket("tab-seen", "mark-2").await;
        drop((kicked, hidden));
        while air.network.shared.room.sockets() > 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(air.reaches(&mut kicked_media).await && air.reaches(&mut hidden_media).await, "both still watch");
        air.kick("tab-kicked", false);
        air.kick("tab-seen", true);
        let mut told = Vec::new();
        while told.len() < 2 {
            if let Command::Kicked { ids, ban, .. } = tokio::time::timeout(Duration::from_secs(5), air.commands.recv()).await.expect("in time").unwrap() {
                told.push((ids, ban));
            }
        }
        assert_eq!(told, [(vec!["tab-kicked".to_string()], false), (vec!["tab-seen".to_string(), "tab-hidden".to_string()], true)]);
        assert!(!air.reaches(&mut kicked_media).await, "the Kick cut it");
        assert!(!air.reaches(&mut hidden_media).await, "the Ban took the same browser's other tab");
    }

    #[tokio::test]
    async fn a_tab_too_many_takes_the_oldest_one_s_media_with_it() {
        let mut air = OnAir::new(room::Limits::default()).await;
        let (_ws, token) = air.socket("tab-oldest", "mark-1").await;
        let mut oldest = air.watch(&token).await;
        air.network.shared.room.fill_tabs();
        assert!(air.reaches(&mut oldest).await);
        let (_ws, token) = air.socket("tab-newest", "mark-2").await;
        let mut newest = air.watch(&token).await;
        assert!(!air.reaches(&mut oldest).await, "forgotten, so cut: no Kick would find it");
        assert!(air.reaches(&mut newest).await);
    }

    fn events_kick(events: &mpsc::UnboundedSender<Event>) {
        events.send(Event::ToRoom(ToRoom::Kick { id: "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into(), ban: false })).unwrap();
    }

    /// Signaling is rate-limited per address (issue #28): WHEP offers and hang-ups and Viewer
    /// sockets opened, together; another address keeps its own count.
    #[tokio::test]
    async fn signaling_past_its_rate_gets_429_per_address() {
        let (network, _events, _commands) = started().await;
        let (base, secret) = parts(&network);
        let http = client();
        for _ in 0..SIGNALING - 1 {
            assert_eq!(http.post(format!("{base}/{secret}/direct")).body("v=0").send().await.unwrap().status(), 404, "no hub: counted all the same");
        }
        let mut ws = connect(&network, Ipv4Addr::LOCALHOST).await;
        send(&mut ws, &fixture("hello-viewer")).await;
        assert_eq!(next(&mut ws).await["type"], "hello_ok", "the socket was the last one in the minute");
        assert_eq!(http.delete(format!("{base}/{secret}/direct/0b1c2d3e")).send().await.unwrap().status(), 429);
        assert_eq!(http.post(format!("{base}/{secret}/direct")).body("v=0").send().await.unwrap().status(), 429);
        let refused = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/api/ws/{secret}", network.port())).await;
        assert!(matches!(refused, Err(tungstenite::Error::Http(r)) if r.status() == 429), "the socket too");
        let mut elsewhere = connect(&network, Ipv4Addr::new(127, 0, 0, 2)).await;
        send(&mut elsewhere, &fixture("hello-viewer")).await;
        assert_eq!(next(&mut elsewhere).await["type"], "hello_ok", "another address");
    }
}
