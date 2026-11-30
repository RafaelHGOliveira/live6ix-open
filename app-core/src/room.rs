//! Who is in the Live (issue #27): each Viewer socket's `capabilities`, and what follows from them:
//! Auto's Audience, the host `count` with its Codec advice, the host `viewers` list and each
//! Viewer's own `count`. live-control's server/src/count.js, moved into the App.
use crate::protocol::{Advice, Blocked, Codec, HostCount, Viewer};
use serde::Deserialize;
use serde_json::Value;

/// The codecs, best first (server/public/codecs.js `CODECS`).
const CODECS: [Codec; 3] = [Codec::Av1, Codec::H265, Codec::H264];
/// `capabilities.name` (LIMITS.md, public/names.js `MAX_NAME`).
const MAX_NAME: usize = 40;
/// `capabilities.tab` (LIMITS.md).
const MAX_TAB: usize = 64;
/// At most this many entries in `viewers` and a Viewer's `count` (LIMITS.md, `maxViewerSockets`).
pub const MAX_LISTED: usize = 20;

/// One Viewer socket's last `capabilities`, cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub tab: String,
    pub name: String,
    pub codecs: Vec<Codec>,
    pub whep_failed: bool,
    /// The last failure was the network, not the codec (`whepFailure: "network"`).
    pub network_failure: bool,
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
        Some(Declared { tab, name: clean_name(c.name.as_deref().unwrap_or_default()), codecs, whep_failed: c.whep_failed, network_failure: c.whep_failed && c.whep_failure.as_deref() == Some("network"), watching: c.watching })
    }
}

/// Control characters and odd spaces become spaces, then trimmed and cut to 40; blank is "Viewer".
fn clean_name(name: &str) -> String {
    let spaced: String = name.chars().map(|c| if c.is_control() || c.is_whitespace() { ' ' } else { c }).collect();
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

/// The Codec advice (count.js `codecAdvice`): `available` is what the encoders passed, best first;
/// `current` the codec on air, None off air. A WHEP failure doesn't take a Viewer out.
pub fn advice(room: &[Declared], available: &[Codec], current: Option<Codec>) -> Advice {
    if room.is_empty() {
        return Advice::default();
    }
    let names = |keep: &dyn Fn(&Declared) -> bool| room.iter().filter(|v| keep(v)).map(|v| v.name.clone()).collect::<Vec<_>>();
    let table: Vec<Blocked> = available.iter().map(|&codec| Blocked { codec, names: names(&|v| !v.codecs.contains(&codec)) }).collect();
    let on_air = |keep: &dyn Fn(&Declared, Codec) -> bool| current.map_or_else(Vec::new, |c| names(&|v| keep(v, c)));
    Advice {
        cannot_decode: on_air(&|v, c| !v.codecs.contains(&c)),
        failed: on_air(&|v, c| v.whep_failed && !v.network_failure && v.codecs.contains(&c)),
        unreachable: on_air(&|v, c| v.network_failure && v.codecs.contains(&c)),
        best_common: table.iter().find(|t| t.names.is_empty()).map(|t| t.codec),
        blocked: table.into_iter().filter(|t| !t.names.is_empty()).collect(),
    }
}

/// One entry per tab, in order of first appearance: watching if any of its sockets is, with the
/// newest socket's name (count.js `viewerList`).
pub fn viewers(room: &[Declared]) -> Vec<Viewer> {
    let mut list: Vec<Viewer> = Vec::new();
    for v in room {
        match list.iter_mut().find(|e| e.id == v.tab) {
            Some(entry) => {
                entry.name = v.name.clone();
                entry.watching |= v.watching;
            }
            None => list.push(Viewer { id: v.tab.clone(), name: v.name.clone(), watching: v.watching, freezes: None, freeze_ms: None, cause: None }),
        }
    }
    list.truncate(MAX_LISTED);
    list
}

/// The host `count` (count-host.json): the tabs watching and the advice; no ingest measured.
pub fn host_count(room: &[Declared], available: &[Codec], current: Option<Codec>) -> HostCount {
    let watching = viewers(room).iter().filter(|v| v.watching).count() as u32;
    HostCount { watching, advice: advice(room, available, current), ingest_mbps: None, upstream: None }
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
        Declared { tab: tab.into(), name: name.into(), codecs: codecs.to_vec(), whep_failed: false, network_failure: false, watching }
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
        let a = advice(&room, &[Codec::Av1, Codec::H265, Codec::H264], Some(Codec::Av1));
        assert_eq!((a.cannot_decode, a.failed, a.unreachable, a.best_common), (vec!["B".to_string()], vec![], vec![], Some(Codec::H264)));
        assert_eq!(a.blocked, vec![Blocked { codec: Codec::Av1, names: vec!["B".into()] }, Blocked { codec: Codec::H265, names: vec!["A".into(), "B".into()] }]);
        assert_eq!(advice(&room, &[Codec::H264], Some(Codec::H264)).failed, vec!["B".to_string()], "the codec on air, and the failure not the network");
        assert_eq!(advice(&[], &[Codec::H264], Some(Codec::H264)), Advice::default());
    }

    #[test]
    fn one_entry_per_tab_and_each_viewer_sees_itself() {
        let room = [viewer("a", "Ana", &[Codec::H264], false), viewer("b", "Bia", &[Codec::H264], true), viewer("a", "Ana B", &[Codec::H264], true)];
        let list = viewers(&room);
        assert_eq!(list.iter().map(|v| (v.id.as_str(), v.name.as_str(), v.watching)).collect::<Vec<_>>(), [("a", "Ana B", true), ("b", "Bia", true)]);
        assert_eq!(host_count(&room, &[Codec::H264], None).watching, 2);
        let count: Value = serde_json::from_str(&viewer_count(&room, Some("b"))).unwrap();
        assert_eq!(count, serde_json::json!({ "type": "count", "watching": 2, "viewers": [{ "name": "Ana B" }, { "name": "Bia", "you": true }] }));
        let shape: Value = serde_json::from_str(&fixture("count-viewer")).unwrap();
        assert_eq!(count.as_object().unwrap().keys().collect::<Vec<_>>(), shape.as_object().unwrap().keys().collect::<Vec<_>>(), "count-viewer.json's fields");
    }
}
