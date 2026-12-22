//! The App's local listener (spec "The App's HTTP server", issue #26): on 127.0.0.1 only, it serves
//! the Host page and its control WebSocket, which carries live6ix's host protocol minus what
//! live-control added (invites, VPS rooms, Discord, Party). The Host page talks to the App directly.
//!
//! The page's address is `http://127.0.0.1:<port>/<page>#<key>`: `page` is the path the page reads
//! its id from, `key` the secret its `hello` carries, fresh for each run. Binding 127.0.0.1 keeps
//! every other machine out; the key keeps out another local program, and the Host and Origin checks
//! a web page in the browser (DNS rebinding, a cross-site WebSocket).
use crate::control::{Command, Event};
use crate::preview;
use crate::protocol::Incoming;
use crate::room::{self, ChatEntry, RateLimit, ToRoom};
use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The first message must come within this (LIMITS.md, `hello`).
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// One message (LIMITS.md): above it the socket closes with 1009.
const MAX_MESSAGE: usize = 1 << 20;
/// The close code of a wrong, old or malformed key: the page stops trying (page.js `hostClosed`).
const BAD_KEY: u16 = 4401;
/// How long `end` waits for the pages to get their `ended`.
const END_WAIT: Duration = Duration::from_secs(1);
/// `hello`'s `secret` (LIMITS.md).
const MAX_SECRET: usize = 128;
/// A `rejected` message's text.
const MAX_REJECTED: usize = 300;

/// The page's files (`server/public`), built into the App: the Release zip carries no page folder.
pub(crate) const FILES: &[(&str, &[u8])] = &[
    ("advice.js", include_bytes!("../../server/public/advice.js")),
    ("apple-touch-icon.png", include_bytes!("../../server/public/apple-touch-icon.png")),
    ("bitrate.js", include_bytes!("../../server/public/bitrate.js")),
    ("chat-panel.js", include_bytes!("../../server/public/chat-panel.js")),
    ("chat.js", include_bytes!("../../server/public/chat.js")),
    ("codecs.js", include_bytes!("../../server/public/codecs.js")),
    ("declared.js", include_bytes!("../../server/public/declared.js")),
    ("end-screen.js", include_bytes!("../../server/public/end-screen.js")),
    ("ended.js", include_bytes!("../../server/public/ended.js")),
    ("favicon-32.png", include_bytes!("../../server/public/favicon-32.png")),
    ("favicon-48.png", include_bytes!("../../server/public/favicon-48.png")),
    ("fold.js", include_bytes!("../../server/public/fold.js")),
    ("form.js", include_bytes!("../../server/public/form.js")),
    ("host-model.js", include_bytes!("../../server/public/host-model.js")),
    ("index.html", include_bytes!("../../server/public/index.html")),
    ("made-with-slint-dark.svg", include_bytes!("../../server/public/made-with-slint-dark.svg")),
    ("made-with-slint-light.svg", include_bytes!("../../server/public/made-with-slint-light.svg")),
    ("names.js", include_bytes!("../../server/public/names.js")),
    ("noble-secp256k1.js", include_bytes!("../../server/public/noble-secp256k1.js")),
    ("og.png", include_bytes!("../../server/public/og.png")),
    ("page.js", include_bytes!("../../server/public/page.js")),
    ("playback.js", include_bytes!("../../server/public/playback.js")),
    ("presence.js", include_bytes!("../../server/public/presence.js")),
    ("rendezvous.js", include_bytes!("../../server/public/rendezvous.js")),
    ("rendezvous.json", include_bytes!("../../server/public/rendezvous.json")),
    ("stats.js", include_bytes!("../../server/public/stats.js")),
    ("style.css", include_bytes!("../../server/public/style.css")),
    ("thumbnail.js", include_bytes!("../../server/public/thumbnail.js")),
    ("whep.js", include_bytes!("../../server/public/whep.js")),
    ("zoom.js", include_bytes!("../../server/public/zoom.js")),
];

pub(crate) fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// The running listener. Dropping it stops serving; `end` tells the pages first.
pub struct Local {
    addr: SocketAddr,
    shared: Arc<Shared>,
    server: JoinHandle<()>,
    forward: JoinHandle<()>,
}

struct Shared {
    port: u16,
    page: String,
    key: String,
    commands: mpsc::UnboundedSender<Command>,
    hub: Mutex<Hub>,
}

#[derive(Default)]
struct Hub {
    next: u64,
    pages: Vec<Page>,
    /// The visibility the session was last told: whether any page shows (`follow_visible`).
    shown: bool,
    /// The last of each, for a page that connects later (a reload, the Card's button).
    inventory: Option<String>,
    state: Option<String>,
    count: Option<String>,
    viewers: Option<String>,
    link: Option<String>,
    reach: Option<String>,
    /// This Live's last `bans`, and its last chat messages (issue #28): a page that joins gets both.
    bans: Option<String>,
    chat: VecDeque<ChatEntry>,
}

struct Page {
    id: u64,
    out: mpsc::UnboundedSender<Out>,
    /// Its tab shows: true from its join, then its own `visible`.
    visible: bool,
    /// Its chat messages: `room::CHAT_BURST` per `room::CHAT_WINDOW`, as live-control held each host page.
    chat: RateLimit,
}

enum Out {
    Text(String),
    /// The App ends: `ended`, then the socket closes.
    End,
}

impl Local {
    /// Binds 127.0.0.1:`port` (0: any free port) and serves until dropped or `end`ed. Each
    /// `events` goes to every Host page as its wire message; each page's message comes out of
    /// `commands`.
    pub async fn start(port: u16, events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>) -> std::io::Result<Local> {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared { port: addr.port(), page: page_id(), key: random_hex(32), commands, hub: Mutex::default() });
        let app = Router::new()
            .route("/{page}", get(host_page))
            .route("/static/{file}", get(static_file))
            .route("/api/ws/{page}", get(socket))
            .with_state(shared.clone());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let forward = tokio::spawn(forward(events, shared.clone()));
        Ok(Local { addr, shared, server, forward })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The Host page, with its key: what the App opens in the browser and the Card's button opens again.
    pub fn url(&self) -> String {
        format!("http://{}/{}#{}", self.addr, self.shared.page, self.shared.key)
    }

    /// End stream: every page gets `ended` (the App closed) and its socket closes, within `END_WAIT`.
    pub async fn end(self) {
        for page in &self.shared.hub.lock().unwrap().pages {
            let _ = page.out.send(Out::End);
        }
        let deadline = tokio::time::Instant::now() + END_WAIT;
        while !self.shared.hub.lock().unwrap().pages.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.server.abort();
        self.forward.abort();
    }
}

/// The page's id: 10 characters of `[a-z2-7]`, the shape page.js takes.
fn page_id() -> String {
    base32(10)
}

/// `chars` characters of `[a-z2-7]`, 5 random bits each (a byte's low 5 bits: 256 is a multiple of 32).
pub(crate) fn base32(chars: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    random_bytes(chars).iter().map(|b| ALPHABET[usize::from(b % 32)] as char).collect()
}

fn random_hex(bytes: usize) -> String {
    random_bytes(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    use ring::rand::SecureRandom;
    let mut b = vec![0u8; n];
    ring::rand::SystemRandom::new().fill(&mut b).expect("random numbers from the OS");
    b
}

/// What a page receives for `event`, and which of the kept messages it replaces; none for what
/// isn't a wire message (the headless stdout's lines). `state` carries `connected`: the App is
/// connected whenever its own page's socket is open.
fn wire(event: &Event) -> Option<(Option<&'static str>, String)> {
    let kept = match event {
        Event::Inventory(_) => Some("inventory"),
        Event::State(_) => Some("state"),
        Event::Count(_) => Some("count"),
        Event::Viewers { .. } => Some("viewers"),
        Event::Link { .. } => Some("link"),
        Event::Reach(_) => Some("reach"),
        Event::Bans { .. } => Some("bans"),
        Event::Stats { .. } | Event::ReplayResult { .. } | Event::Chat(_) | Event::Kicked { .. } => None,
        Event::Thumbnail(still) => return preview::to_page(still).map(|m| (None, serde_json::to_string(&m).expect("messages serialize"))),
        Event::ClipsFolder { .. } | Event::HostPage { .. } | Event::ToRoom(_) | Event::ParameterSets(_) => return None,
    };
    let mut value = serde_json::to_value(event).expect("events serialize");
    if let Event::State(_) = event {
        value["connected"] = Value::Bool(true);
    }
    Some((kept, value.to_string()))
}

async fn forward(mut events: mpsc::UnboundedReceiver<Event>, shared: Arc<Shared>) {
    while let Some(event) = events.recv().await {
        let Some((kept, text)) = wire(&event) else { continue };
        let mut hub = shared.hub.lock().unwrap();
        match kept {
            Some("inventory") => hub.inventory = Some(text.clone()),
            Some("state") => hub.state = Some(text.clone()),
            Some("count") => hub.count = Some(text.clone()),
            Some("viewers") => hub.viewers = Some(text.clone()),
            Some("link") => hub.link = Some(text.clone()),
            Some("bans") => hub.bans = Some(text.clone()),
            Some("reach") => hub.reach = Some(text.clone()),
            _ => {}
        }
        if let Event::Chat(entry) = &event {
            hub.chat.push_back(entry.clone());
            if hub.chat.len() > room::CHAT_HISTORY {
                hub.chat.pop_front();
            }
        }
        for page in &hub.pages {
            let _ = page.out.send(Out::Text(text.clone()));
        }
    }
}

impl Shared {
    /// Only a request addressed to this listener by its own address: a DNS name that resolves to
    /// 127.0.0.1 (rebinding) names another host.
    fn addressed(&self, headers: &HeaderMap) -> bool {
        headers.get(header::HOST).is_some_and(|h| h.as_bytes() == format!("127.0.0.1:{}", self.port).as_bytes())
    }

    /// A WebSocket from this listener's own page, or from no page at all (another program, which
    /// still needs the key); never from another site's page.
    fn same_origin(&self, headers: &HeaderMap) -> bool {
        headers.get(header::ORIGIN).is_none_or(|o| o.as_bytes() == format!("http://127.0.0.1:{}", self.port).as_bytes())
    }

    fn host_hello(&self, text: &str) -> bool {
        let Ok(m) = serde_json::from_str::<Value>(text) else { return false };
        let secret = m["secret"].as_str().unwrap_or_default();
        m["type"] == "hello" && m["role"] == "host" && secret.len() <= MAX_SECRET && same_secret(secret, &self.key)
    }

    /// A page joins: `hello_ok`, then what it missed (the bans and the chat too, even when empty),
    /// then everything as it comes. The App starts every page as visible (it says otherwise with `visible`).
    ///
    /// The session hears one visibility for all pages, as live-control combined them: shown while
    /// any page shows, so a tab left in the background doesn't stop the preview of the one in front.
    fn join(&self, page: mpsc::UnboundedSender<Out>) -> u64 {
        let mut hub = self.hub.lock().unwrap();
        let _ = page.send(Out::Text(r#"{"type":"hello_ok"}"#.into()));
        for kept in [&hub.inventory, &hub.state, &hub.count, &hub.viewers, &hub.link, &hub.reach].into_iter().flatten() {
            let _ = page.send(Out::Text(kept.clone()));
        }
        let bans = hub.bans.clone().unwrap_or_else(|| r#"{"type":"bans","bans":[]}"#.into());
        let history = serde_json::json!({ "type": "chat_history", "messages": hub.chat });
        for text in [bans, history.to_string()] {
            let _ = page.send(Out::Text(text));
        }
        hub.next += 1;
        let id = hub.next;
        hub.pages.push(Page { id, out: page, visible: true, chat: RateLimit::default() });
        self.follow_visible(&mut hub);
        id
    }

    /// The last shown page gone, nobody sees the preview.
    fn leave(&self, id: u64) {
        let mut hub = self.hub.lock().unwrap();
        hub.pages.retain(|page| page.id != id);
        self.follow_visible(&mut hub);
    }

    /// Tells the session whether any page shows, only when that changed.
    fn follow_visible(&self, hub: &mut Hub) {
        let shown = hub.pages.iter().any(|page| page.visible);
        if shown != hub.shown {
            hub.shown = shown;
            let _ = self.commands.send(Command::Visible(shown));
        }
    }

    /// A page's message as the session's command. A `configure` that doesn't parse is `rejected`;
    /// anything else the App doesn't take is ignored, an invalid `chat_send` too (a `rejected` would
    /// redraw the page's form), or one past the page's rate.
    fn take(&self, id: u64, text: &str) -> Result<(), String> {
        let command = match serde_json::from_str::<Incoming>(text) {
            Ok(Incoming::Configure { config }) => Command::Configure(config),
            Ok(Incoming::Start) => Command::Start,
            Ok(Incoming::Stop) => Command::Stop,
            Ok(Incoming::Quit) => Command::Quit,
            Ok(Incoming::RefreshInventory) => Command::RefreshInventory,
            Ok(Incoming::SaveReplay) => Command::SaveReplay,
            Ok(Incoming::ChooseClipsFolder) => Command::ChooseClipsFolder,
            Ok(Incoming::Visible { visible }) => {
                let mut hub = self.hub.lock().unwrap();
                if let Some(page) = hub.pages.iter_mut().find(|page| page.id == id) {
                    page.visible = visible;
                }
                self.follow_visible(&mut hub);
                return Ok(());
            }
            Ok(Incoming::Kick { id, ban }) if (1..=room::MAX_ID).contains(&id.chars().count()) => Command::ToRoom(ToRoom::Kick { id, ban }),
            Ok(Incoming::Unban { id }) if (1..=room::MAX_ID).contains(&id.chars().count()) => Command::ToRoom(ToRoom::Unban { id }),
            Ok(Incoming::ChatSend { text }) => {
                let Some(text) = room::clean_chat(&text) else { return Ok(()) };
                let mut hub = self.hub.lock().unwrap();
                let now = tokio::time::Instant::now();
                if !hub.pages.iter_mut().find(|page| page.id == id).is_some_and(|page| page.chat.allow(room::CHAT_BURST, room::CHAT_WINDOW, now)) {
                    return Ok(());
                }
                Command::ToRoom(ToRoom::Say { text })
            }
            Ok(Incoming::Kick { .. } | Incoming::Unban { .. } | Incoming::Other) => return Ok(()),
            Err(e) if serde_json::from_str::<Value>(text).is_ok_and(|m| m["type"] == "configure") => {
                return Err(serde_json::json!({ "type": "rejected", "message": format!("Settings refused: {e}").chars().take(MAX_REJECTED).collect::<String>() }).to_string());
            }
            Err(_) => return Ok(()),
        };
        let _ = self.commands.send(command);
        Ok(())
    }
}

/// Compared in a time that doesn't depend on where the two first differ.
pub(crate) fn same_secret(given: &str, key: &str) -> bool {
    given.len() == key.len() && given.bytes().zip(key.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

pub(crate) fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub(crate) fn file(name: &str, extra: &[(header::HeaderName, &'static str)]) -> Response {
    let Some((_, bytes)) = FILES.iter().find(|(n, _)| *n == name) else { return not_found() };
    let mut response = (*bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(name)));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for (name, value) in extra {
        headers.insert(name.clone(), HeaderValue::from_static(value));
    }
    response
}

/// A page's file under `/static/` (issue #82, live6ix's #143): kept by the browser and asked about
/// on every use (`no-cache`), answered 304 with no body to the tag it gave, so a page opened again
/// downloads none of its unchanged modules. The tag is the file's SHA-256: a new App's files get new
/// ones. Weak, as live6ix's, since the bytes are the same whatever encoding carries them. On the
/// Viewers' listener the files' URLs carry the Link secret, which the browser's cache then keeps:
/// accepted, as the secret is new on every launch and the page's URL is in the history anyway.
pub(crate) fn static_file_response(name: &str, request: &HeaderMap, extra: &[(header::HeaderName, &'static str)]) -> Response {
    use base64::Engine;
    let Some((_, bytes)) = FILES.iter().find(|(n, _)| *n == name) else { return not_found() };
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let tag = format!("\"{}\"", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest.as_ref()[..20]));
    let asked = request.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).map(str::trim).unwrap_or("");
    let known = asked == "*" || asked.split(',').any(|t| t.trim().trim_start_matches("W/") == tag);
    let mut response = if known { StatusCode::NOT_MODIFIED.into_response() } else { (*bytes).into_response() };
    let headers = response.headers_mut();
    if !known {
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(name)));
    }
    headers.insert(header::ETAG, HeaderValue::from_str(&format!("W/{tag}")).expect("base64 is a valid header"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    for (name, value) in extra {
        headers.insert(name.clone(), HeaderValue::from_static(value));
    }
    response
}

async fn host_page(State(shared): State<Arc<Shared>>, Path(page): Path<String>, headers: HeaderMap) -> Response {
    if !shared.addressed(&headers) || page != shared.page {
        return not_found();
    }
    let mut page = file("index.html", &[(header::X_FRAME_OPTIONS, "DENY"), (header::REFERRER_POLICY, "no-referrer")]);
    page.headers_mut().insert(header::CONTENT_SECURITY_POLICY, policy(&headers));
    page
}

/// The Host and Viewer page's Content-Security-Policy: only the App's own files and sockets, whatever a
/// Viewer's name or chat ever got into the page. `data:` is the Host page's thumbnail. The socket's
/// address is named too, from the request's `Host`: older Safari doesn't count `ws:` as `'self'`. An
/// IPv6 address can't be written in a policy, so there it is `ws:` to anywhere.
pub(crate) fn policy(request: &HeaderMap) -> HeaderValue {
    let host = request.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
    let socket = if host.starts_with('[') {
        " ws:".to_string()
    } else if !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b)) {
        format!(" ws://{host}")
    } else {
        String::new()
    };
    let policy = format!("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'{socket}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
    HeaderValue::from_str(&policy).expect("plain ASCII")
}

async fn static_file(State(shared): State<Arc<Shared>>, Path(name): Path<String>, headers: HeaderMap) -> Response {
    if !shared.addressed(&headers) {
        return not_found();
    }
    static_file_response(&name, &headers, &[])
}

async fn socket(State(shared): State<Arc<Shared>>, Path(page): Path<String>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    if !shared.addressed(&headers) || page != shared.page {
        return not_found();
    }
    if !shared.same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade.max_message_size(MAX_MESSAGE).max_frame_size(MAX_MESSAGE).on_upgrade(move |ws| run_page(ws, shared))
}

pub(crate) async fn close(ws: &mut (impl SinkExt<Message> + Unpin), code: u16) {
    let _ = ws.send(Message::Close(Some(CloseFrame { code, reason: "".into() }))).await;
}

/// One Host page's socket, from its `hello` until either side closes or the App ends.
async fn run_page(mut ws: WebSocket, shared: Arc<Shared>) {
    let hello = tokio::time::timeout(HELLO_WAIT, ws.recv()).await;
    if !matches!(&hello, Ok(Some(Ok(Message::Text(t)))) if shared.host_hello(t)) {
        close(&mut ws, BAD_KEY).await;
        return;
    }
    let (out_tx, mut out) = mpsc::unbounded_channel();
    let id = shared.join(out_tx);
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
                Some(Ok(Message::Text(text))) => {
                    if let Err(rejected) = shared.take(id, &text)
                        && sink.send(Message::Text(rejected.into())).await.is_err()
                    {
                        break;
                    }
                }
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
    use crate::protocol::{Source, StreamState};
    use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    async fn started() -> (Local, mpsc::UnboundedSender<Event>, mpsc::UnboundedReceiver<Command>) {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (commands, commands_rx) = mpsc::unbounded_channel();
        (Local::start(0, events, commands).await.unwrap(), events_tx, commands_rx)
    }

    /// The URL's parts: the page's path and its key.
    fn parts(local: &Local) -> (String, String) {
        let url = local.url();
        let rest = url.strip_prefix(&format!("http://{}/", local.addr())).expect("the listener's own address");
        let (page, key) = rest.split_once('#').expect("the key in the fragment");
        (page.to_string(), key.to_string())
    }

    /// A bare HTTP/1.1 GET with these headers; the status line's code.
    async fn get(addr: SocketAddr, path: &str, host: &str) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        tcp.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut text = Vec::new();
        tcp.read_to_end(&mut text).await.unwrap();
        let text = String::from_utf8_lossy(&text).into_owned();
        (text[9..12].parse().unwrap(), text)
    }

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    async fn connect(local: &Local, origin: Option<&str>) -> Result<Ws, tungstenite::Error> {
        let (page, _) = parts(local);
        let mut request = format!("ws://{}/api/ws/{page}", local.addr()).into_client_request().unwrap();
        if let Some(origin) = origin {
            request.headers_mut().insert("Origin", origin.parse().unwrap());
        }
        tokio_tungstenite::connect_async(request).await.map(|(ws, _)| ws)
    }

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

    async fn hello(local: &Local) -> Ws {
        let mut ws = connect(local, Some(&format!("http://{}", local.addr()))).await.unwrap();
        send(&mut ws, &fixture("hello-host").replace("HOST_KEY", &parts(local).1)).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "hello_ok" }));
        ws
    }

    /// Every address this machine has on an interface other than loopback, as far as the OS's route
    /// to an outside address says (no packet is sent), and 127.0.0.2, which Linux and Windows route
    /// to loopback too: none of them is 127.0.0.1. Only 127.0.0.2 on Windows, where a test opens no
    /// socket outside loopback (`interfaces`) and host-page-e2e.mjs tries the others.
    fn other_addresses() -> Vec<std::net::IpAddr> {
        let mut addresses = Vec::new();
        if cfg!(not(windows))
            && let Ok(udp) = std::net::UdpSocket::bind("0.0.0.0:0")
            && udp.connect("192.0.2.1:9").is_ok()
            && let Ok(addr) = udp.local_addr()
            && !addr.ip().is_loopback()
        {
            addresses.push(addr.ip());
        }
        if cfg!(any(target_os = "linux", windows)) {
            addresses.push(std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)));
        }
        addresses
    }

    #[tokio::test]
    async fn the_listener_binds_127_0_0_1_only_and_refuses_every_other_address() {
        let (local, _events, _commands) = started().await;
        assert_eq!(local.addr().ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST));
        let port = local.addr().port();
        let others = other_addresses();
        assert!(!others.is_empty(), "no other address to try on this machine");
        for ip in others {
            let refused = tokio::net::TcpStream::connect((ip, port)).await;
            assert!(refused.is_err(), "{ip}:{port} took the connection");
        }
        let (page, _) = parts(&local);
        assert_eq!(get(local.addr(), &format!("/{page}"), &local.addr().to_string()).await.0, 200, "127.0.0.1 is served");
    }

    #[tokio::test]
    async fn the_host_page_and_its_files_are_served_under_its_own_name_only() {
        let (local, _events, _commands) = started().await;
        let (page, key) = parts(&local);
        assert!(page.len() == 10 && page.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)), "page.js's id: {page}");
        assert!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()), "{key}");
        let host = local.addr().to_string();
        let (status, text) = get(local.addr(), &format!("/{page}"), &host).await;
        assert_eq!(status, 200);
        assert!(text.contains("text/html") && text.contains(r#"<script type="module" src="/static/page.js">"#), "{}", &text[..300.min(text.len())]);
        assert!(text.contains(&format!("content-security-policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self' ws://{host}; ")), "{}", &text[..600.min(text.len())]);
        let (status, text) = get(local.addr(), "/static/page.js", &host).await;
        assert!(status == 200 && text.contains("text/javascript"));
        assert_eq!(get(local.addr(), "/abcdefghij", &host).await.0, 404, "another page's name");
        assert_eq!(get(local.addr(), "/static/nothing.js", &host).await.0, 404);
        assert_eq!(get(local.addr(), &format!("/{page}"), &format!("evil.example:{}", local.addr().port())).await.0, 404, "a rebound name");
    }

    #[test]
    fn a_static_file_answers_304_to_its_own_tag_only() {
        let header = |name: &str, value: &str| {
            let mut h = HeaderMap::new();
            h.insert(axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap());
            h
        };
        let first = static_file_response("page.js", &HeaderMap::new(), &[]);
        assert_eq!(first.status(), 200);
        assert_eq!(first.headers()[header::CACHE_CONTROL], "no-cache");
        assert_eq!(first.headers()[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
        let tag = first.headers()[header::ETAG].to_str().unwrap().to_string();
        let bare = tag.trim_start_matches("W/").to_string();
        for sent in [tag.as_str(), bare.as_str(), &format!("\"other\", {bare}"), "*"] {
            let again = static_file_response("page.js", &header("if-none-match", sent), &[]);
            assert_eq!(again.status(), 304, "{sent}");
            assert_eq!(again.headers()[header::ETAG], tag.as_str());
            assert!(again.headers().get(header::CONTENT_TYPE).is_none());
        }
        assert_eq!(static_file_response("page.js", &header("if-none-match", "\"other\""), &[]).status(), 200);
        assert_ne!(static_file_response("form.js", &HeaderMap::new(), &[]).headers()[header::ETAG], tag.as_str(), "each file its own");
        assert_eq!(static_file_response("nothing.js", &header("if-none-match", "*"), &[]).status(), 404);
    }

    #[tokio::test]
    async fn the_host_page_itself_is_not_kept() {
        let (local, _events, _commands) = started().await;
        let (page, _) = parts(&local);
        let (status, text) = get(local.addr(), &format!("/{page}"), &local.addr().to_string()).await;
        assert!(status == 200 && text.to_ascii_lowercase().contains("cache-control: no-store"), "{}", &text[..300.min(text.len())]);
        let (status, text) = get(local.addr(), "/static/page.js", &local.addr().to_string()).await;
        assert!(status == 200 && text.to_ascii_lowercase().contains("cache-control: no-cache"));
    }

    #[test]
    fn every_file_of_the_page_is_built_in() {
        let dir = format!("{}/../server/public", env!("CARGO_MANIFEST_DIR"));
        let mut on_disk: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        on_disk.sort();
        let built_in: Vec<String> = FILES.iter().map(|(n, _)| n.to_string()).collect();
        assert_eq!(built_in, on_disk);
    }

    #[tokio::test]
    async fn a_wrong_key_or_another_sites_page_is_refused() {
        let (local, _events, mut commands) = started().await;
        let mut ws = connect(&local, None).await.unwrap();
        send(&mut ws, &fixture("hello-host").replace("HOST_KEY", "wrong")).await;
        assert_eq!(next(&mut ws).await, serde_json::json!({ "close": BAD_KEY }));
        assert!(connect(&local, Some("http://evil.example")).await.is_err(), "another site's page");
        assert!(commands.try_recv().is_err(), "nothing reached the session");
    }

    #[tokio::test]
    async fn a_page_gets_what_it_missed_then_each_event_and_its_messages_are_commands() {
        let (local, events, mut commands) = started().await;
        let inventory: crate::protocol::Inventory = serde_json::from_str(&fixture("inventory")).unwrap();
        let state: crate::protocol::State = serde_json::from_str(&fixture("state")).unwrap();
        events.send(Event::Inventory(inventory)).unwrap();
        events.send(Event::State(state.clone())).unwrap();
        events.send(Event::ClipsFolder { path: "C:\\clips".into() }).unwrap();
        let link: Value = serde_json::from_str(&fixture("link")).unwrap();
        events.send(Event::Link { url: link["url"].as_str().unwrap().into() }).unwrap();
        let lan = crate::reach::Link { path: crate::reach::Path::Lan, url: link["url"].as_str().unwrap().into() };
        let reach = crate::reach::State { reach: crate::reach::Scope::Lan, text: crate::reach::LAN_TEXT.into(), step: crate::reach::LAN_STEP.into(), tried: vec![], links: vec![lan], checks: None };
        events.send(Event::Reach(reach)).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut ws = hello(&local).await;
        assert_eq!(next(&mut ws).await["type"], "inventory");
        let mut wire: Value = serde_json::from_str(&fixture("state")).unwrap();
        wire["connected"] = Value::Bool(true);
        assert_eq!(next(&mut ws).await, wire, "the state, with the App connected");
        assert_eq!(next(&mut ws).await, link, "the viewer link, for the link field");
        let reach = next(&mut ws).await;
        assert_eq!((&reach["type"], &reach["text"], &reach["links"][0]["url"]), (&"reach".into(), &"Only people on this Wi-Fi can watch".into(), &link["url"]), "the Reach, for the text by the link");
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "bans", "bans": [] }), "no ban yet");
        assert_eq!(next(&mut ws).await, serde_json::json!({ "type": "chat_history", "messages": [] }));
        assert_eq!(commands.recv().await, Some(Command::Visible(true)), "a page starts visible");
        events.send(Event::State(crate::protocol::State { state: StreamState::Stopped, ..state })).unwrap();
        assert_eq!(next(&mut ws).await["state"], "stopped", "no clips_folder line in between");
        send(&mut ws, &fixture("configure")).await;
        let Some(Command::Configure(config)) = commands.recv().await else { panic!("configure") };
        assert_eq!(config.source, Source::Window { id: "0x000A12F4".into() });
        for (message, command) in [("start", Command::Start), ("stop", Command::Stop), ("visible", Command::Visible(false)), ("refresh_inventory", Command::RefreshInventory), ("save_replay", Command::SaveReplay), ("choose_clips_folder", Command::ChooseClipsFolder), ("quit", Command::Quit)] {
            send(&mut ws, &fixture(message)).await;
            assert_eq!(commands.recv().await, Some(command), "{message}");
        }
        send(&mut ws, r#"{"type":"configure","config":{"codec":"vp9"}}"#).await;
        let rejected = next(&mut ws).await;
        assert!(rejected["type"] == "rejected" && rejected["message"].as_str().unwrap().starts_with("Settings refused: "), "{rejected}");
        assert!(commands.try_recv().is_err(), "the bad configure didn't reach the session");
    }

    /// Kick, Ban, Unban and the Host page's chat go to the room through the session (issue #28); a
    /// page that joins gets the bans and the chat so far.
    #[tokio::test]
    async fn the_rooms_messages_go_to_the_room_and_a_joining_page_gets_the_bans_and_the_chat() {
        let (local, events, mut commands) = started().await;
        let mut ws = hello(&local).await;
        assert_eq!(commands.recv().await, Some(Command::Visible(true)));
        send(&mut ws, &fixture("kick")).await;
        assert_eq!(commands.recv().await, Some(Command::ToRoom(ToRoom::Kick { id: "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into(), ban: true })));
        send(&mut ws, &fixture("unban")).await;
        assert_eq!(commands.recv().await, Some(Command::ToRoom(ToRoom::Unban { id: "Vh2sY0rQ8m1xL4bT9cN6pW3eK7aZ5dF2gH8jR1uI0oE".into() })));
        for bad in [r#"{"type":"kick","id":"","ban":false}"#.to_string(), format!(r#"{{"type":"kick","id":"{}","ban":false}}"#, "x".repeat(65)), r#"{"type":"kick","id":"a"}"#.into(), r#"{"type":"chat_send","text":" \n "}"#.into(), format!(r#"{{"type":"chat_send","text":"{}"}}"#, "x".repeat(301))] {
            send(&mut ws, &bad).await;
        }
        send(&mut ws, r#"{"type":"chat_send","text":" que\njogada "}"#).await;
        assert_eq!(commands.recv().await, Some(Command::ToRoom(ToRoom::Say { text: "que jogada".into() })), "the invalid ones dropped without a word, this one cleaned");
        for _ in 0..room::CHAT_BURST {
            send(&mut ws, &fixture("chat_send")).await;
        }
        send(&mut ws, &fixture("stop")).await;
        for _ in 1..room::CHAT_BURST {
            assert!(matches!(commands.recv().await, Some(Command::ToRoom(ToRoom::Say { .. }))));
        }
        assert_eq!(commands.recv().await, Some(Command::Stop), "the page's sixth in 5 s dropped");
        let chat = ChatEntry { id: 1, at: 2, name: "Dalua".into(), text: "oi".into(), host: false, tab: Some("t".into()) };
        events.send(Event::Chat(chat)).unwrap();
        events.send(Event::Bans { bans: vec![room::PublicBan { id: "b".into(), name: "Dalua".into(), at: 3 }] }).unwrap();
        events.send(Event::Kicked { ids: vec!["t".into()], name: "Dalua".into(), ban: true }).unwrap();
        events.send(Event::ToRoom(ToRoom::Unban { id: "b".into() })).unwrap();
        let mut seen = Vec::new();
        while seen.len() < 3 {
            let m = next(&mut ws).await;
            let at_join = m["type"] == "chat_history" || m["bans"] == serde_json::json!([]);
            if !at_join {
                seen.push(m);
            }
        }
        assert_eq!(seen.iter().map(|m| m["type"].as_str().unwrap()).collect::<Vec<_>>(), ["chat", "bans", "kicked"], "and never the room's request");
        assert_eq!(seen[0]["tab"], "t", "the Host page sees whose message it is");
        let mut late = hello(&local).await;
        let mut kept = Vec::new();
        while kept.len() < 2 {
            let m = next(&mut late).await;
            if m["type"] == "bans" || m["type"] == "chat_history" {
                kept.push(m);
            }
        }
        assert_eq!(kept[0]["bans"][0]["name"], "Dalua");
        assert_eq!(kept[1]["messages"], serde_json::json!([{ "id": 1, "at": 2, "name": "Dalua", "text": "oi", "tab": "t" }]));
    }

    /// Two Host tabs (the Card's button opens a second one): the session hears one visibility, shown
    /// while any tab shows (review B1 of #43).
    #[tokio::test]
    async fn the_preview_stays_while_any_page_shows() {
        let (local, _events, mut commands) = started().await;
        let mut front = hello(&local).await;
        assert_eq!(commands.recv().await, Some(Command::Visible(true)));
        let mut back = hello(&local).await;
        send(&mut back, &fixture("visible")).await;
        send(&mut back, &fixture("start")).await;
        assert_eq!(commands.recv().await, Some(Command::Start), "neither the second join nor the hidden tab told the session anything");
        send(&mut front, &fixture("visible")).await;
        assert_eq!(commands.recv().await, Some(Command::Visible(false)), "no tab shows");
        send(&mut back, r#"{"type":"visible","visible":true}"#).await;
        assert_eq!(commands.recv().await, Some(Command::Visible(true)));
        front.close(None).await.unwrap();
        send(&mut back, &fixture("stop")).await;
        assert_eq!(commands.recv().await, Some(Command::Stop), "the hidden tab leaving changes nothing");
        drop(back);
        assert_eq!(commands.recv().await, Some(Command::Visible(false)), "the last shown tab left");
    }

    #[tokio::test]
    async fn the_end_tells_every_page_the_app_closed() {
        let (local, _events, mut commands) = started().await;
        let mut ws = hello(&local).await;
        local.end().await;
        let mut last = next(&mut ws).await;
        while last["type"] == "bans" || last["type"] == "chat_history" {
            last = next(&mut ws).await;
        }
        assert_eq!(last, serde_json::from_str::<Value>(&fixture("ended")).unwrap());
        assert_eq!(next(&mut ws).await, serde_json::json!({ "close": 1000 }));
        assert_eq!(commands.recv().await, Some(Command::Visible(true)));
        assert_eq!(commands.recv().await, Some(Command::Visible(false)), "no page left");
    }
}
