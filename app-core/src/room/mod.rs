//! The room (issue #28): who is in this Live, with no server. The Viewers past the Name gate, the
//! Live chat (kept in memory for the Live), Kick and Ban, and the limits: 15 Viewers per Live,
//! signaling and chat rate-limited per address. A Ban matches the IP or the Browser mark only, so
//! changing network or browser gets past it (accepted for v1). WHEP takes only the token of an open
//! Viewer socket past the Name gate, so a Kick or a Ban cuts the media too, not only the page's
//! goodwill.
//!
//! The room takes its Viewers from either transport: the Viewer socket (`network`), or the Punched
//! path's data channel (`channel`, issue #33), which carries the same messages. One room, one limit,
//! one chat, the same bans and rate limits. The Host pages (`local`) take part in it too: they hear the
//! chat, the bans and the kicks, and kick, ban, unban and chat. All of it is behind one lock, so
//! everyone hears it in one order and a page that joins misses nothing. The three only carry messages,
//! pings and closes. The session hears what decides On air: `Command::Room` and `Command::Report`.
//!
//! What follows from the Viewers' `capabilities` (Auto's Audience, the counts, the lists) and how a
//! name or a chat text is cleaned are pure rules, apart (`rules`).
mod rules;

pub use rules::{Declared, RateLimit, audience, host_count, viewers};
use rules::{CHAT_BURST, CHAT_HISTORY, CHAT_WINDOW, ChatEntry, HOST_NAME, MAX_ID, PublicBan, Said, clean_chat, viewer_count};

use crate::control::{Command, Event};
use crate::local::{random_bytes, same_secret};
use crate::media::{Handle, Session};
use crate::protocol::{self, StreamState};
use crate::reports::Report;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// The first message must come within this (LIMITS.md, `hello`).
pub(crate) const HELLO_WAIT: Duration = Duration::from_secs(5);
/// Viewers in one Live (live6ix's `maxViewers`): the 16th socket closes with `FULL`, which the
/// Viewer page says in plain words.
pub const MAX_VIEWERS: usize = 15;
/// Signaling per address: WHEP offers and hang-ups and Viewer sockets opened, together, in
/// `SIGNALING_WINDOW` (live6ix's `directPerMinute`); more get an empty 429.
pub const SIGNALING: usize = 120;
pub const SIGNALING_WINDOW: Duration = Duration::from_secs(60);
/// Bans kept for the Live; the oldest goes first.
pub const MAX_BANS: usize = 100;
/// WHEP sessions kept per tab, for a Kick to cut: a page holds one at a time, and the one it left may
/// still be there when it connects again, so a third means the oldest is over, and it is cut. Tabs kept:
/// the least recent goes.
const SESSIONS_PER_TAB: usize = 2;
const MAX_TABS: usize = 256;
// All the Viewers of a full Live at their most still leave each other room in the media hub, beside the
// Punched path's share.
const _: () = assert!(MAX_VIEWERS * SESSIONS_PER_TAB <= crate::media::MAX_PEERS - crate::media::MAX_PUNCHED);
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
pub(crate) const MESSAGES: usize = 100;
const MESSAGES_WINDOW: Duration = Duration::from_secs(10);
/// How long `end` waits for the Viewers to get their `ended`.
const END_WAIT: Duration = Duration::from_secs(1);
/// How long a tab's WHEP sessions go on with no Viewer socket: the page keeps the video through a
/// reconnection (its waits are 1, 2, 4 and 8 s), but someone in no list, whom no Kick shows, isn't
/// left watching.
const ALONE: Duration = Duration::from_secs(20);
/// How long a Viewer has to answer a ping when its own browser asks to come in and the Live is full
/// (`Room::make_room`).
const PROBE: Duration = Duration::from_secs(3);

/// The room's waits: the App's (`default`), or a test's shorter ones.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub alone: Duration,
    pub probe: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { alone: ALONE, probe: PROBE }
    }
}

/// The room, cheap to clone: both listeners and the media hub hold it.
#[derive(Clone)]
pub struct Room(Arc<Shared>);

/// A Viewer's place in the room, held by its transport for as long as the Viewer is there. Dropped, the
/// Viewer is out, whatever ended the transport.
pub(crate) struct Seat {
    room: Room,
    id: u64,
}

/// A Host page's place in the room, and what it asks of it. Dropped, the page is out.
pub(crate) struct HostSeat {
    room: Room,
    id: u64,
}

struct Shared {
    commands: mpsc::UnboundedSender<Command>,
    limits: Limits,
    hub: Mutex<Hub>,
}

struct Hub {
    next: u64,
    sockets: Vec<Socket>,
    pages: Vec<Page>,
    /// The Viewers' `state` (`viewer_state`), as last sent.
    state: String,
    /// The media hub WHEP goes to, once it runs (`Room::set_media`).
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

/// A Viewer's socket, or its data channel.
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
    /// When something last came from it (`Seat::alive`).
    heard: Instant,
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

/// A Host page.
struct Page {
    id: u64,
    tell: Box<dyn Fn(String) + Send>,
    /// Its chat messages: `CHAT_BURST` per `CHAT_WINDOW`, as live-control held each host page.
    chat: RateLimit,
}

/// What the room sends one Viewer, whichever its transport. Its queue ends when it fell behind or lost its
/// place to its own browser: it closes with `BUSY`.
pub(crate) enum Out {
    Text(String),
    /// Whether it is still there: a ping now, which the browser answers by itself (`Seat::alive`).
    Ping,
    /// The Live ends: `ended`, then the socket closes.
    End,
    /// Kicked (`false`) or banned (`true`): `removed`, then the socket closes with `REMOVED`.
    Removed(bool),
}

/// Why a Viewer can't join.
#[derive(Debug)]
pub(crate) enum Refused {
    Banned,
    Full,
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
    (m["type"] == "chat_send").then(|| m["text"].as_str().and_then(clean_chat))
}

/// Whether a `kick`'s or an `unban`'s `id` is one the App could have given (LIMITS.md).
fn names_one(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.chars().count())
}

/// The `bans` message (bans.json).
fn bans(bans: &[Ban]) -> String {
    serde_json::json!({ "type": "bans", "bans": bans.iter().map(|b| &b.public).collect::<Vec<_>>() }).to_string()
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

impl Room {
    /// This Live's room, empty. The session's `events` give the Viewers their `state` and the media hub
    /// what is on air; the session hears the Viewers' declarations and reports in `commands`.
    pub fn start(events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>) -> Room {
        Room::limited(events, commands, Limits::default())
    }

    pub(crate) fn limited(events: mpsc::UnboundedReceiver<Event>, commands: mpsc::UnboundedSender<Command>, limits: Limits) -> Room {
        let hub = Hub {
            next: 0,
            sockets: Vec::new(),
            pages: Vec::new(),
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
        let room = Room(Arc::new(Shared { commands, limits, hub: Mutex::new(hub) }));
        tokio::spawn(room.clone().follow(events));
        room
    }

    fn hub(&self) -> MutexGuard<'_, Hub> {
        self.0.hub.lock().unwrap()
    }

    /// The media hub the Viewers' WHEP goes to, and which hears what is on air from the session's
    /// `state` events. Until it is set, WHEP is 404.
    pub fn set_media(&self, media: Handle) {
        self.hub().media = Some(media);
    }

    async fn follow(self, mut events: mpsc::UnboundedReceiver<Event>) {
        while let Some(event) = events.recv().await {
            let mut hub = self.hub();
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
                Event::ParameterSets(sets) => {
                    if let Some(media) = &hub.media {
                        media.parameter_sets(sets);
                    }
                }
                _ => {}
            }
        }
    }

    /// End stream: every Viewer gets `ended` (the App closed) and its socket closes, within `END_WAIT`.
    pub(crate) async fn end(&self) {
        for socket in &mut self.hub().sockets {
            socket.send(Out::End);
        }
        let deadline = Instant::now() + END_WAIT;
        while !self.hub().sockets.is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// One more signaling request from `ip`; false past its rate.
    pub(crate) fn signal(&self, ip: IpAddr) -> bool {
        allow(&mut self.hub().signaling, ip, SIGNALING, SIGNALING_WINDOW)
    }

    /// A Viewer past its `hello` joins from `ip`: `hello_ok` with its WHEP token, the `state`, the chat so
    /// far and the `count` come on `out`, then what the room sends it. Refused when a ban matches its IP or
    /// Browser mark, or when the Live is full. The answer comes at once, but for a browser that is in a
    /// full Live already: that one waits while the room finds out whether it still is (`make_room`).
    pub(crate) async fn join(&self, out: mpsc::Sender<Out>, ip: IpAddr, browser: Option<String>) -> Result<Seat, Refused> {
        let joined = self.sit(out.clone(), ip, browser.clone());
        if matches!(joined, Err(Refused::Full)) && self.make_room(browser.as_deref()).await {
            return self.sit(out, ip, browser);
        }
        joined
    }

    fn sit(&self, out: mpsc::Sender<Out>, ip: IpAddr, browser: Option<String>) -> Result<Seat, Refused> {
        let mut hub = self.hub();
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
        for text in [hello_ok, hub.state.clone(), history, viewer_count(&hub.room, None)] {
            let _ = out.try_send(Out::Text(text)); // an empty queue takes the four
        }
        hub.next += 1;
        let id = hub.next;
        hub.sockets.push(Socket { id, out: Some(out), rate: RateLimit::default(), declared: None, ip, browser, token, removed: false, heard: Instant::now() });
        Ok(Seat { room: self.clone(), id })
    }

    /// A Host page joins: `bans` and `chat_history` (even when empty), then `chat`, `bans` and `kicked` as
    /// they come, with nothing lost or doubled between the two. `tell` is called under the room's lock: it
    /// only queues.
    pub(crate) fn host_joins(&self, tell: impl Fn(String) + Send + 'static) -> HostSeat {
        let mut hub = self.hub();
        tell(bans(&hub.bans));
        tell(serde_json::json!({ "type": "chat_history", "messages": hub.chat }).to_string());
        hub.next += 1;
        let id = hub.next;
        hub.pages.push(Page { id, tell: Box::new(tell), chat: RateLimit::default() });
        HostSeat { room: self.clone(), id }
    }

    /// In a full Live, the place of a dead socket of this very browser: a page that changed network
    /// comes back within a second or two, while the socket (or the data channel) it left still counts, and
    /// `FULL` is final to it. Its sockets are pinged now, and one that says nothing within `Limits::probe`
    /// leaves the room. A tab that is there answers and keeps its place, however quiet it was. True: worth
    /// trying to sit again.
    async fn make_room(&self, browser: Option<&str>) -> bool {
        let Some(browser) = browser else { return false };
        let since = Instant::now();
        let mut asked = Vec::new();
        for socket in self.hub().sockets.iter_mut().filter(|s| !s.removed && s.browser.as_deref() == Some(browser)) {
            socket.send(Out::Ping);
            asked.push(socket.id);
        }
        if asked.is_empty() {
            return false;
        }
        tokio::time::sleep(self.0.limits.probe).await;
        let mut hub = self.hub();
        let Some(dead) = hub.sockets.iter_mut().find(|s| !s.removed && asked.contains(&s.id) && s.heard < since) else {
            // It may have left by itself meanwhile.
            return asked.iter().any(|id| !hub.sockets.iter().any(|s| s.id == *id && !s.removed));
        };
        (dead.removed, dead.out) = (true, None);
        self.changed(&mut hub);
        true
    }

    /// `Seat`'s drop.
    fn leave(&self, id: u64) {
        // A lock poisoned by a panic: this may be that panic unwinding, and a second one would abort.
        let Ok(mut hub) = self.0.hub.lock() else { return };
        let Some(at) = hub.sockets.iter().position(|socket| socket.id == id) else { return };
        let gone = hub.sockets.remove(at);
        self.changed(&mut hub);
        let Some(tab) = gone.declared.map(|d| d.tab) else { return };
        if hub.sockets.iter().any(|socket| socket.declared.as_ref().is_some_and(|d| d.tab == tab)) {
            return;
        }
        let Some(sessions) = hub.sessions.iter_mut().find(|s| s.tab == tab) else { return };
        sessions.alone = Some(Instant::now());
        let (shared, wait) = (Arc::downgrade(&self.0), self.0.limits.alone);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(shared) = shared.upgrade() {
                Room(shared).cut_alone(&tab);
            }
        });
    }

    /// The tab's WHEP sessions end when it has had no socket for `Limits::alone`.
    fn cut_alone(&self, tab: &str) {
        let mut hub = self.hub();
        if hub.sessions.iter().any(|s| s.tab == tab && s.alone.is_some_and(|since| since.elapsed() >= self.0.limits.alone)) {
            let cut = take_sessions(&mut hub.sessions, tab);
            cut_sessions(hub.media.as_ref(), cut);
        }
    }

    fn heard(&self, hub: &mut Hub, index: usize, text: &str) {
        let id = hub.sockets[index].id;
        if let Some(report) = Report::parse(text) {
            if let Some(declared) = hub.sockets[index].declared.as_ref().filter(|d| d.watching) {
                let _ = self.0.commands.send(Command::Report { socket: id, tab: declared.tab.clone(), report });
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
        let _ = self.0.commands.send(Command::Room(room.clone()));
        hub.room = room;
        for socket in hub.sockets.iter_mut().filter(|socket| !socket.removed) {
            let count = viewer_count(&hub.room, socket.declared.as_ref().map(|d| d.tab.as_str()));
            socket.send(Out::Text(count));
        }
    }

    /// A Viewer's chat: only past the Name gate, under the name it declared, within its address's rate.
    fn viewer_says(&self, hub: &mut Hub, index: usize, text: String) {
        let socket = &hub.sockets[index];
        let Some(declared) = &socket.declared else { return };
        let (ip, name, tab) = (socket.ip, declared.name.clone(), declared.tab.clone());
        if allow(&mut hub.chat_rate, ip, CHAT_BURST, CHAT_WINDOW) {
            self.say(hub, ChatEntry { id: 0, at: 0, name, text, host: false, tab: Some(tab) });
        }
    }

    /// One chat message to every Viewer and the Host pages, kept for whoever joins later.
    fn say(&self, hub: &mut Hub, entry: ChatEntry) {
        hub.chat_id += 1;
        let entry = ChatEntry { id: hub.chat_id, at: epoch_ms(), ..entry };
        hub.chat.push_back(entry.clone());
        if hub.chat.len() > CHAT_HISTORY {
            hub.chat.pop_front();
        }
        let text = serde_json::to_string(&Said { entry: &entry.for_viewers() }).expect("messages serialize");
        for socket in hub.sockets.iter_mut().filter(|socket| !socket.removed) {
            socket.send(Out::Text(text.clone()));
        }
        hub.tell_pages(serde_json::json!(Said { entry: &entry }).to_string());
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
            hub.tell_pages(bans(&hub.bans));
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
        hub.tell_pages(serde_json::json!({ "type": "kicked", "ids": tabs, "name": name, "ban": ban }).to_string());
        self.changed(hub);
    }

    /// A media offer to the hub: the session and its answer, or the status that refused it. No hub, or
    /// nothing on air: 404, as a path not ready. Only with the token of an open Viewer past the Name gate,
    /// else 403 (the page tries again). A Viewer kicked while the hub answered gets its session cut.
    pub(crate) async fn whep(&self, token: &str, sdp: Vec<u8>) -> Result<Session, u16> {
        let media = self.hub().media.clone();
        let Some(media) = media else { return Err(404) };
        if !self.admits(token) {
            return Err(403);
        }
        let Ok(sdp) = String::from_utf8(sdp) else { return Err(400) };
        let session = media.offer(sdp).await?;
        if !self.record_session(token, session.id.clone()) {
            cut_sessions(Some(&media), vec![session.id]);
            return Err(403);
        }
        Ok(session)
    }

    /// Whether this is the token of an open Viewer socket past the Name gate.
    fn admits(&self, token: &str) -> bool {
        self.hub().of_token(token).is_some()
    }

    /// A WHEP session under the tab whose socket has this token, for a Kick; past
    /// `SESSIONS_PER_TAB` the tab's oldest is cut, and those of a tab too many. False when the token
    /// admits nobody any more.
    fn record_session(&self, token: &str, session: String) -> bool {
        let mut hub = self.hub();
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

    /// The page hung up on this WHEP session: it ends in the hub, and nothing is left to cut. False with
    /// no hub yet.
    pub(crate) fn hang_up(&self, session: &str) -> bool {
        let mut hub = self.hub();
        let Some(media) = hub.media.clone() else { return false };
        for sessions in &mut hub.sessions {
            sessions.ids.retain(|s| s != session);
        }
        media.close(session);
        true
    }
}

impl Seat {
    /// A Viewer's message: its `capabilities` (the Name gate passed), its `playback` report while it
    /// declares `watching` (issue #29), or its chat; anything else is ignored, and everything from a
    /// socket being removed. False when it sent too many or fell behind: it is to close with `BUSY`.
    #[must_use]
    pub(crate) fn take(&self, text: &str) -> bool {
        let mut hub = self.room.hub();
        let Some(index) = hub.sockets.iter().position(|socket| socket.id == self.id && !socket.removed) else { return true };
        let socket = &mut hub.sockets[index];
        if socket.out.is_none() || !socket.rate.allow(MESSAGES, MESSAGES_WINDOW, Instant::now()) {
            return false;
        }
        self.room.heard(&mut hub, index, text);
        true
    }

    /// Something came from the Viewer: the answer to an `Out::Ping` at the least.
    pub(crate) fn alive(&self) {
        if let Some(socket) = self.room.hub().sockets.iter_mut().find(|socket| socket.id == self.id) {
            socket.heard = Instant::now();
        }
    }

    /// Whether the Viewer is past the Name gate and not removed: what lets the media reach its peer
    /// (the Punched path's, whose one connection has no WHEP token to prove it).
    pub(crate) fn admitted(&self) -> bool {
        self.room.hub().sockets.iter().any(|socket| socket.id == self.id && !socket.removed && socket.declared.is_some())
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.room.leave(self.id);
    }
}

impl HostSeat {
    /// The page's chat message (chat_send.json), cleaned. An invalid or blank one, or one past the page's
    /// rate, is dropped without a word.
    pub(crate) fn say(&self, text: &str) {
        let Some(text) = clean_chat(text) else { return };
        let mut hub = self.room.hub();
        let now = Instant::now();
        if hub.pages.iter_mut().find(|page| page.id == self.id).is_some_and(|page| page.chat.allow(CHAT_BURST, CHAT_WINDOW, now)) {
            self.room.say(&mut hub, ChatEntry { id: 0, at: 0, name: HOST_NAME.into(), text, host: true, tab: None });
        }
    }

    /// Out now (`ban`: and kept out for the rest of the Live): every socket of the tab (kick.json).
    pub(crate) fn kick(&self, tab: &str, ban: bool) {
        if names_one(tab) {
            self.room.kick(&mut self.room.hub(), tab, ban);
        }
    }

    /// Takes a ban back (unban.json).
    pub(crate) fn unban(&self, id: &str) {
        if !names_one(id) {
            return;
        }
        let mut hub = self.room.hub();
        let before = hub.bans.len();
        hub.bans.retain(|b| b.public.id != id);
        if hub.bans.len() != before {
            hub.tell_pages(bans(&hub.bans));
        }
    }
}

impl Drop for HostSeat {
    fn drop(&mut self) {
        // As in `Room::leave`.
        if let Ok(mut hub) = self.room.0.hub.lock() {
            hub.pages.retain(|page| page.id != self.id);
        }
    }
}

impl Hub {
    /// One message to every Host page.
    fn tell_pages(&self, text: String) {
        for page in &self.pages {
            (page.tell)(text.clone());
        }
    }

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

#[cfg(test)]
mod tests;
