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
//! It also runs the room with no server (issue #28): the Viewers past the Name gate, the Live chat
//! (kept in memory for the Live), Kick and Ban, and the limits: 15 Viewers per Live, signaling and
//! chat rate-limited per address. A Ban matches the IP or the Browser mark only, so changing network
//! or browser gets past it (accepted for v1). WHEP takes only the token of an open Viewer socket
//! past the Name gate, so a Kick or a Ban cuts the media too, not only the page's goodwill.
//!
//! The room takes its Viewers from either transport (`Room`): this socket, or the Punched path's
//! data channel (`channel`, issue #33), which carries the same messages. One room, one limit, one
//! chat, the same bans and rate limits.
use crate::control::{Command, Event};
use crate::door::{self, Door, Guests, Peer};
use crate::interfaces::Interfaces;
use crate::media::{self, Handle};
use crate::local::{base32, close, not_found, policy, random_bytes, same_secret, static_file_response, FILES};
use crate::protocol::{self, StreamState};
use crate::reports::Report;
use crate::room::{self, ChatEntry, Declared, PublicBan, RateLimit, ToRoom};
use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The port the listener asks for first; taken, any free one (a new Live is a new link anyway).
pub const PORT: u16 = 8190;
/// 26 × 5 = 130 bits: the spec's 128 and a little more.
const SECRET_CHARS: usize = 26;
/// The first message must come within this (LIMITS.md, `hello`).
pub(crate) const HELLO_WAIT: Duration = Duration::from_secs(5);
/// One message (LIMITS.md): above it the socket closes with 1009.
const MAX_MESSAGE: usize = 1 << 20;
/// A WHEP offer (LIMITS.md): more is 413.
pub(crate) const MAX_SDP: usize = 65_536;
/// Viewers in one Live (live6ix's `maxViewers`): the 16th socket closes with `FULL`, which the
/// Viewer page says in plain words.
pub const MAX_VIEWERS: usize = 15;
/// Signaling per address: WHEP offers and hang-ups and Viewer sockets opened, together, in
/// `SIGNALING_WINDOW` (live6ix's `directPerMinute`); more get an empty 429.
pub const SIGNALING: usize = 120;
pub const SIGNALING_WINDOW: Duration = Duration::from_secs(60);
/// Bans kept for the Live; the oldest goes first.
pub const MAX_BANS: usize = 100;
/// WHEP sessions kept per tab, for a Kick to cut: a page holds one at a time, so a ninth live one
/// isn't the page, and the oldest is cut (live6ix's removal.js). Tabs kept: the least recent goes.
const SESSIONS_PER_TAB: usize = 8;
const MAX_TABS: usize = 256;
/// `hello.browser`, the Browser mark (LIMITS.md).
const MAX_BROWSER: usize = 64;
/// Addresses the rate limits remember before they forget the idle ones.
const MAX_ADDRESSES: usize = 1024;
/// No viewer `hello` in time, or another message first.
pub(crate) const NO_HELLO: u16 = 4400;
/// Kicked or banned (after `removed`): the page shows why and doesn't reconnect.
pub(crate) const REMOVED: u16 = 4403;
pub(crate) const FULL: u16 = 4429;
/// It sent too much or took in too little (RFC 6455's registry: try again later): the page reconnects.
pub(crate) const BUSY: u16 = 1013;
/// What waits for one Viewer at most: the room says a few things a second at its busiest.
pub(crate) const QUEUE: usize = 256;
/// Messages from one Viewer. The page sends a report every 2 s, its chat (5 per 5 s) and its
/// `capabilities` when they change, and each of these may go to the whole room.
const MESSAGES: usize = 100;
const MESSAGES_WINDOW: Duration = Duration::from_secs(10);
/// How long `end` waits for the Viewers to get their `ended`.
const END_WAIT: Duration = Duration::from_secs(1);
/// How long a page has to close its side after the App's last message, within `END_WAIT`.
const LAST_WORD_WAIT: Duration = Duration::from_millis(500);
/// How long a tab's WHEP sessions go on with no Viewer socket: the page keeps the video through a
/// reconnection (its waits are 1, 2, 4 and 8 s), but someone in no list, whom no Kick shows, isn't
/// left watching.
const ALONE: Duration = Duration::from_secs(20);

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
/// How long a socket has to answer when its own browser asks to come in and the Live is full
/// (`Shared::make_room`).
const PROBE: Duration = Duration::from_secs(3);

/// Where the listener opens, and its waits and limits: the App's (`default`), or a test's shorter ones.
#[derive(Debug, Clone, Copy)]
struct Limits {
    on: Interfaces,
    alone: Duration,
    request: Duration,
    connections: usize,
    per_ip: usize,
    ping: Duration,
    silent: Duration,
    probe: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { on: Interfaces::here(), alone: ALONE, request: REQUEST_WAIT, connections: CONNECTIONS, per_ip: CONNECTIONS_PER_IP, ping: PING, silent: SILENT, probe: PROBE }
    }
}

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
    limits: Limits,
    hub: Mutex<Hub>,
}

struct Hub {
    next: u64,
    sockets: Vec<Socket>,
    /// The Viewers' `state` (`viewer_state`), as last sent.
    state: String,
    /// The media hub WHEP goes to, once it runs (`Network::set_media`).
    media: Option<Handle>,
    /// What the session was last told (`Command::Room`).
    room: Vec<Declared>,
    /// This Live's bans, oldest first.
    bans: Vec<Ban>,
    /// The Live chat's last messages, with their tabs, and the last id given.
    chat: VecDeque<ChatEntry>,
    chat_id: u64,
    /// Per address: chat sent, and signaling.
    chat_rate: HashMap<IpAddr, RateLimit>,
    signaling: HashMap<IpAddr, RateLimit>,
    /// The WHEP sessions of each tab, the least recently used tab first.
    sessions: Vec<Sessions>,
}

/// A tab's WHEP sessions, and whose they are: they outlive its socket for a while (`ALONE`), and a Kick
/// or a Ban still finds them.
struct Sessions {
    tab: String,
    name: String,
    ip: IpAddr,
    browser: Option<String>,
    ids: Vec<String>,
    /// Since when the tab has no socket; none while it has one.
    alone: Option<Instant>,
}

/// A ban, and what it matches: the IP and the Browser mark never leave the App.
struct Ban {
    public: PublicBan,
    ip: IpAddr,
    browser: Option<String>,
}

struct Socket {
    id: u64,
    /// What waits to be sent to it, `QUEUE` at most; none once it fell behind, and its socket closes.
    out: Option<mpsc::Sender<Out>>,
    /// Its messages, `MESSAGES` per `MESSAGES_WINDOW`.
    rate: RateLimit,
    /// Its last `capabilities`: none until the Name gate let it in. Its tab stays the first one's.
    declared: Option<Declared>,
    ip: IpAddr,
    browser: Option<String>,
    /// What its WHEP offers carry (`hello_ok.token`).
    token: String,
    /// Kicked, banned or replaced by its own browser: out of the room now, while its socket closes.
    removed: bool,
    /// When something last came from it; none for a data channel, which isn't pinged.
    heard: Option<Instant>,
}

impl Socket {
    /// To its queue. One too many: the page would miss a `state` or a chat message for good, so it
    /// goes and comes back to the whole of it.
    fn send(&mut self, out: Out) {
        if self.out.as_ref().is_some_and(|to| to.try_send(out).is_err()) {
            self.out = None;
        }
    }
}

/// What the room sends one Viewer, whichever its transport.
pub(crate) enum Out {
    Text(String),
    /// A ping now, out of its turn: the Viewer socket only.
    Ping,
    /// Its queue overflowed: it closes with `BUSY`.
    Behind,
    /// The Live ends: `ended`, then the socket closes.
    End,
    /// Kicked (`false`) or banned (`true`): `removed`, then the socket closes with `REMOVED`.
    Removed(bool),
}

/// Why a Viewer can't join.
pub(crate) enum Refused {
    Banned,
    Full,
}

impl Network {
    /// Binds every IPv4 interface on `port` (taken: any free port; 0: any), and every IPv6 one on
    /// the same port when it can (in a test only loopback's, `Interfaces`), and serves until dropped
    /// or `end`ed. The session's `events` give the Viewers their `state`, WHEP its media hub and the
    /// room the Host page's requests; the Viewers' declarations go to the session as `Command::Room`,
    /// and what the Host pages hear of the room as `Command::Chat`, `Bans` and `Kicked`.
    pub async fn start(port: u16, events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>) -> std::io::Result<Network> {
        Network::limited(port, events, commands, Limits::default()).await
    }

    async fn limited(port: u16, events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>, limits: Limits) -> std::io::Result<Network> {
        let listener = ipv4_listener(port, limits.on).await?;
        let addr = listener.local_addr()?;
        let hub = Hub {
            next: 0,
            sockets: Vec::new(),
            state: waiting(),
            media: None,
            room: Vec::new(),
            bans: Vec::new(),
            chat: VecDeque::new(),
            chat_id: 0,
            chat_rate: HashMap::new(),
            signaling: HashMap::new(),
            sessions: Vec::new(),
        };
        let shared = Arc::new(Shared { secret: base32(SECRET_CHARS), commands, limits, hub: Mutex::new(hub) });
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

    /// The room, for the Punched path's data channel.
    pub fn room(&self) -> Room {
        Room(self.shared.clone())
    }

    /// The media hub the Viewers' WHEP goes to, and which hears what is on air from the session's
    /// `state` events. Until it is set, WHEP is 404.
    pub fn set_media(&self, media: Handle) {
        self.shared.hub.lock().unwrap().media = Some(media);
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
        for socket in &mut self.shared.hub.lock().unwrap().sockets {
            socket.send(Out::End);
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

/// The room as another transport takes part in it (the Punched path's data channel, issue #33): the
/// same Viewers, chat, Kick and Ban, limits and WHEP tokens as the Viewer socket's.
#[derive(Clone)]
pub struct Room(Arc<Shared>);

impl Room {
    /// A Viewer past its `hello` joins from `ip`: what the room sends it comes on `out`.
    pub(crate) fn join(&self, out: mpsc::Sender<Out>, ip: IpAddr, browser: Option<String>) -> Result<u64, Refused> {
        self.0.join(out, ip, browser)
    }

    /// One of its messages, as the socket's.
    /// False: it is to close with `BUSY`.
    #[must_use]
    pub(crate) fn take(&self, id: u64, text: &str) -> bool {
        self.0.take(id, text)
    }

    pub(crate) fn leave(&self, id: u64) {
        self.0.leave(id);
    }

    /// Whether the Viewer is in the room past the Name gate and not removed: what lets the media
    /// reach its peer (the Punched path's, whose one connection has no WHEP token to prove it).
    pub(crate) fn admitted(&self, id: u64) -> bool {
        self.0.hub.lock().unwrap().sockets.iter().any(|socket| socket.id == id && !socket.removed && socket.declared.is_some())
    }
}

/// What WHEP gave: 201 with the hub's answer and its session, or the status that refused it.
#[derive(Debug, Clone, PartialEq)]
pub struct Whep {
    pub status: u16,
    pub sdp: Option<String>,
    pub session: Option<String>,
}

impl Whep {
    fn refused(status: StatusCode) -> Whep {
        Whep { status: status.as_u16(), sdp: None, session: None }
    }
}

fn waiting() -> String {
    r#"{"type":"state","state":"waiting"}"#.into()
}

/// 256 random bits as 43 characters of base64url: a WHEP token, a ban's id.
fn token() -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes(32))
}

/// The App's clock in ms since the epoch: a chat message's and a ban's `at`.
fn epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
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

/// The codec the Viewers' media is: what is streaming now (`viewer_state`'s `streaming`), none otherwise.
fn on_air(state: &protocol::State) -> Option<protocol::Codec> {
    state.codec.filter(|_| state.state == StreamState::Streaming)
}

/// A viewer `hello` (hello-viewer.json): its Browser mark, when it carries one of 1 to 64 characters.
/// None for anything else.
pub(crate) fn viewer_hello(text: &str) -> Option<Option<String>> {
    let m: Value = serde_json::from_str(text).ok()?;
    if m["type"] != "hello" || m["role"] != "viewer" {
        return None;
    }
    Some(m["browser"].as_str().filter(|b| (1..=MAX_BROWSER).contains(&b.chars().count())).map(String::from))
}

/// A `chat_send` (chat_send.json), cleaned; None for any other message, or an invalid or blank text.
fn chat_send(text: &str) -> Option<Option<String>> {
    let m: Value = serde_json::from_str(text).ok()?;
    (m["type"] == "chat_send").then(|| m["text"].as_str().and_then(room::clean_chat))
}

/// A message as it goes on the wire, from its event.
fn wire(event: &Event) -> String {
    serde_json::to_string(event).expect("events serialize")
}

/// The query's `token`, if any.
fn query_token(uri: &Uri) -> &str {
    uri.query().unwrap_or_default().split('&').find_map(|pair| pair.strip_prefix("token=")).unwrap_or_default()
}

/// Counts one more `at` for `ip` in `limits`; false past `burst` per `window`. Idle addresses are
/// forgotten once many are kept.
fn allow(limits: &mut HashMap<IpAddr, RateLimit>, ip: IpAddr, burst: usize, window: Duration) -> bool {
    let now = Instant::now();
    if limits.len() >= MAX_ADDRESSES {
        limits.retain(|_, limit| !limit.idle(window, now));
    }
    limits.entry(ip).or_default().allow(burst, window, now)
}

async fn forward(mut events: mpsc::UnboundedReceiver<Event>, shared: Arc<Shared>) {
    while let Some(event) = events.recv().await {
        let mut hub = shared.hub.lock().unwrap();
        match event {
            Event::State(state) => {
                let text = viewer_state(&state);
                // The hub learns what is on air before any Viewer hears it, so the WHEP offer that
                // follows a `streaming` finds it (the hub's inbox is in order).
                if let Some(media) = &hub.media {
                    media.on_air(on_air(&state));
                }
                if text != hub.state {
                    for socket in &mut hub.sockets {
                        socket.send(Out::Text(text.clone()));
                    }
                    hub.state = text;
                }
            }
            Event::ToRoom(request) => shared.to_room(&mut hub, request),
            Event::ParameterSets(sets) => {
                if let Some(media) = &hub.media {
                    media.parameter_sets(sets);
                }
            }
            _ => {}
        }
    }
}

impl Shared {
    fn ours(&self, secret: &str) -> bool {
        same_secret(secret, &self.secret)
    }

    /// One more signaling request from `ip`; false past its rate.
    fn signal(&self, ip: IpAddr) -> bool {
        allow(&mut self.hub.lock().unwrap().signaling, ip, SIGNALING, SIGNALING_WINDOW)
    }

    /// A Viewer joins: `hello_ok` with its WHEP token, the `state`, the chat so far and the `count`.
    /// Refused when a ban matches its IP or Browser mark, or when the Live is full.
    fn join(&self, out: mpsc::Sender<Out>, ip: IpAddr, browser: Option<String>) -> Result<u64, Refused> {
        let mut hub = self.hub.lock().unwrap();
        if hub.bans.iter().any(|b| b.ip == ip || (browser.is_some() && b.browser == browser)) {
            return Err(Refused::Banned);
        }
        if hub.sockets.iter().filter(|socket| !socket.removed).count() >= MAX_VIEWERS {
            return Err(Refused::Full);
        }
        let token = token();
        let history: Vec<ChatEntry> = hub.chat.iter().map(ChatEntry::for_viewers).collect();
        let hello_ok = serde_json::json!({ "type": "hello_ok", "token": token }).to_string();
        let history = serde_json::json!({ "type": "chat_history", "messages": history }).to_string();
        for text in [hello_ok, hub.state.clone(), history, room::viewer_count(&hub.room, None)] {
            let _ = out.try_send(Out::Text(text)); // an empty queue takes the four
        }
        hub.next += 1;
        let id = hub.next;
        hub.sockets.push(Socket { id, out: Some(out), rate: RateLimit::default(), declared: None, ip, browser, token, removed: false, heard: None });
        Ok(id)
    }

    /// Something came from the Viewer socket `id`.
    fn alive(&self, id: u64) {
        if let Some(socket) = self.hub.lock().unwrap().sockets.iter_mut().find(|socket| socket.id == id) {
            socket.heard = Some(Instant::now());
        }
    }

    /// In a full Live, the place of a dead socket of this very browser: a page that changed network
    /// comes back within a second or two, while the socket it left still counts, and `FULL` is final
    /// to it. Its sockets are pinged now, and one that says nothing within `Limits::probe` leaves the
    /// room. A tab that is there answers and keeps its place, however quiet it was. True: worth asking
    /// to join again.
    async fn make_room(&self, browser: Option<&str>) -> bool {
        let Some(browser) = browser else { return false };
        let since = Instant::now();
        let mut asked = Vec::new();
        for socket in self.hub.lock().unwrap().sockets.iter_mut().filter(|s| !s.removed && s.heard.is_some() && s.browser.as_deref() == Some(browser)) {
            socket.send(Out::Ping);
            asked.push(socket.id);
        }
        if asked.is_empty() {
            return false;
        }
        tokio::time::sleep(self.limits.probe).await;
        let mut hub = self.hub.lock().unwrap();
        let Some(dead) = hub.sockets.iter_mut().find(|s| !s.removed && asked.contains(&s.id) && s.heard.is_some_and(|at| at < since)) else {
            // It may have left by itself meanwhile.
            return asked.iter().any(|id| !hub.sockets.iter().any(|s| s.id == *id && !s.removed));
        };
        (dead.removed, dead.out) = (true, None);
        self.changed(&mut hub);
        true
    }

    fn leave(self: &Arc<Shared>, id: u64) {
        let mut hub = self.hub.lock().unwrap();
        let Some(at) = hub.sockets.iter().position(|socket| socket.id == id) else { return };
        let gone = hub.sockets.remove(at);
        self.changed(&mut hub);
        let Some(tab) = gone.declared.map(|d| d.tab) else { return };
        if hub.sockets.iter().any(|socket| socket.declared.as_ref().is_some_and(|d| d.tab == tab)) {
            return;
        }
        let Some(sessions) = hub.sessions.iter_mut().find(|s| s.tab == tab) else { return };
        sessions.alone = Some(Instant::now());
        let (shared, wait) = (Arc::downgrade(self), self.limits.alone);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(shared) = shared.upgrade() {
                shared.cut_alone(&tab);
            }
        });
    }

    /// The tab's WHEP sessions end when it has had no socket for `Limits::alone`.
    fn cut_alone(&self, tab: &str) {
        let mut hub = self.hub.lock().unwrap();
        if hub.sessions.iter().any(|s| s.tab == tab && s.alone.is_some_and(|since| since.elapsed() >= self.limits.alone)) {
            let cut = take_sessions(&mut hub.sessions, tab);
            cut_sessions(hub.media.as_ref(), cut);
        }
    }

    /// A Viewer's message: its `capabilities` (the Name gate passed), its `playback` report while it
    /// declares `watching` (issue #29), or its chat; anything else is ignored, and everything from a
    /// socket being removed. False when it sent too many or fell behind: its socket is to close.
    fn take(&self, id: u64, text: &str) -> bool {
        let mut hub = self.hub.lock().unwrap();
        let Some(index) = hub.sockets.iter().position(|socket| socket.id == id && !socket.removed) else { return true };
        let socket = &mut hub.sockets[index];
        if socket.out.is_none() || !socket.rate.allow(MESSAGES, MESSAGES_WINDOW, Instant::now()) {
            return false;
        }
        self.heard(&mut hub, index, text);
        true
    }

    fn heard(&self, hub: &mut Hub, index: usize, text: &str) {
        let id = hub.sockets[index].id;
        if let Some(report) = Report::parse(text) {
            if let Some(declared) = hub.sockets[index].declared.as_ref().filter(|d| d.watching) {
                let _ = self.commands.send(Command::Report { socket: id, tab: declared.tab.clone(), report });
            }
            return;
        }
        if let Some(said) = chat_send(text) {
            if let Some(text) = said {
                self.viewer_says(hub, index, text);
            }
            return;
        }
        let pinned = hub.sockets[index].declared.as_ref().map(|d| d.tab.clone());
        let Some(mut declared) = Declared::parse(text, &format!("c{id}")) else { return };
        // The page's tab is a constant for its life: a later one can't move what a Kick finds.
        if let Some(tab) = pinned {
            declared.tab = tab;
        }
        if let Some(sessions) = hub.sessions.iter_mut().find(|s| s.tab == declared.tab) {
            sessions.alone = None;
        }
        hub.sockets[index].declared = Some(declared);
        self.changed(hub);
    }

    /// When what the Viewers declare changed: the session hears it, every Viewer gets its `count`.
    /// A socket being removed is out of the room already.
    fn changed(&self, hub: &mut Hub) {
        let room: Vec<Declared> = hub.sockets.iter().filter(|socket| !socket.removed).filter_map(|socket| socket.declared.clone()).collect();
        if room == hub.room {
            return;
        }
        let _ = self.commands.send(Command::Room(room.clone()));
        hub.room = room;
        for socket in hub.sockets.iter_mut().filter(|socket| !socket.removed) {
            let count = room::viewer_count(&hub.room, socket.declared.as_ref().map(|d| d.tab.as_str()));
            socket.send(Out::Text(count));
        }
    }

    /// A Viewer's chat: only past the Name gate, under the name it declared, within its address's rate.
    fn viewer_says(&self, hub: &mut Hub, index: usize, text: String) {
        let socket = &hub.sockets[index];
        let Some(declared) = &socket.declared else { return };
        let (ip, name, tab) = (socket.ip, declared.name.clone(), declared.tab.clone());
        if allow(&mut hub.chat_rate, ip, room::CHAT_BURST, room::CHAT_WINDOW) {
            self.say(hub, ChatEntry { id: 0, at: 0, name, text, host: false, tab: Some(tab) });
        }
    }

    /// One chat message to every Viewer and the Host pages, kept for whoever joins later.
    fn say(&self, hub: &mut Hub, entry: ChatEntry) {
        hub.chat_id += 1;
        let entry = ChatEntry { id: hub.chat_id, at: epoch_ms(), ..entry };
        hub.chat.push_back(entry.clone());
        if hub.chat.len() > room::CHAT_HISTORY {
            hub.chat.pop_front();
        }
        let text = wire(&Event::Chat(entry.for_viewers()));
        for socket in hub.sockets.iter_mut().filter(|socket| !socket.removed) {
            socket.send(Out::Text(text.clone()));
        }
        let _ = self.commands.send(Command::Chat(entry));
    }

    /// The Host page's Kick, Ban, Unban or chat.
    fn to_room(&self, hub: &mut Hub, request: ToRoom) {
        match request {
            ToRoom::Kick { id, ban } => self.kick(hub, &id, ban),
            ToRoom::Unban { id } => {
                let before = hub.bans.len();
                hub.bans.retain(|b| b.public.id != id);
                if hub.bans.len() != before {
                    self.tell_bans(hub);
                }
            }
            ToRoom::Say { text } => self.say(hub, ChatEntry { id: 0, at: 0, name: room::HOST_NAME.into(), text, host: true, tab: None }),
        }
    }

    fn tell_bans(&self, hub: &Hub) {
        let _ = self.commands.send(Command::Bans(hub.bans.iter().map(|b| b.public.clone()).collect()));
    }

    /// Every socket of the tab out now, with `removed`; their WHEP sessions cut; the Host pages hear
    /// `kicked`. A Ban also keeps the IP and the Browser mark out for the rest of the Live, and takes
    /// the same browser's other tabs; the IP alone takes nobody already in (a home network shares
    /// one). A tab with neither a socket nor a WHEP session left does nothing: one whose socket is
    /// gone may still be watching (`Sessions`).
    fn kick(&self, hub: &mut Hub, tab: &str, ban: bool) {
        let mut out: Vec<usize> = (0..hub.sockets.len()).filter(|&i| !hub.sockets[i].removed && hub.sockets[i].declared.as_ref().is_some_and(|d| d.tab == tab)).collect();
        let (name, ip) = if let Some(&first) = out.first() {
            (hub.sockets[first].declared.as_ref().map(|d| d.name.clone()).unwrap_or_default(), hub.sockets[first].ip)
        } else if let Some(left) = hub.sessions.iter().find(|s| s.tab == tab && !s.ids.is_empty()) {
            (left.name.clone(), left.ip)
        } else {
            return;
        };
        let mut tabs = vec![tab.to_string()];
        if ban {
            let left = hub.sessions.iter().find(|s| s.tab == tab).and_then(|s| s.browser.clone());
            let browser = out.iter().find_map(|&i| hub.sockets[i].browser.clone()).or(left);
            hub.bans.push(Ban { public: PublicBan { id: token(), name: name.clone(), at: epoch_ms() }, ip, browser: browser.clone() });
            if hub.bans.len() > MAX_BANS {
                hub.bans.remove(0);
            }
            self.tell_bans(hub);
            for (i, socket) in hub.sockets.iter().enumerate() {
                if socket.removed || out.contains(&i) || browser.is_none() || socket.browser != browser {
                    continue;
                }
                out.push(i);
                if let Some(other) = socket.declared.as_ref().map(|d| &d.tab)
                    && !tabs.contains(other)
                {
                    tabs.push(other.clone());
                }
            }
            for other in hub.sessions.iter().filter(|s| browser.is_some() && s.browser == browser) {
                if !tabs.contains(&other.tab) {
                    tabs.push(other.tab.clone());
                }
            }
        }
        for &i in &out {
            hub.sockets[i].removed = true;
            hub.sockets[i].send(Out::Removed(ban));
        }
        let cut: Vec<String> = tabs.iter().flat_map(|t| take_sessions(&mut hub.sessions, t)).collect();
        cut_sessions(hub.media.as_ref(), cut);
        let _ = self.commands.send(Command::Kicked { ids: tabs, name, ban });
        self.changed(hub);
    }

    /// A media offer to the hub. No hub, or nothing on air: 404, as a path not ready. Only with the
    /// token of an open Viewer past the Name gate, else 403 (the page tries again). A Viewer kicked
    /// while the hub answered gets its session cut.
    async fn whep(&self, token: &str, sdp: Vec<u8>) -> Whep {
        let media = self.hub.lock().unwrap().media.clone();
        let Some(media) = media else { return Whep::refused(StatusCode::NOT_FOUND) };
        if !self.admits(token) {
            return Whep::refused(StatusCode::FORBIDDEN);
        }
        let Ok(sdp) = String::from_utf8(sdp) else { return Whep::refused(StatusCode::BAD_REQUEST) };
        match media.offer(sdp).await {
            Ok(session) => {
                if !self.record_session(token, session.id.clone()) {
                    cut_sessions(Some(&media), vec![session.id]);
                    return Whep::refused(StatusCode::FORBIDDEN);
                }
                Whep { status: 201, sdp: Some(session.sdp), session: Some(session.id) }
            }
            Err(status) => Whep::refused(StatusCode::from_u16(status).ok().filter(|s| s.is_client_error() || s.is_server_error()).unwrap_or(StatusCode::BAD_GATEWAY)),
        }
    }

    /// Whether this is the token of an open Viewer socket past the Name gate.
    fn admits(&self, token: &str) -> bool {
        self.hub.lock().unwrap().of_token(token).is_some()
    }

    /// A WHEP session under the tab whose socket has this token, for a Kick; a tab's ninth is cut, and
    /// those of a tab too many. False when the token admits nobody any more.
    fn record_session(&self, token: &str, session: String) -> bool {
        let mut hub = self.hub.lock().unwrap();
        let Some((socket, declared)) = hub.of_token(token) else { return false };
        let mut now = Sessions { tab: declared.tab.clone(), name: declared.name.clone(), ip: socket.ip, browser: socket.browser.clone(), ids: Vec::new(), alone: None };
        now.ids = take_sessions(&mut hub.sessions, &now.tab);
        now.ids.push(session);
        let extra = now.ids.len().saturating_sub(SESSIONS_PER_TAB);
        let mut cut: Vec<String> = now.ids.drain(..extra).collect();
        hub.sessions.push(now);
        if hub.sessions.len() > MAX_TABS {
            cut.extend(hub.sessions.remove(0).ids);
        }
        cut_sessions(hub.media.as_ref(), cut);
        true
    }

    /// A session the page hung up on: nothing left to cut.
    fn forget_session(&self, session: &str) {
        for sessions in &mut self.hub.lock().unwrap().sessions {
            sessions.ids.retain(|s| s != session);
        }
    }
}

impl Hub {
    /// The open Viewer socket past the Name gate whose token this is, and what it declared.
    fn of_token(&self, token: &str) -> Option<(&Socket, &Declared)> {
        let socket = self.sockets.iter().find(|socket| !token.is_empty() && same_secret(token, &socket.token) && !socket.removed)?;
        Some((socket, socket.declared.as_ref()?))
    }
}

fn take_sessions(by_tab: &mut Vec<Sessions>, tab: &str) -> Vec<String> {
    match by_tab.iter().position(|s| s.tab == tab) {
        Some(i) => by_tab.remove(i).ids,
        None => Vec::new(),
    }
}

/// Ends these WHEP sessions in the hub; one it no longer knows is done already.
fn cut_sessions(media: Option<&Handle>, sessions: Vec<String>) {
    if let Some(media) = media {
        for session in sessions {
            media.close(&session);
        }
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

/// A Viewer's WHEP offer, to the media hub (`Shared::whep`) with the `?token=` of its open Viewer socket;
/// the answer comes back with a `Location` under the Link secret. Past the address's signaling
/// rate, 429.
async fn offer(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path(secret): Path<String>, uri: Uri, body: Bytes) -> Response {
    if !shared.ours(&secret) {
        return not_found();
    }
    if !shared.signal(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    match shared.whep(query_token(&uri), body.to_vec()).await {
        Whep { status: 201, sdp: Some(sdp), session: Some(session) } => {
            let headers = [(header::CONTENT_TYPE, "application/sdp".to_string()), (header::LOCATION, format!("/{}/direct/{session}", shared.secret))];
            (StatusCode::CREATED, headers, sdp).into_response()
        }
        refused => StatusCode::from_u16(refused.status).unwrap_or(StatusCode::BAD_GATEWAY).into_response(),
    }
}

/// A Viewer leaving: its WHEP session ends in the hub.
async fn hang_up(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path((secret, session)): Path<(String, String)>) -> Response {
    if !shared.ours(&secret) || !media::valid_session(&session) {
        return not_found();
    }
    if !shared.signal(peer.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let media = shared.hub.lock().unwrap().media.clone();
    let Some(media) = media else { return not_found() };
    shared.forget_session(&session);
    media.close(&session);
    StatusCode::OK.into_response()
}

async fn socket(State(shared): State<Arc<Shared>>, ConnectInfo(peer): ConnectInfo<Peer>, Path(secret): Path<String>, upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Response {
    let (true, Ok(upgrade)) = (shared.ours(&secret), upgrade) else { return not_found() };
    if !shared.signal(peer.ip()) {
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
    let hello = tokio::time::timeout(HELLO_WAIT, ws.recv()).await;
    let Some(browser) = (match &hello {
        Ok(Some(Ok(Message::Text(t)))) => viewer_hello(t),
        _ => None,
    }) else {
        close(&mut ws, NO_HELLO).await;
        return;
    };
    let (out_tx, mut out) = mpsc::channel(QUEUE);
    let mut joined = shared.join(out_tx.clone(), ip, browser.clone());
    if matches!(joined, Err(Refused::Full)) && shared.make_room(browser.as_deref()).await {
        joined = shared.join(out_tx.clone(), ip, browser);
    }
    drop(out_tx);
    let id = match joined {
        Ok(id) => id,
        Err(Refused::Banned) => return remove(&mut ws, true).await,
        Err(Refused::Full) => return close(&mut ws, FULL).await,
    };
    shared.alive(id);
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
            shared.alive(id);
            match message {
                Message::Text(text) if !shared.take(id, &text) => return true,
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
    shared.leave(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Codec, State};
    use std::net::Ipv6Addr;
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
            let (_events, from_session) = mpsc::unbounded_channel();
            let (commands, _heard) = mpsc::unbounded_channel();
            let network = Network::limited(0, from_session, commands, Limits { on, ..Limits::default() }).await.unwrap();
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
        network.set_media(media.handle());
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
        let (_events, from_session) = mpsc::unbounded_channel();
        let (commands, _heard) = mpsc::unbounded_channel();
        let network = Network::limited(0, from_session, commands, Limits { request, ..Limits::default() }).await.unwrap();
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
        let (_events, from_session) = mpsc::unbounded_channel();
        let (commands, _heard) = mpsc::unbounded_channel();
        let network = Network::start(0, from_session, commands).await.unwrap();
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

        let (_events, from_session) = mpsc::unbounded_channel();
        let (commands, _heard) = mpsc::unbounded_channel();
        let network = Network::limited(0, from_session, commands, Limits { connections: 2, ..Limits::default() }).await.unwrap();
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
        for n in 0..=MESSAGES {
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
        let waiting = || network.shared.hub.lock().unwrap().sockets.first().map(|s| s.out.as_ref().map(|out| QUEUE - out.capacity()));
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
        let (_events, from_session) = mpsc::unbounded_channel();
        let (to_session, _commands) = mpsc::unbounded_channel();
        let network = Network::limited(0, from_session, to_session, Limits { probe: Duration::from_millis(1000), ..Limits::default() }).await.unwrap();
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
        assert_eq!(network.shared.hub.lock().unwrap().sockets.iter().filter(|s| !s.removed).count(), MAX_VIEWERS);
        tokio::spawn(async move { while let Some(Ok(_)) = back.next().await {} });
        assert_eq!(next(&mut hello("mine").await).await, serde_json::json!({ "close": FULL }), "and it holds it");
    }

    #[tokio::test]
    async fn a_viewer_that_gives_no_sign_of_life_leaves_the_room_and_one_that_only_answers_pings_stays() {
        let (_events, from_session) = mpsc::unbounded_channel();
        let (to_session, mut commands) = mpsc::unbounded_channel();
        let network = Network::limited(0, from_session, to_session, Limits { ping: Duration::from_millis(200), silent: Duration::from_millis(1000), ..Limits::default() }).await.unwrap();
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

    /// A listener with these limits and a hub streaming H.264 on loopback, FFmpeg's part played here.
    struct OnAir {
        network: Network,
        events: mpsc::UnboundedSender<Event>,
        commands: mpsc::UnboundedReceiver<Command>,
        video: crate::media::tests::Ffmpeg,
        ms: u64,
        _media: crate::media::Media,
    }

    impl OnAir {
        async fn new(limits: Limits) -> OnAir {
            use crate::media::{Ingest, Media, Settings};
            let (events, from_session) = mpsc::unbounded_channel();
            let (to_session, commands) = mpsc::unbounded_channel();
            let network = Network::limited(0, from_session, to_session.clone(), limits).await.unwrap();
            let ingest = Ingest::bind().unwrap();
            let ports = ingest.ports();
            let media = Media::start(Settings::loopback(), ingest, None, to_session).unwrap();
            network.set_media(media.handle());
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
        let mut air = OnAir::new(Limits { alone, ..Limits::default() }).await;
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
        let mut air = OnAir::new(Limits::default()).await;
        let (kicked, token) = air.socket("tab-kicked", "mark-1").await;
        let mut kicked_media = air.watch(&token).await;
        let (hidden, token) = air.socket("tab-hidden", "mark-2").await;
        let mut hidden_media = air.watch(&token).await;
        let (_seen, _) = air.socket("tab-seen", "mark-2").await;
        drop((kicked, hidden));
        while air.network.shared.hub.lock().unwrap().sockets.len() > 1 {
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
        let mut air = OnAir::new(Limits::default()).await;
        let (_ws, token) = air.socket("tab-oldest", "mark-1").await;
        let mut oldest = air.watch(&token).await;
        {
            let mut hub = air.network.shared.hub.lock().unwrap();
            for n in 1..MAX_TABS {
                hub.sessions.push(Sessions { tab: format!("t{n}"), name: String::new(), ip: IpAddr::V4(Ipv4Addr::LOCALHOST), browser: None, ids: Vec::new(), alone: None });
            }
        }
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
