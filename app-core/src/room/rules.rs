//! The room's pure rules. Who is in the Live (issue #27): each Viewer socket's `capabilities`, and what
//! follows from them: Auto's Audience, the host `count` with its Codec advice, the host `viewers` list
//! and each Viewer's own `count`. live-control's server/src/count.js, moved into the App. And the room's
//! own messages (issue #28): the Live chat, Kick and Ban, as the Host page sends and reads them.
use crate::protocol::{Advice, Blocked, Codec, HostCount, Viewer, ViewerState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;

/// The codecs, best first (server/public/codecs.js `CODECS`).
const CODECS: [Codec; 3] = [Codec::Av1, Codec::H265, Codec::H264];
/// `capabilities.name` (LIMITS.md, public/names.js `MAX_NAME`).
const MAX_NAME: usize = 40;
/// `capabilities.tab` (LIMITS.md).
const MAX_TAB: usize = 64;
/// At most this many entries in `viewers` and a Viewer's `count` (LIMITS.md, `maxViewerSockets`).
pub const MAX_LISTED: usize = 20;

/// `chat_send.text` (LIMITS.md, public/chat.js `MAX_CHAT`): UTF-16 code units, as the pages count.
pub const MAX_CHAT: usize = 300;
/// Chat messages a sender may send in `CHAT_WINDOW` (public/chat.js `CHAT_BURST`, `CHAT_WINDOW_MS`):
/// per address for the Viewers, per page for the Host pages.
pub const CHAT_BURST: usize = 5;
pub const CHAT_WINDOW: Duration = Duration::from_secs(5);
/// What the App keeps of the chat for whoever joins later (public/chat.js `CHAT_HISTORY`).
pub const CHAT_HISTORY: usize = 100;
/// The Host page's name in the chat: there is no login.
pub const HOST_NAME: &str = "Host";
/// `kick.id`, `unban.id` (LIMITS.md).
pub const MAX_ID: usize = 64;

/// One chat message (chat-host.json): `tab` goes to the Host pages only, `host` marks the Host page's.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ChatEntry {
    pub id: u64,
    /// The App's clock, ms since the epoch.
    pub at: u64,
    pub name: String,
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub host: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
}

impl ChatEntry {
    /// What a Viewer gets (chat.json): never another Viewer's tab.
    pub fn for_viewers(&self) -> ChatEntry {
        ChatEntry { tab: None, ..self.clone() }
    }
}

/// A chat message on its own (chat.json, chat-host.json); `chat_history` has the bare entries.
#[derive(Serialize)]
#[serde(tag = "type", rename = "chat")]
pub struct Said<'a> {
    #[serde(flatten)]
    pub entry: &'a ChatEntry,
}

/// A ban as the Host page sees it (bans.json): never its IP or Browser mark.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct PublicBan {
    pub id: String,
    pub name: String,
    pub at: u64,
}

/// A raw `chat_send.text` as one line: line breaks, control and format characters and odd spaces
/// become spaces, then trimmed (public/chat.js `cleanChat`). The zero-width joiners and the tag
/// characters of emoji sequences stay. None when it is out of the limits or blank.
pub fn clean_chat(text: &str) -> Option<String> {
    if !(1..=MAX_CHAT).contains(&text.encode_utf16().count()) {
        return None;
    }
    let joins = |c: char| matches!(c, '\u{200C}' | '\u{200D}' | '\u{E0020}'..='\u{E007F}');
    let spaced: String = text.chars().map(|c| if odd(c) && !joins(c) { ' ' } else { c }).collect();
    let out = spaced.trim();
    let visible = out.chars().any(|c| !joins(c) && !c.is_whitespace() && !mark(c));
    visible.then(|| out.to_string())
}

/// What becomes a space in a name and, but for an emoji sequence's joiners and tags, in a chat text, so
/// neither can reorder, break or hide what is around it (public/names.js `strip`): control and format
/// characters, the other spaces and the letters that draw as blank (Hangul fillers, blank Braille).
fn odd(c: char) -> bool {
    c.is_control() || c.is_whitespace() || format_char(c) || matches!(c, '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' | '\u{2800}')
}

/// Unicode's format characters (Cf).
fn format_char(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{0600}'..='\u{0605}' | '\u{061C}' | '\u{06DD}' | '\u{070F}' | '\u{0890}'..='\u{0891}' | '\u{08E2}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{13430}'..='\u{1343F}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// The combining marks that draw nothing on their own: a text of only these is blank.
fn mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE00}'..='\u{FE0F}' | '\u{FE20}'..='\u{FE2F}' | '\u{E0100}'..='\u{E01EF}')
}

/// At most `burst` in any `window` (sliding): what one address may send.
#[derive(Debug, Clone, Default)]
pub struct RateLimit {
    times: VecDeque<Instant>,
}

impl RateLimit {
    /// Records `now` when it fits.
    pub fn allow(&mut self, burst: usize, window: Duration, now: Instant) -> bool {
        while self.times.front().is_some_and(|t| now.saturating_duration_since(*t) >= window) {
            self.times.pop_front();
        }
        let ok = self.times.len() < burst;
        if ok {
            self.times.push_back(now);
        }
        ok
    }

    /// Nothing left in `window`: the address can be forgotten.
    pub fn idle(&self, window: Duration, now: Instant) -> bool {
        self.times.back().is_none_or(|t| now.saturating_duration_since(*t) >= window)
    }
}

/// One Viewer socket's last `capabilities`, cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub tab: String,
    pub name: String,
    pub codecs: Vec<Codec>,
    pub whep_failed: bool,
    /// The last failure was the network, not the codec (`whepFailure: "network"`).
    pub network_failure: bool,
    /// The last failure was a WHEP request that never got an answer, not the codec
    /// (`whepFailure: "path"`): the advice's `unreachable`, never the Viewer's state (issue #34).
    pub path_failure: bool,
    pub watching: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    #[serde(default)]
    codecs: Vec<Value>,
    #[serde(default)]
    whep_failed: bool,
    #[serde(default)]
    whep_failure: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    watching: bool,
}

impl Declared {
    /// A `capabilities` message (capabilities.json); `fallback_tab` when it names no tab. None for
    /// any other message.
    pub fn parse(text: &str, fallback_tab: &str) -> Option<Declared> {
        let m: Value = serde_json::from_str(text).ok()?;
        if m["type"] != "capabilities" {
            return None;
        }
        let c: Capabilities = serde_json::from_value(m).ok()?;
        let codecs = CODECS.into_iter().filter(|codec| c.codecs.iter().any(|v| serde_json::from_value::<Codec>(v.clone()).ok() == Some(*codec))).collect();
        let tab = c.tab.filter(|t| (1..=MAX_TAB).contains(&t.chars().count())).unwrap_or_else(|| fallback_tab.to_string());
        Some(Declared { tab, name: clean_name(c.name.as_deref().unwrap_or_default()), codecs, whep_failed: c.whep_failed, network_failure: c.whep_failed && c.whep_failure.as_deref() == Some("network"), path_failure: c.whep_failed && c.whep_failure.as_deref() == Some("path"), watching: c.watching })
    }
}

/// `odd` characters become spaces, then trimmed and cut to 40; blank is "Viewer". The page sends it cleaned
/// by the same rule (public/names.js `cleanName`; both read docs/protocol/name-cases.json), but whoever has
/// the link can send anything.
fn clean_name(name: &str) -> String {
    let spaced: String = name.chars().map(|c| if odd(c) { ' ' } else { c }).collect();
    let cut: String = spaced.trim().chars().take(MAX_NAME).collect();
    let cut = cut.trim_end();
    if cut.is_empty() { "Viewer".into() } else { cut.into() }
}

/// What every Viewer declares, best first: Auto follows it. None when no Viewer declared anything
/// (nothing restricts the codec), empty when no codec is common (count.js `audienceCodecs`).
pub fn audience(room: &[Declared]) -> Option<Vec<Codec>> {
    if room.is_empty() {
        return None;
    }
    Some(CODECS.into_iter().filter(|c| room.iter().all(|v| v.codecs.contains(c))).collect())
}

/// The Codec advice (count.js `codecAdvice`): `approved` is what the encoders of both sides passed, best
/// first, all of it in `blocked`: the page predicts a change of Encode on with it. `made` is what the side
/// in use makes, the only codecs `best_common` may name; `current` the codec on air, None off air. A WHEP
/// failure doesn't take a Viewer out.
pub fn advice(room: &[Declared], approved: &[Codec], made: &[Codec], current: Option<Codec>) -> Advice {
    if room.is_empty() {
        return Advice::default();
    }
    let names = |keep: &dyn Fn(&Declared) -> bool| room.iter().filter(|v| keep(v)).map(|v| v.name.clone()).collect::<Vec<_>>();
    let table: Vec<Blocked> = approved.iter().map(|&codec| Blocked { codec, names: names(&|v| !v.codecs.contains(&codec)) }).collect();
    let on_air = |keep: &dyn Fn(&Declared, Codec) -> bool| current.map_or_else(Vec::new, |c| names(&|v| keep(v, c)));
    Advice {
        cannot_decode: on_air(&|v, c| !v.codecs.contains(&c)),
        failed: on_air(&|v, c| v.whep_failed && !v.network_failure && !v.path_failure && v.codecs.contains(&c)),
        unreachable: on_air(&|v, c| (v.network_failure || v.path_failure) && v.codecs.contains(&c)),
        best_common: table.iter().find(|t| t.names.is_empty() && made.contains(&t.codec)).map(|t| t.codec),
        blocked: table.into_iter().filter(|t| !t.names.is_empty()).collect(),
    }
}

/// One entry per tab, in order of first appearance: watching if any of its sockets is, with the
/// newest socket's name (count.js `viewerList`). Its state (issue #34): watching; else couldn't
/// connect directly when a socket's last failure was the network (`unreachable`, which a connection
/// clears on the page); else connecting.
pub fn viewers(room: &[Declared]) -> Vec<Viewer> {
    let mut list: Vec<Viewer> = Vec::new();
    let mut unreachable: Vec<bool> = Vec::new();
    for v in room {
        match list.iter().position(|e| e.id == v.tab) {
            Some(i) => {
                list[i].name = v.name.clone();
                list[i].watching |= v.watching;
                unreachable[i] |= v.network_failure;
            }
            None => {
                list.push(Viewer { id: v.tab.clone(), name: v.name.clone(), watching: v.watching, state: ViewerState::Connecting, freezes: None, freeze_ms: None, cause: None });
                unreachable.push(v.network_failure);
            }
        }
    }
    for (entry, unreachable) in list.iter_mut().zip(unreachable) {
        entry.state = match (entry.watching, unreachable) {
            (true, _) => ViewerState::Watching,
            (false, true) => ViewerState::Unreachable,
            (false, false) => ViewerState::Connecting,
        };
    }
    list.truncate(MAX_LISTED);
    list
}

/// The host `count` (count-host.json): the tabs watching and the `advice`; no ingest measured.
pub fn host_count(room: &[Declared], approved: &[Codec], made: &[Codec], current: Option<Codec>) -> HostCount {
    let watching = viewers(room).iter().filter(|v| v.watching).count() as u32;
    HostCount { watching, advice: advice(room, approved, made, current), ingest_mbps: None, upstream: None }
}

/// A Viewer page's `count` (count-viewer.json): the tabs watching, the receiving tab marked.
pub fn viewer_count(room: &[Declared], tab: Option<&str>) -> String {
    let watching: Vec<Value> = viewers(room)
        .into_iter()
        .filter(|v| v.watching)
        .map(|v| if Some(v.id.as_str()) == tab { serde_json::json!({ "name": v.name, "you": true }) } else { serde_json::json!({ "name": v.name }) })
        .collect();
    serde_json::json!({ "type": "count", "watching": watching.len(), "viewers": watching }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn viewer(tab: &str, name: &str, codecs: &[Codec], watching: bool) -> Declared {
        Declared { tab: tab.into(), name: name.into(), codecs: codecs.to_vec(), whep_failed: false, network_failure: false, path_failure: false, watching }
    }

    #[test]
    fn a_chat_message_goes_as_its_fixtures_and_never_with_the_tab_to_a_viewer() {
        let value = |name: &str| serde_json::from_str::<Value>(&fixture(name)).unwrap();
        let chat = ChatEntry { id: 17, at: 1760450000000, name: "Dalua".into(), text: "que jogada".into(), host: false, tab: Some("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into()) };
        assert_eq!(serde_json::to_value(Said { entry: &chat }).unwrap(), value("chat-host"));
        assert_eq!(serde_json::to_string(&Said { entry: &chat.for_viewers() }).unwrap(), r#"{"type":"chat","id":17,"at":1760450000000,"name":"Dalua","text":"que jogada"}"#);
        assert_eq!(serde_json::to_value(Said { entry: &chat.for_viewers() }).unwrap(), value("chat"));
        let host = ChatEntry { id: 16, at: 1760449990000, name: "Rafael".into(), text: "bora".into(), host: true, tab: None };
        assert_eq!(serde_json::to_value([&host, &chat.for_viewers()]).unwrap(), value("chat_history")["messages"]);
    }

    #[test]
    fn a_chat_text_is_one_line_within_300_and_never_blank() {
        assert_eq!(clean_chat(" que\njogada\u{0007}! "), Some("que jogada !".into()));
        assert_eq!(clean_chat("a\u{200B}b\u{202E}c\u{3164}"), Some("a b c".into()), "format characters and blank-looking letters");
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        assert_eq!(clean_chat(family).as_deref(), Some(family), "an emoji sequence keeps its joiners");
        for blank in ["", " \n\t ", "\u{200D}\u{0301}", "\u{2800}"] {
            assert_eq!(clean_chat(blank), None, "{blank:?}");
        }
        assert!(clean_chat(&"x".repeat(MAX_CHAT)).is_some());
        assert_eq!(clean_chat(&"x".repeat(MAX_CHAT + 1)), None);
        assert_eq!(clean_chat(&"\u{1F600}".repeat(151)), None, "UTF-16 code units, as the pages count");
    }

    #[test]
    fn a_rate_limit_lets_a_burst_through_per_sliding_window() {
        let (mut limit, t0) = (RateLimit::default(), Instant::now());
        for i in 0..CHAT_BURST {
            assert!(limit.allow(CHAT_BURST, CHAT_WINDOW, t0 + Duration::from_millis(i as u64)), "{i}");
        }
        assert!(!limit.allow(CHAT_BURST, CHAT_WINDOW, t0 + Duration::from_secs(4)));
        assert!(!limit.idle(CHAT_WINDOW, t0 + Duration::from_secs(4)));
        assert!(limit.allow(CHAT_BURST, CHAT_WINDOW, t0 + CHAT_WINDOW), "the first one left the window");
        assert!(!limit.allow(CHAT_BURST, CHAT_WINDOW, t0 + CHAT_WINDOW), "a refusal isn't counted, but the window is full again");
        assert!(limit.idle(CHAT_WINDOW, t0 + CHAT_WINDOW * 2));
    }

    #[test]
    fn capabilities_parse_and_are_cleaned() {
        let d = Declared::parse(&fixture("capabilities"), "c1").unwrap();
        assert_eq!(d, viewer("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed", "Dalua", &[Codec::Av1, Codec::H264], true));
        let odd = Declared::parse(r#"{"type":"capabilities","codecs":["h264","vp9","av1"],"name":" \u0007 ","whepFailed":true,"whepFailure":"network"}"#, "c2").unwrap();
        assert_eq!((odd.tab.as_str(), odd.name.as_str(), odd.codecs, odd.network_failure, odd.watching), ("c2", "Viewer", vec![Codec::Av1, Codec::H264], true, false), "best first, unknown dropped, no tab: the socket's");
        let long = Declared::parse(&format!(r#"{{"type":"capabilities","codecs":[],"name":"{}","tab":"{}"}}"#, "x".repeat(50), "t".repeat(65)), "c3").unwrap();
        assert_eq!((long.name.chars().count(), long.tab.as_str()), (40, "c3"));
        assert!(Declared::parse(&fixture("hello-viewer"), "c4").is_none(), "another message");
    }

    /// The page's own rule (public/names.js `cleanName`, which reads the same cases): a page can send any
    /// name, and one the App let through reaches the Host page and every Viewer.
    #[test]
    fn a_name_is_cleaned_as_the_page_cleans_it() {
        let name = |typed: &str| Declared::parse(&serde_json::json!({ "type": "capabilities", "name": typed }).to_string(), "c1").unwrap().name;
        let table: Value = serde_json::from_str(&fixture("name-cases")).unwrap();
        for case in table["cases"].as_array().unwrap() {
            assert_eq!(name(case["typed"].as_str().unwrap()), case["name"].as_str().unwrap(), "{case}");
        }
        for c in table["spaces"].as_array().unwrap().iter().map(|c| c.as_str().unwrap()) {
            assert_eq!(name(&format!("a{c}b")), "a b", "U+{:04X}", u32::from(c.chars().next().unwrap()));
            assert_eq!(name(c), "Viewer");
        }
    }

    #[test]
    fn the_audience_is_what_every_viewer_declares() {
        assert_eq!(audience(&[]), None, "nobody: nothing restricts the codec");
        let room = [viewer("a", "A", &[Codec::Av1, Codec::H265, Codec::H264], true), viewer("b", "B", &[Codec::H265, Codec::H264], false)];
        assert_eq!(audience(&room), Some(vec![Codec::H265, Codec::H264]));
        assert_eq!(audience(&[viewer("c", "C", &[], false)]), Some(vec![]), "no codec in common");
    }

    #[test]
    fn the_advice_names_who_cant_decode_and_what_is_held_back() {
        let mut failed = viewer("b", "B", &[Codec::H264], false);
        failed.whep_failed = true;
        let room = [viewer("a", "A", &[Codec::Av1, Codec::H264], true), failed];
        let all = [Codec::Av1, Codec::H265, Codec::H264];
        let a = advice(&room, &all, &all, Some(Codec::Av1));
        assert_eq!((a.cannot_decode, a.failed, a.unreachable, a.best_common), (vec!["B".to_string()], vec![], vec![], Some(Codec::H264)));
        assert_eq!(a.blocked, vec![Blocked { codec: Codec::Av1, names: vec!["B".into()] }, Blocked { codec: Codec::H265, names: vec!["A".into(), "B".into()] }]);
        assert_eq!(advice(&room, &[Codec::H264], &[Codec::H264], Some(Codec::H264)).failed, vec!["B".to_string()], "the codec on air, and the failure not the network");
        assert_eq!(advice(&[], &[Codec::H264], &[Codec::H264], Some(Codec::H264)), Advice::default());
    }

    #[test]
    fn one_entry_per_tab_and_each_viewer_sees_itself() {
        let room = [viewer("a", "Ana", &[Codec::H264], false), viewer("b", "Bia", &[Codec::H264], true), viewer("a", "Ana B", &[Codec::H264], true)];
        let list = viewers(&room);
        assert_eq!(list.iter().map(|v| (v.id.as_str(), v.name.as_str(), v.watching)).collect::<Vec<_>>(), [("a", "Ana B", true), ("b", "Bia", true)]);
        assert_eq!(host_count(&room, &[Codec::H264], &[Codec::H264], None).watching, 2);
        let count: Value = serde_json::from_str(&viewer_count(&room, Some("b"))).unwrap();
        assert_eq!(count, serde_json::json!({ "type": "count", "watching": 2, "viewers": [{ "name": "Ana B" }, { "name": "Bia", "you": true }] }));
        let shape: Value = serde_json::from_str(&fixture("count-viewer")).unwrap();
        assert_eq!(count.as_object().unwrap().keys().collect::<Vec<_>>(), shape.as_object().unwrap().keys().collect::<Vec<_>>(), "count-viewer.json's fields");
    }

    /// Issue #34: joined, then reported `unreachable` (the page's `whepFailure: "network"`), then
    /// connected; a codec refusal is no network failure.
    #[test]
    fn each_viewer_is_connecting_watching_or_couldn_t_connect_directly() {
        let state = |room: &[Declared]| viewers(room).iter().map(|v| v.state).collect::<Vec<_>>();
        let joined = viewer("a", "Ana", &[Codec::H264], false);
        assert_eq!(state(std::slice::from_ref(&joined)), [ViewerState::Connecting]);
        let unreachable = Declared::parse(r#"{"type":"capabilities","codecs":["h264"],"whepFailed":true,"whepFailure":"network","name":"Ana","tab":"a","watching":false}"#, "a").unwrap();
        assert_eq!(state(std::slice::from_ref(&unreachable)), [ViewerState::Unreachable]);
        let refused = Declared { whep_failed: true, ..joined.clone() };
        assert_eq!(state(&[refused]), [ViewerState::Connecting], "the codec, not the network");
        assert_eq!(state(&[unreachable.clone(), viewer("a", "Ana", &[Codec::H264], true)]), [ViewerState::Watching], "another socket of the tab plays");
        assert_eq!(state(&[viewer("a", "Ana", &[Codec::H264], true)]), [ViewerState::Watching], "connected after the failure");
        let wire = serde_json::to_value(&viewers(&[unreachable])[0]).unwrap();
        assert_eq!((&wire["state"], &wire["watching"]), (&serde_json::json!("unreachable"), &serde_json::json!(false)));
        let unanswered = Declared::parse(r#"{"type":"capabilities","codecs":["h264"],"whepFailed":true,"whepFailure":"path","name":"Ana","tab":"a","watching":false}"#, "a").unwrap();
        assert_eq!(state(std::slice::from_ref(&unanswered)), [ViewerState::Connecting], "a request never answered is not the network");
        let a = advice(&[unanswered], &[Codec::H264], &[Codec::H264], Some(Codec::H264));
        assert_eq!((a.failed, a.unreachable), (vec![], vec!["Ana".to_string()]), "but the advice still names it");
    }
}
