//! The Punched path (issue #33), the App's half of the Rendezvous: when no earlier Path holds, the
//! link leads to the static Viewer page on GitHub Pages, its fragment carrying the Link secret and
//! the room key, and the page signals to the App over several public Nostr relays at once.
//! **[NAT assumption]**
//!
//! Both sides use fresh ephemeral keypairs and ephemeral events (`KIND`), which relays pass on and
//! never store. They meet on a tag the room key hashes to (`RoomKey::tag`), and every payload is
//! sealed with AES-256-GCM, with a fresh random nonce each time, under a key only the App and that
//! one Viewer have (`Sealing`): the room key is the public half of a keypair whose private half
//! never leaves the App, and each page agrees on its own key with it (ECDH). So a relay sees the
//! tag, the ciphertext and the ephemeral public keys, never the room key, the Link secret, an SDP or
//! a name; and whoever else has the link can neither open another Viewer's offer, whose SDP has
//! that Viewer's IP address, nor answer it in the App's place.
//! An offer that doesn't open, or names another Link secret, gets no reply. One that does
//! goes to whoever serves the Punched path (`Asked`): its one offer, with a data channel and the
//! media, to the App's own peer (`crate::channel`, `crate::media`); the answer goes back sealed.
use crate::local::{random_bytes, same_secret};
use crate::room::RateLimit;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use k256::elliptic_curve::point::AffineCoordinates;
use k256::schnorr::{SigningKey, VerifyingKey};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// Ephemeral events (NIP-01: 20000 to 29999), which relays pass on and never store; this one is what
/// WebRTC signaling over Nostr uses.
pub const KIND: u64 = 25050;
/// What the payloads speak (`v`): one published page serves every App release, and a page that
/// meets an App of another version says so in plain words. 3: each Viewer's payloads are sealed
/// under its own key; up to 2 they were under one key every link holder had. 2: the one offer
/// carries the data channel and the media (issue #76); version 1 had a second, media offer.
pub const VERSION: u64 = 3;
/// The single-letter tag the offers carry the room's tag in, which the App subscribes to.
pub const TAG: &str = "x";
/// An event's sealed content (LIMITS.md, "The Punched path"): an offer's two SDPs and more fit well
/// under it; a longer one is dropped unopened.
pub const MAX_CONTENT: usize = 131_072;
/// New offers taken in `OFFER_WINDOW` (LIMITS.md), from every Viewer together: the relays hide the
/// addresses, so there is no per-address count. A page's resent offer isn't counted again.
pub const OFFERS: usize = 120;
pub const OFFER_WINDOW: Duration = Duration::from_secs(60);
/// How long an offer waits for the App's peer before its (empty) answer goes.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
/// The same offer's answer goes again no sooner than this (the page resends every 3 s, `RESEND_MS`):
/// anyone can repeat an event to a relay, and each answer goes to all of them.
const ANSWER_AGAIN: Duration = Duration::from_secs(2);
/// Offers remembered, with their answers, which go again when a page resends the offer.
const REMEMBERED: usize = 256;
const REMEMBER: Duration = Duration::from_secs(120);
/// Event ids remembered: the same event comes from each relay.
const EVENTS_SEEN: usize = 1024;
/// A relay that dropped or never answered is tried again after these waits, the last repeating.
const RECONNECT: [Duration; 4] = [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];
/// A relay connection is pinged this often, and dropped (then tried again) with nothing read for
/// `silent`: once the router forgot it (a restart, a new public address) it would wait for offers
/// forever, as the App has nothing to send that would fail.
#[derive(Debug, Clone, Copy)]
struct Beat {
    ping: Duration,
    silent: Duration,
}

const BEAT: Beat = Beat { ping: Duration::from_secs(30), silent: Duration::from_secs(75) };
/// What the hash of the room's tag starts with: no other use of the key hashes to the same.
const TAG_DOMAIN: &[u8] = b"live6ix rendezvous tag:";
/// The same, for the hash that makes a Viewer's sealing key.
const SEAL_DOMAIN: &[u8] = b"live6ix rendezvous seal:";
/// What the room key's bytes start with: SEC1's compressed point with an even y, as BIP-340's are.
const EVEN_Y: u8 = 2;

#[derive(Deserialize)]
struct BuiltIn {
    page: String,
    relays: Vec<String>,
}

/// The Rendezvous page's address and the public Nostr relays, built in from the one file the page
/// build reads too (`server/public/rendezvous.json`). `config.json` may override both.
pub fn built_in() -> (String, Vec<String>) {
    let b: BuiltIn = serde_json::from_str(include_str!("../../../server/public/rendezvous.json")).expect("rendezvous.json is valid");
    (b.page, b.relays)
}

/// The room key: the public half of the room's keypair (`Keys`), new for each Live like the Link
/// secret, in the link's fragment as 44 characters of base64url (a compressed secp256k1 point). It
/// seals to the App and opens nothing. It never leaves the App but in the link.
#[derive(Clone, PartialEq)]
pub struct RoomKey(VerifyingKey);

/// Never the key itself in a log line.
impl std::fmt::Debug for RoomKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RoomKey(..)")
    }
}

impl RoomKey {
    pub fn from_text(text: &str) -> Option<RoomKey> {
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        let x = bytes.strip_prefix(&[EVEN_Y])?;
        Some(RoomKey(VerifyingKey::from_slice(x).ok()?))
    }

    fn bytes(&self) -> Vec<u8> {
        [&[EVEN_Y][..], &self.0.to_bytes()].concat()
    }

    pub fn text(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.bytes())
    }

    /// Where the App and the Viewers meet: SHA-256 of `TAG_DOMAIN` and the key, in hex. One-way: a
    /// relay can't get the key back from it.
    pub fn tag(&self) -> String {
        hex(ring::digest::digest(&ring::digest::SHA256, &[TAG_DOMAIN, &self.bytes()].concat()).as_ref())
    }

    /// A Viewer's side of `Keys::sealing`, as the page does it (tests only).
    #[cfg(test)]
    pub(crate) fn sealing(&self, viewer: &Keys) -> Sealing {
        Sealing::new(viewer.agree(&self.0), viewer.0.verifying_key(), &self.0)
    }
}

/// What seals one Viewer's payloads, both ways: AES-256-GCM's key, from the secret its ephemeral
/// key and the room's agree on (ECDH). Another holder of the link has the room's public half only,
/// which gives neither this key nor anyone else's.
pub(crate) struct Sealing([u8; 32]);

impl Sealing {
    /// SHA-256 of `SEAL_DOMAIN`, the agreed secret and both x-only public keys, the Viewer's first.
    fn new(agreed: [u8; 32], viewer: &VerifyingKey, room: &VerifyingKey) -> Sealing {
        let input = [SEAL_DOMAIN, &agreed, &viewer.to_bytes(), &room.to_bytes()].concat();
        Sealing(ring::digest::digest(&ring::digest::SHA256, &input).as_ref().try_into().expect("32 bytes"))
    }

    fn aead(&self) -> LessSafeKey {
        LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &self.0).expect("a 256-bit key"))
    }

    /// `plain` sealed with AES-256-GCM under a fresh random nonce: base64url of the nonce, the
    /// ciphertext and the tag.
    pub fn seal(&self, plain: &[u8]) -> String {
        let nonce: [u8; NONCE_LEN] = random_bytes(NONCE_LEN).try_into().expect("12 bytes");
        let mut sealed = plain.to_vec();
        self.aead().seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut sealed).expect("a payload this size seals");
        URL_SAFE_NO_PAD.encode([&nonce[..], &sealed].concat())
    }

    /// What `seal` sealed; none when it doesn't open under this key (another key, or altered).
    pub fn open(&self, sealed: &str) -> Option<Vec<u8>> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed).ok()?;
        if bytes.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return None;
        }
        let (nonce, rest) = bytes.split_at(NONCE_LEN);
        let mut rest = rest.to_vec();
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let plain = self.aead().open_in_place(nonce, Aad::empty(), &mut rest).ok()?;
        Some(plain.to_vec())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

/// An ephemeral secp256k1 keypair: a Nostr one (BIP-340 Schnorr), new for each Rendezvous, or the
/// room's, new for each Live, whose public half is the room key and which signs nothing: a relay
/// never sees either half.
#[derive(Clone)]
pub struct Keys(SigningKey);

impl Keys {
    pub fn new() -> Keys {
        loop {
            // Out of the curve's range once in 2^128: draw again.
            if let Ok(key) = SigningKey::from_slice(&random_bytes(32)) {
                return Keys(key);
            }
        }
    }

    /// The room's: what goes in the link.
    pub fn room_key(&self) -> RoomKey {
        RoomKey(*self.0.verifying_key())
    }

    /// The x of the point these keys and `theirs` agree on (ECDH): the same from either side.
    fn agree(&self, theirs: &VerifyingKey) -> [u8; 32] {
        let point = k256::ProjectivePoint::from(*theirs.as_affine()) * **self.0.as_nonzero_scalar();
        point.to_affine().x().into()
    }

    /// The room's: what seals the payloads of the Viewer whose events `pubkey` (hex) signs; none
    /// when that is no public key.
    pub(crate) fn sealing(&self, pubkey: &str) -> Option<Sealing> {
        let viewer = VerifyingKey::from_slice(&unhex(pubkey)?).ok()?;
        Some(Sealing::new(self.agree(&viewer), &viewer, self.0.verifying_key()))
    }

    /// The x-only public key, in hex (NIP-01's `pubkey`).
    pub fn public(&self) -> String {
        hex(&self.0.verifying_key().to_bytes())
    }

    /// A signed event of `KIND` (NIP-01): its id is the SHA-256 of the serialized fields, signed.
    pub fn event(&self, tags: Vec<Vec<String>>, content: String) -> Value {
        let created = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let pubkey = self.public();
        let id = event_id(&pubkey, created, KIND, &tags, &content);
        let aux: [u8; 32] = random_bytes(32).try_into().expect("32 bytes");
        let sig = self.0.sign_raw(&id, &aux).expect("a 32-byte message signs");
        json!({ "id": hex(&id), "pubkey": pubkey, "created_at": created, "kind": KIND, "tags": tags, "content": content, "sig": hex(&sig.to_bytes()) })
    }
}

impl Default for Keys {
    fn default() -> Keys {
        Keys::new()
    }
}

fn event_id(pubkey: &str, created: u64, kind: u64, tags: &[Vec<String>], content: &str) -> [u8; 32] {
    let serialized = json!([0, pubkey, created, kind, tags, content]).to_string();
    ring::digest::digest(&ring::digest::SHA256, serialized.as_bytes()).as_ref().try_into().expect("32 bytes")
}

/// Whether `event`'s id is its fields' hash and its signature verifies under its `pubkey`, as a
/// relay checks before it passes an event on (the stand-in relay does).
#[cfg(test)]
pub fn verify(event: &Value) -> bool {
    let check = || -> Option<bool> {
        let pubkey = event["pubkey"].as_str()?;
        let tags: Vec<Vec<String>> = serde_json::from_value(event["tags"].clone()).ok()?;
        let id = event_id(pubkey, event["created_at"].as_u64()?, event["kind"].as_u64()?, &tags, event["content"].as_str()?);
        if unhex(event["id"].as_str()?)? != id {
            return Some(false);
        }
        let key = VerifyingKey::from_slice(&unhex(pubkey)?).ok()?;
        let sig = k256::schnorr::Signature::try_from(unhex(event["sig"].as_str()?)?.as_slice()).ok()?;
        Some(key.verify_raw(&id, &sig).is_ok())
    };
    check().unwrap_or(false)
}

/// The value of `event`'s first tag named `name`.
fn tag_of<'a>(event: &'a Value, name: &str) -> Option<&'a str> {
    event["tags"].as_array()?.iter().find(|t| t[0] == name).and_then(|t| t[1].as_str())
}

/// A Viewer's offer, opened and checked: the one offer of its connection, a data channel and the
/// media in the same SDP, for the App's peer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Offer {
    pub data: Option<String>,
}

/// What goes back: the peer's answer. An empty one: nothing could answer.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

/// An offer for whoever serves the Punched path; `reply` takes its answer.
pub struct Asked {
    pub offer: Offer,
    pub reply: oneshot::Sender<Answer>,
}

/// Connections to each relay, kept up until dropped: each (re)connects, subscribes with `filter`,
/// sends what `publish` is given, and passes on each event its subscription brings. `up` counts the
/// relays whose subscription holds (their EOSE came). One relay down or slow changes nothing while
/// another works.
pub(crate) struct Pool {
    publish: broadcast::Sender<String>,
    events: mpsc::UnboundedReceiver<Value>,
    up: watch::Receiver<usize>,
    tasks: Vec<JoinHandle<()>>,
}

impl Pool {
    pub(crate) fn open(relays: &[String], filter: Value, wait: Duration) -> Pool {
        Pool::beating(relays, filter, wait, BEAT)
    }

    fn beating(relays: &[String], filter: Value, wait: Duration, beat: Beat) -> Pool {
        let (publish, _) = broadcast::channel(64);
        let (events_tx, events) = mpsc::unbounded_channel();
        let (up_tx, up) = watch::channel(0);
        let held = Arc::new((Mutex::new(vec![false; relays.len()]), up_tx));
        let sub = hex(&random_bytes(8));
        let tasks = relays
            .iter()
            .enumerate()
            .map(|(i, url)| {
                let relay = Relay { url: url.clone(), sub: sub.clone(), filter: filter.clone(), wait, beat, publish: publish.clone(), events: events_tx.clone(), held: held.clone(), at: i };
                tokio::spawn(relay.run())
            })
            .collect();
        Pool { publish, events, up, tasks }
    }

    /// Waits up to `wait` for one relay's subscription to hold.
    pub(crate) async fn ready(&mut self, wait: Duration) -> bool {
        matches!(tokio::time::timeout(wait, self.up.wait_for(|n| *n > 0)).await, Ok(Ok(_)))
    }

    /// To every relay connected now: an ephemeral event isn't kept for one that comes back later.
    pub(crate) fn publish(&self, event: &Value) {
        let _ = self.publish.send(json!(["EVENT", event]).to_string());
    }

    pub(crate) async fn next(&mut self) -> Option<Value> {
        self.events.recv().await
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Relay {
    url: String,
    sub: String,
    filter: Value,
    wait: Duration,
    beat: Beat,
    publish: broadcast::Sender<String>,
    events: mpsc::UnboundedSender<Value>,
    held: Arc<(Mutex<Vec<bool>>, watch::Sender<usize>)>,
    at: usize,
}

impl Relay {
    fn hold(&self, up: bool) {
        let (relays, count) = &*self.held;
        let mut relays = relays.lock().unwrap();
        relays[self.at] = up;
        count.send_replace(relays.iter().filter(|r| **r).count());
    }

    async fn run(self) {
        let mut failures = 0;
        loop {
            if let Ok(Ok((ws, _))) = tokio::time::timeout(self.wait, tokio_tungstenite::connect_async(self.url.as_str())).await {
                if self.subscribed(ws).await {
                    failures = 0;
                }
                self.hold(false);
            }
            tokio::time::sleep(RECONNECT[failures.min(RECONNECT.len() - 1)]).await;
            failures += 1;
        }
    }

    /// One connection, until it drops, goes silent (`Beat`) or the relay closes the subscription.
    /// True: it held a while.
    async fn subscribed(&self, ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) -> bool {
        let mut publish = self.publish.subscribe();
        let (mut sink, mut stream) = ws.split();
        let mut held = false;
        if sink.send(Message::Text(json!(["REQ", self.sub, self.filter]).to_string().into())).await.is_err() {
            return held;
        }
        let mut read = Instant::now();
        let mut ping = tokio::time::interval_at(read + self.beat.ping, self.beat.ping);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(read + self.beat.silent) => return held,
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        return held;
                    }
                }
                message = stream.next() => {
                    // Anything it says shows it is there, the answer to a ping first of all.
                    read = Instant::now();
                    let text = match message {
                        Some(Ok(Message::Text(text))) => text,
                        Some(Ok(_)) => continue,
                        Some(Err(_)) | None => return held,
                    };
                    let Ok(Value::Array(m)) = serde_json::from_str::<Value>(&text) else { continue };
                    let ours = m.get(1).and_then(Value::as_str) == Some(self.sub.as_str());
                    match m.first().and_then(Value::as_str) {
                        Some("EOSE") if ours => {
                            held = true;
                            self.hold(true);
                        }
                        Some("EVENT") if ours => {
                            if let Some(event) = m.get(2) {
                                let _ = self.events.send(event.clone());
                            }
                        }
                        Some("CLOSED") if ours => return held,
                        _ => {}
                    }
                }
                out = publish.recv() => match out {
                    Ok(text) => {
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            return held;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return held,
                },
            }
        }
    }
}

/// The Punched path's signaling while it holds: dropped, it leaves the relays.
pub(crate) struct Rendezvous {
    task: JoinHandle<()>,
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Subscribes on every relay to the offers of `room`'s key; none when no relay took the
/// subscription within `wait`. Each offer that opens and names `secret` goes to `offers`.
pub(crate) async fn open(relays: &[String], room: &Keys, secret: &str, offers: mpsc::UnboundedSender<Asked>, wait: Duration) -> Option<Rendezvous> {
    let filter = json!({ "kinds": [KIND], format!("#{TAG}"): [room.room_key().tag()], "limit": 0 });
    let mut pool = Pool::open(relays, filter, wait);
    if !pool.ready(wait).await {
        return None;
    }
    let task = tokio::spawn(serve(pool, room.clone(), secret.to_string(), offers));
    Some(Rendezvous { task })
}

/// An offer as it comes in an event: who sent it (its ephemeral public key, which the answer names)
/// and the payload, opened. None for what isn't one of this room's offers.
fn opened(event: &Value, room: &Keys, tag: &str) -> Option<(String, Value)> {
    if event["kind"].as_u64() != Some(KIND) || tag_of(event, TAG) != Some(tag) {
        return None;
    }
    let viewer = event["pubkey"].as_str()?;
    let content = event["content"].as_str().filter(|c| c.len() <= MAX_CONTENT)?;
    let payload: Value = serde_json::from_slice(&room.sealing(viewer)?.open(content)?).ok()?;
    (payload["type"] == "offer").then(|| (viewer.to_string(), payload))
}

/// An answer as its payload: this App's version, and which offer it answers.
fn answer_text(id: &str, answer: &Answer) -> String {
    let mut m = serde_json::to_value(answer).expect("an answer serializes");
    m["v"] = json!(VERSION);
    m["type"] = json!("answer");
    m["id"] = json!(id);
    m.to_string()
}

/// An offer to remember: its answer once it came, and who it goes to.
struct Remembered {
    at: Instant,
    viewer: String,
    /// The answer, and when it last went.
    answer: Option<(String, Instant)>,
}

async fn serve(mut pool: Pool, room: Keys, secret: String, offers: mpsc::UnboundedSender<Asked>) {
    let tag = room.room_key().tag();
    let keys = Keys::new();
    let mut events: VecDeque<String> = VecDeque::new();
    let mut remembered: HashMap<String, Remembered> = HashMap::new();
    let mut rate = RateLimit::default();
    let (done_tx, mut done) = mpsc::unbounded_channel::<(String, String)>();
    let reply = |pool: &Pool, viewer: &str, plain: &str| {
        if let Some(sealing) = room.sealing(viewer) {
            pool.publish(&keys.event(vec![vec!["p".into(), viewer.to_string()]], sealing.seal(plain.as_bytes())));
        }
    };
    loop {
        tokio::select! {
            event = pool.next() => {
                let Some(event) = event else { return };
                let Some(id) = event["id"].as_str().map(String::from) else { continue };
                if events.contains(&id) {
                    continue;
                }
                events.push_back(id);
                if events.len() > EVENTS_SEEN {
                    events.pop_front();
                }
                let Some((viewer, payload)) = opened(&event, &room, &tag) else { continue };
                let (Some(offer_id), Some(given)) = (payload["id"].as_str(), payload["secret"].as_str()) else { continue };
                if !same_secret(given, &secret) || offer_id.is_empty() || offer_id.len() > 64 {
                    continue;
                }
                let now = Instant::now();
                remembered.retain(|_, r| now.saturating_duration_since(r.at) < REMEMBER);
                if let Some(r) = remembered.get_mut(offer_id) {
                    // The page sent it again, under the one key it has: its answer again. Another key's offer
                    // with the same id gets nothing (a copy taken off a relay doesn't even open).
                    if r.viewer == viewer
                        && let Some((answer, sent)) = &mut r.answer
                        && now.saturating_duration_since(*sent) >= ANSWER_AGAIN
                    {
                        *sent = now;
                        reply(&pool, &r.viewer, answer);
                    }
                    continue;
                }
                if remembered.len() >= REMEMBERED || !rate.allow(OFFERS, OFFER_WINDOW, now) {
                    continue;
                }
                remembered.insert(offer_id.to_string(), Remembered { at: now, viewer, answer: None });
                if payload["v"].as_u64() != Some(VERSION) {
                    // A page of another version: told this App's, and nothing else.
                    let _ = done_tx.send((offer_id.to_string(), answer_text(offer_id, &Answer::default())));
                    continue;
                }
                let offer = Offer { data: payload["data"].as_str().map(String::from) };
                let (tx, rx) = oneshot::channel();
                if offers.send(Asked { offer, reply: tx }).is_err() {
                    return;
                }
                let done = done_tx.clone();
                let id = offer_id.to_string();
                tokio::spawn(async move {
                    let answer = tokio::time::timeout(ANSWER_WAIT, rx).await.ok().and_then(Result::ok).unwrap_or_default();
                    let _ = done.send((id.clone(), answer_text(&id, &answer)));
                });
            }
            Some((id, plain)) = done.recv() => {
                if let Some(r) = remembered.get_mut(&id) {
                    reply(&pool, &r.viewer, &plain);
                    r.answer = Some((plain, Instant::now()));
                }
            }
        }
    }
}

/// A Viewer's side of the exchange, as the Rendezvous page does it (tests only): `payload` sealed
/// to the room on every relay, sent again every `resend` until its answer comes or `wait` runs out.
#[cfg(test)]
pub(crate) async fn ask(relays: &[String], key: &RoomKey, payload: Value, resend: Duration, wait: Duration) -> Option<Value> {
    ask_as(&Keys::new(), relays, key, payload, resend, wait).await
}

/// `ask` from the page whose event key is `keys`: a page keeps one for as long as it is open.
#[cfg(test)]
pub(crate) async fn ask_as(keys: &Keys, relays: &[String], key: &RoomKey, payload: Value, resend: Duration, wait: Duration) -> Option<Value> {
    let sealing = key.sealing(keys);
    let mut pool = Pool::open(relays, json!({ "kinds": [KIND], "#p": [keys.public()], "limit": 0 }), wait);
    let deadline = Instant::now() + wait;
    if !pool.ready(wait).await {
        return None;
    }
    let offer_id = payload["id"].as_str().unwrap_or_default().to_string();
    loop {
        pool.publish(&keys.event(vec![vec![TAG.into(), key.tag()]], sealing.seal(payload.to_string().as_bytes())));
        let next = (Instant::now() + resend).min(deadline);
        while let Ok(Some(event)) = tokio::time::timeout_at(next, pool.next()).await {
            let Some(plain) = event["content"].as_str().and_then(|c| sealing.open(c)) else { continue };
            let Ok(answer) = serde_json::from_slice::<Value>(&plain) else { continue };
            if answer["type"] == "answer" && answer["id"] == offer_id.as_str() {
                return Some(answer);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::stand_ins;
    use super::*;

    const SECRET: &str = "abcdefghijklmnopqrstuvwxyz";
    const WAIT: Duration = Duration::from_secs(10);
    const RESEND: Duration = Duration::from_millis(500);

    fn fixture(name: &str) -> Value {
        serde_json::from_str(&std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap()
    }

    const DATA_OFFER: &str = "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\na=sctp-port:5000\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n";

    fn offer(id: &str, secret: &str) -> Value {
        json!({ "v": VERSION, "type": "offer", "id": id, "secret": secret, "data": DATA_OFFER })
    }

    /// What serves the Punched path in these tests: each offer it gets, and an answer of its SDPs.
    fn answering() -> (mpsc::UnboundedSender<Asked>, Arc<Mutex<Vec<Offer>>>) {
        let (tx, mut rx) = mpsc::unbounded_channel::<Asked>();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        tokio::spawn(async move {
            while let Some(asked) = rx.recv().await {
                seen.lock().unwrap().push(asked.offer.clone());
                let _ = asked.reply.send(Answer { data: Some("v=0\r\na=data-answer\r\n".into()) });
            }
        });
        (tx, got)
    }

    #[test]
    fn a_sealed_payload_opens_only_under_its_key_and_never_twice_the_same() {
        let (room, viewer) = (Keys::new(), Keys::new());
        let key = room.room_key();
        let sealing = key.sealing(&viewer);
        let a = sealing.seal(b"hello");
        assert_ne!(a, sealing.seal(b"hello"), "a fresh nonce each time");
        assert_eq!(sealing.open(&a).as_deref(), Some(&b"hello"[..]));
        assert_eq!(room.sealing(&viewer.public()).unwrap().open(&a).as_deref(), Some(&b"hello"[..]), "the App's side agrees on the same");
        assert_eq!(Keys::new().sealing(&viewer.public()).unwrap().open(&a), None, "another room");
        let mut altered = URL_SAFE_NO_PAD.decode(&a).unwrap();
        altered[14] ^= 1;
        assert_eq!(sealing.open(&URL_SAFE_NO_PAD.encode(altered)), None, "altered");
        assert_eq!(sealing.open("short"), None);
        for bad in ["", "zz", &viewer.public()[2..], &"f".repeat(64)] {
            assert!(room.sealing(bad).is_none(), "{bad:?} is no public key");
        }
    }

    #[test]
    fn a_room_key_goes_in_the_link_and_comes_back_and_an_old_one_doesn_t() {
        let key = Keys::new().room_key();
        assert_eq!(key.text().len(), 44, "a compressed point in base64url");
        assert_eq!(RoomKey::from_text(&key.text()), Some(key.clone()));
        assert_eq!(RoomKey::from_text("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"), None, "the 32 bytes of the links up to version 2");
        assert_eq!(RoomKey::from_text(&URL_SAFE_NO_PAD.encode([&[EVEN_Y][..], &[0xff; 32]].concat())), None, "no point of the curve");
        assert_ne!(key.text(), Keys::new().room_key().text(), "new for each Live");
        assert_eq!(format!("{key:?}"), "RoomKey(..)", "never in a log line");
        assert!(!key.tag().contains(&key.text()) && key.tag().len() == 64);
    }

    /// Another Viewer has the whole link, watches the relay for the room's offers and answers, and
    /// tries what it can: it reads neither (an offer has its Viewer's IP address), and what it
    /// answers in the App's place opens on no page.
    #[tokio::test]
    async fn another_viewer_with_the_link_reads_no_offer_and_can_t_answer_one() {
        let relay = stand_ins::relay().await;
        let room = Keys::new();
        let key = room.room_key();
        let (offers, _got) = answering();
        let _rendezvous = open(std::slice::from_ref(&relay.url), &room, SECRET, offers, WAIT).await.unwrap();
        assert!(ask(std::slice::from_ref(&relay.url), &key, offer("o1", SECRET), RESEND, WAIT).await.is_some());
        let seen: Vec<Value> = relay.seen().iter().map(|e| serde_json::from_str(e).unwrap()).collect();
        let sent = seen.iter().find(|e| tag_of(e, TAG) == Some(key.tag().as_str())).expect("the offer, found by the link's tag");
        let answered = seen.iter().find(|e| tag_of(e, "p").is_some()).expect("its answer");
        let victim = sent["pubkey"].as_str().unwrap();
        let other = Keys::new();
        let tries = || {
            let public = VerifyingKey::from_slice(&unhex(victim).unwrap()).unwrap();
            let bytes = |b: &[u8]| Sealing(b.try_into().unwrap());
            [
                ("its own sealing", key.sealing(&other)),
                ("its keys as the room's", other.sealing(victim).unwrap()),
                ("its secret under the victim's name", Sealing::new(other.agree(&key.0), &public, &key.0)),
                ("the room key itself", bytes(&key.0.to_bytes())),
                ("the victim's public key", bytes(&public.to_bytes())),
            ]
        };
        for (what, sealing) in tries() {
            for event in [sent, answered] {
                assert_eq!(sealing.open(event["content"].as_str().unwrap()), None, "{what} opened {event}");
            }
            // The other way: sealed so to the victim, it doesn't open under the victim's sealing, which
            // is the App's for it.
            assert_eq!(room.sealing(victim).unwrap().open(&sealing.seal(b"an answer")), None, "{what}: an answer in the App's place");
        }
        let plain = room.sealing(victim).unwrap().open(sent["content"].as_str().unwrap()).expect("the App opens it");
        assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap()["data"], DATA_OFFER);
    }

    /// The page's encryption matches the App's (issue #33): what one side sealed opens on the other.
    #[test]
    fn what_the_page_sealed_opens_here_and_the_tag_is_the_page_s() {
        let f = fixture("rendezvous-sealed");
        let keys = |name: &str| Keys(SigningKey::from_slice(&unhex(f[name].as_str().unwrap()).unwrap()).unwrap());
        let (room, viewer) = (keys("room"), keys("viewer"));
        let key = RoomKey::from_text(f["key"].as_str().unwrap()).unwrap();
        assert_eq!(key, room.room_key(), "the public half");
        assert_eq!(key.tag(), f["tag"].as_str().unwrap());
        assert_eq!(viewer.public(), f["event"]["pubkey"].as_str().unwrap());
        let sealing = room.sealing(&viewer.public()).unwrap();
        let plain = sealing.open(f["by_page"].as_str().unwrap()).expect("the page's sealed payload opens");
        assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap(), f["plain"]);
        let plain = sealing.open(f["by_app"].as_str().unwrap()).expect("the App's own");
        assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap(), f["plain"]);
    }

    #[test]
    fn an_event_is_signed_as_nip_01_says_and_the_page_s_verifies() {
        let keys = Keys::new();
        let event = keys.event(vec![vec![TAG.into(), "t".into()]], "sealed".into());
        assert_eq!((event["kind"].as_u64(), event["pubkey"].as_str()), (Some(KIND), Some(keys.public().as_str())));
        assert!(verify(&event));
        let mut altered = event.clone();
        altered["content"] = json!("other");
        assert!(!verify(&altered), "the id no longer matches");
        assert!(verify(&fixture("rendezvous-sealed")["event"]), "an event the page signed");
        assert_ne!(keys.public(), Keys::new().public(), "ephemeral");
    }

    #[test]
    fn the_built_in_page_and_relays() {
        let (page, relays) = built_in();
        assert!(page.starts_with("https://") && page.ends_with('/'), "{page}");
        assert!(relays.len() >= 3 && relays.iter().all(|r| r.starts_with("wss://")), "{relays:?}");
    }

    #[tokio::test]
    async fn an_offer_and_its_answer_round_trip_sealed_and_relays_see_nothing_of_them() {
        let relay = stand_ins::relay().await;
        let room = Keys::new();
        let key = room.room_key();
        let (offers, got) = answering();
        let _rendezvous = open(std::slice::from_ref(&relay.url), &room, SECRET, offers, WAIT).await.expect("the relay took the subscription");
        let answer = ask(std::slice::from_ref(&relay.url), &key, offer("o1", SECRET), RESEND, WAIT).await.expect("an answer");
        assert_eq!(answer, json!({ "v": 3, "type": "answer", "id": "o1", "data": "v=0\r\na=data-answer\r\n" }));
        assert_eq!(got.lock().unwrap().as_slice(), [Offer { data: Some(DATA_OFFER.into()) }]);
        let seen = relay.seen();
        assert!(seen.len() >= 2, "an offer and an answer: {seen:?}");
        for event in &seen {
            for secret in [key.text().as_str(), &hex(&key.0.to_bytes()), SECRET, "v=0", "a=", "sctp", "m=video", "IN IP4", "answer", "offer"] {
                assert!(!event.contains(secret), "a relay saw {secret:?} in {event}");
            }
            let event: Value = serde_json::from_str(event).unwrap();
            assert_eq!(event["kind"].as_u64(), Some(KIND), "ephemeral");
        }
    }

    #[tokio::test]
    async fn with_three_relays_and_one_stopped_the_round_trip_still_works() {
        let relays = [stand_ins::relay().await, stand_ins::relay().await, stand_ins::relay().await];
        relays[1].stop();
        let urls: Vec<String> = relays.iter().map(|r| r.url.clone()).collect();
        let room = Keys::new();
        let key = room.room_key();
        let (offers, got) = answering();
        let _rendezvous = open(&urls, &room, SECRET, offers, WAIT).await.expect("two relays took the subscription");
        let answer = ask(&urls, &key, offer("o2", SECRET), RESEND, WAIT).await.expect("an answer");
        assert_eq!(answer["data"], "v=0\r\na=data-answer\r\n");
        assert!(relays[1].seen().is_empty());
        relays[0].stop();
        let answer = ask(&urls, &key, offer("o3", SECRET), RESEND, WAIT).await.expect("one relay left is enough");
        assert_eq!(answer["id"], "o3");
        assert_eq!(got.lock().unwrap().len(), 2, "each offer once, though two relays carried it");
    }

    /// A relay that takes each subscription and then only answers pings, or (`mute`) not even those, as
    /// a connection the router forgot: its URL and how many connections it took.
    async fn quiet_relay(mute: bool) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (url, took) = (format!("ws://{}/", listener.local_addr().unwrap()), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let count = took.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    let Some(Ok(Message::Text(req))) = ws.next().await else { return };
                    let req: Value = serde_json::from_str(&req).unwrap();
                    ws.send(Message::Text(json!(["EOSE", req[1]]).to_string().into())).await.unwrap();
                    if mute {
                        std::future::pending::<()>().await;
                    }
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
        });
        (url, took)
    }

    #[tokio::test]
    async fn a_relay_connection_that_went_dead_is_opened_again_and_a_quiet_one_is_kept() {
        let ((dead, reopened), (quiet, kept)) = (quiet_relay(true).await, quiet_relay(false).await);
        let beat = Beat { ping: Duration::from_millis(200), silent: Duration::from_millis(1000) };
        let mut pool = Pool::beating(&[dead, quiet], json!({ "kinds": [KIND] }), WAIT, beat);
        assert!(pool.ready(WAIT).await);
        let count = |n: &std::sync::atomic::AtomicUsize| n.load(std::sync::atomic::Ordering::Relaxed);
        let deadline = Instant::now() + Duration::from_secs(20);
        while count(&reopened) < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(count(&reopened) >= 2, "the dead one is tried again");
        assert_eq!(count(&kept), 1, "the one that answers pings stays, silent or not");
    }

    #[tokio::test]
    async fn no_relay_up_holds_nothing() {
        let relay = stand_ins::relay().await;
        relay.stop();
        let (offers, _got) = answering();
        assert!(open(std::slice::from_ref(&relay.url), &Keys::new(), SECRET, offers, Duration::from_millis(500)).await.is_none());
    }

    #[tokio::test]
    async fn an_offer_under_another_key_or_with_a_wrong_link_secret_gets_no_reply() {
        let relay = stand_ins::relay().await;
        let room = Keys::new();
        let key = room.room_key();
        let (offers, got) = answering();
        let _rendezvous = open(std::slice::from_ref(&relay.url), &room, SECRET, offers, WAIT).await.unwrap();
        let short = Duration::from_secs(2);
        // Another key: another tag, so the App's subscription never even brings it.
        assert_eq!(ask(std::slice::from_ref(&relay.url), &Keys::new().room_key(), offer("o4", SECRET), RESEND, short).await, None);
        // The right tag, sealed under another key: it doesn't open.
        let keys = Keys::new();
        let other = Keys::new().room_key().sealing(&keys);
        let mut pool = Pool::open(std::slice::from_ref(&relay.url), json!({ "kinds": [KIND], "#p": [keys.public()] }), WAIT);
        assert!(pool.ready(WAIT).await);
        pool.publish(&keys.event(vec![vec![TAG.into(), key.tag()]], other.seal(offer("o5", SECRET).to_string().as_bytes())));
        let wrong: String = SECRET.chars().rev().collect();
        assert_eq!(ask(std::slice::from_ref(&relay.url), &key, offer("o6", &wrong), RESEND, short).await, None, "a wrong Link secret");
        assert_eq!(ask(std::slice::from_ref(&relay.url), &key, offer("o7", &SECRET[..25]), RESEND, short).await, None);
        assert!(tokio::time::timeout(Duration::from_millis(300), pool.next()).await.is_err(), "no reply to the one under another key either");
        assert!(got.lock().unwrap().is_empty(), "nothing reached the App's peer or WHEP");
        assert!(ask(std::slice::from_ref(&relay.url), &key, offer("o8", SECRET), RESEND, WAIT).await.is_some(), "the right one still does");
    }

    #[tokio::test]
    async fn a_resent_offer_is_answered_again_to_its_page_only_not_at_once_and_asked_once() {
        let relay = stand_ins::relay().await;
        let room = Keys::new();
        let key = room.room_key();
        let (offers, got) = answering();
        let _rendezvous = open(std::slice::from_ref(&relay.url), &room, SECRET, offers, WAIT).await.unwrap();
        let (page, stranger) = (Keys::new(), Keys::new());
        let mut pool = Pool::open(std::slice::from_ref(&relay.url), json!({ "kinds": [KIND], "#p": [page.public(), stranger.public()] }), WAIT);
        assert!(pool.ready(WAIT).await);
        // Sealed again each time, as the page does: the same bytes in the same second are the same event.
        let send = |pool: &Pool, from: &Keys, sealed_by: &Keys| pool.publish(&from.event(vec![vec![TAG.into(), key.tag()]], key.sealing(sealed_by).seal(offer("same", SECRET).to_string().as_bytes())));
        send(&pool, &page, &page);
        let first = pool.next().await.expect("answered");
        assert_eq!(tag_of(&first, "p"), Some(page.public().as_str()));
        let quiet = Duration::from_millis(500);
        // A stranger's copies of the sealed offer and its own with the same id, as often as they like, and
        // the page's too soon.
        for _ in 0..20 {
            send(&pool, &stranger, &page);
            send(&pool, &stranger, &stranger);
            send(&pool, &page, &page);
        }
        assert!(tokio::time::timeout(quiet, pool.next()).await.is_err(), "nothing within ANSWER_AGAIN");
        tokio::time::sleep(ANSWER_AGAIN).await;
        send(&pool, &stranger, &page);
        send(&pool, &stranger, &stranger);
        assert!(tokio::time::timeout(quiet, pool.next()).await.is_err(), "and nothing to another key at any time");
        send(&pool, &page, &page);
        let again = tokio::time::timeout(WAIT, pool.next()).await.expect("the page's resend is answered").unwrap();
        assert_eq!(tag_of(&again, "p"), Some(page.public().as_str()));
        assert_eq!(got.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_page_of_another_version_hears_this_app_s_version_and_nothing_else() {
        let relay = stand_ins::relay().await;
        let room = Keys::new();
        let key = room.room_key();
        let (offers, got) = answering();
        let _rendezvous = open(std::slice::from_ref(&relay.url), &room, SECRET, offers, WAIT).await.unwrap();
        for (id, v) in [("o9", 4), ("o8", 2)] {
            let other = json!({ "v": v, "type": "offer", "id": id, "secret": SECRET, "something": "else" });
            assert_eq!(ask(std::slice::from_ref(&relay.url), &key, other, RESEND, WAIT).await, Some(json!({ "v": 3, "type": "answer", "id": id })), "v{v}: this App's version, and nothing else");
        }
        assert!(got.lock().unwrap().is_empty());
    }
}
