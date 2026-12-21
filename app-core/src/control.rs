//! The Host page's control socket (`local`), the window or the headless stdin (spec 6) on one side,
//! the session loop on the other (spec 2026-10-10-app-host-window 4.3).
use crate::preview::Still;
use crate::reports::Report;
use crate::room::{ChatEntry, Declared, PublicBan, ToRoom};
use crate::protocol::{HostCount, Inventory, State, StreamConfig, Viewer};
use serde::Serialize;
use tokio::sync::mpsc;

/// What the broadcaster asks of the session.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Configure(StreamConfig),
    Start,
    Stop,
    RefreshInventory,
    /// Whether the window shows (Windows: not minimized): the preview's capture runs only then (spec 5.4).
    Visible(bool),
    /// Saves the Replay buffer; `Event::ReplayResult` says how it went.
    SaveReplay,
    /// The host page's Choose folder: the app's native picker. Never from stdin: a headless run sets
    /// `clips_dir` in `config.json`.
    ChooseClipsFolder,
    /// The Host page's End stream: the Stream stops and the session returns, which quits the App.
    Quit,
    /// Every Viewer socket's last `capabilities`, in the order they joined (`network`, issue #27):
    /// Auto's Audience and the host `count` and `viewers`.
    Room(Vec<Declared>),
    /// A watching Viewer socket's stats report (`network`, issue #29): Auto-lower's signal, and the
    /// Freeze cause of its tab (issue #28).
    Report { socket: u64, tab: String, report: Report },
    /// The Host page's Kick, Ban, Unban or chat (`local`, issue #28): the session hands it to the
    /// network listener as `Event::ToRoom`.
    ToRoom(ToRoom),
    /// A chat message the room took (`network`): to the Host pages as `Event::Chat`.
    Chat(ChatEntry),
    /// This Live's bans, after a change (`network`): to the Host pages as `Event::Bans`.
    Bans(Vec<PublicBan>),
    /// A Kick or Ban removed these tabs (`network`): to the Host pages as `Event::Kicked`.
    Kicked { ids: Vec<String>, name: String, ban: bool },
    /// The media hub wants a keyframe (`media`): a Viewer joined, or sent a PLI or a FIR. At most one
    /// a second; the session passes it to the transmitter's FFmpeg.
    Keyframe,
    /// The media hub's loop panicked (`media`) and a new one took over, without the Viewers' peers or what
    /// was on air: the session warns and starts the Stream over, which tells the new hub what is on air.
    /// The text is the panic's message.
    MediaStopped(String),
}

/// What the session tells the window or the headless stdout. Each one but `Thumbnail` serializes as the
/// wire message of the same name, so an `event` line reads like what the host page receives.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Inventory(Inventory),
    State(State),
    Count(HostCount),
    Viewers { viewers: Vec<Viewer> },
    /// The encoder line's sample, about every 2 s while FFmpeg makes frames (stats.json's shape).
    Stats {
        encoder: String,
        fps: f64,
        dropped: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        speed: Option<f64>,
        #[serde(rename = "sentKbps", skip_serializing_if = "Option::is_none")]
        sent_kbps: Option<u32>,
        #[serde(rename = "sendWait", skip_serializing_if = "Option::is_none")]
        send_wait: Option<f64>,
        #[serde(rename = "encoderUse", skip_serializing_if = "Option::is_none")]
        encoder_use: Option<f64>,
        #[serde(rename = "encoderOthers", skip_serializing_if = "Option::is_none")]
        encoder_others: Option<f64>,
        #[serde(rename = "bitrateKbps", skip_serializing_if = "Option::is_none")]
        bitrate_kbps: Option<u32>,
    },
    /// How a save went (replay_result.json's shape).
    ReplayResult { ok: bool, message: String },
    /// Where Clips go now: the headless stdout only, no wire message (issue #51).
    ClipsFolder { path: String },
    /// Where the Host page is (`local::Local::url`): the headless stdout only, no wire message, so
    /// a script finds the control socket.
    HostPage { url: String },
    /// The viewer link (`network::Network::link`, issue #27): the Host page shows it with Copy, and
    /// headless prints it.
    Link { url: String },
    /// Who can watch, the Paths tried and the links (`reach::State`, reach.json, issue #30): the
    /// Host page shows its text by the link.
    Reach(crate::reach::State),
    /// The preview's latest still (spec 5.4). Never printed: a JPEG is no stdout line.
    #[serde(skip)]
    Thumbnail(Still),
    /// One chat message (chat-host.json), for the Host pages and the headless stdout.
    Chat(ChatEntry),
    /// This Live's bans (bans.json).
    Bans { bans: Vec<PublicBan> },
    /// A Kick or Ban took these tabs out (kicked.json): the Host page's Presence log line.
    Kicked { ids: Vec<String>, name: String, ban: bool },
    /// The Host page's Kick, Ban, Unban or chat, for the network listener. Never printed nor sent.
    #[serde(skip)]
    ToRoom(ToRoom),
    /// The parameter sets of the Stream's FFmpeg run, for the media hub (`Status::ParameterSets`).
    /// Never printed nor sent.
    #[serde(skip)]
    ParameterSets(Vec<Vec<u8>>),
}

/// Both ends a session gets: the commands it takes, the events it tells.
pub struct Control {
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub events: mpsc::UnboundedSender<Event>,
}

/// Every event to each of `outs` (the Host pages' listener and the network listener), until the
/// session's senders are gone.
pub async fn fan_out(mut events: mpsc::UnboundedReceiver<Event>, outs: Vec<mpsc::UnboundedSender<Event>>) {
    while let Some(event) = events.recv().await {
        for out in &outs {
            let _ = out.send(event.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn value(name: &str) -> Value {
        let text = std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn events_serialize_as_their_wire_messages() {
        let count: HostCount = serde_json::from_value(value("count-host")).unwrap();
        assert_eq!(serde_json::to_value(Event::Count(count)).unwrap(), value("count-host"));
        let viewers: Vec<Viewer> = serde_json::from_value(value("viewers")["viewers"].clone()).unwrap();
        assert_eq!(serde_json::to_value(Event::Viewers { viewers }).unwrap(), value("viewers"));
        let state: State = serde_json::from_value(value("state")).unwrap();
        assert_eq!(serde_json::to_value(Event::State(state)).unwrap(), value("state"));
        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(serde_json::to_value(Event::Inventory(inventory)).unwrap(), value("inventory"));
    }

    #[test]
    fn the_windows_events_serialize_as_their_wire_shapes() {
        let stats = Event::Stats {
            encoder: "av1_nvenc".into(), fps: 84.2, dropped: 212, speed: Some(0.93), sent_kbps: Some(12100), send_wait: Some(0.03),
            encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: Some(9000),
        };
        assert_eq!(serde_json::to_value(stats).unwrap(), value("stats"), "the page's stats.json");
        let old = Event::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None, bitrate_kbps: None };
        assert_eq!(serde_json::to_value(old).unwrap(), serde_json::json!({ "type": "stats", "encoder": "av1_nvenc", "fps": 59.8, "dropped": 0 }), "None fields left out");
        assert_eq!(serde_json::to_value(Event::ReplayResult { ok: true, message: "Clip saved: League of Legends, 5:00".into() }).unwrap(), value("replay_result"));
        assert_eq!(serde_json::to_value(Event::HostPage { url: "http://127.0.0.1:1/abcdefghij#k".into() }).unwrap(), serde_json::json!({ "type": "host_page", "url": "http://127.0.0.1:1/abcdefghij#k" }));
        assert_eq!(serde_json::to_value(Event::Link { url: "http://192.168.1.20:8190/abcdefghijklmnopqrstuvwxyz".into() }).unwrap(), value("link"), "the Host page's link.json");
        assert_eq!(serde_json::to_value(Event::ClipsFolder { path: "C:\\Users\\ana\\Videos\\Live6ix".into() }).unwrap(), serde_json::json!({ "type": "clips_folder", "path": "C:\\Users\\ana\\Videos\\Live6ix" }));
        let still = crate::preview::Still { source: crate::protocol::Source::Monitor { index: 0 }, jpeg: None, at: 0 };
        assert!(serde_json::to_value(Event::Thumbnail(still)).is_err(), "a still is never a stdout line");
        assert!(serde_json::to_value(Event::ToRoom(ToRoom::Unban { id: "x".into() })).is_err(), "nor a Host page's request");
    }

    #[test]
    fn the_rooms_events_serialize_as_their_wire_messages() {
        let chat = ChatEntry { id: 17, at: 1760450000000, name: "Dalua".into(), text: "que jogada".into(), host: false, tab: Some("1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into()) };
        assert_eq!(serde_json::to_value(Event::Chat(chat.clone())).unwrap(), value("chat-host"));
        assert_eq!(serde_json::to_value(Event::Chat(chat.for_viewers())).unwrap(), value("chat"), "a Viewer never gets the tab");
        let host = ChatEntry { id: 16, at: 1760449990000, name: "Rafael".into(), text: "bora".into(), host: true, tab: None };
        assert_eq!(serde_json::to_value(&host).unwrap(), value("chat_history")["messages"][0]);
        let bans: Vec<PublicBan> = value("bans")["bans"].as_array().unwrap().iter().map(|b| PublicBan { id: b["id"].as_str().unwrap().into(), name: b["name"].as_str().unwrap().into(), at: b["at"].as_u64().unwrap() }).collect();
        assert_eq!(serde_json::to_value(Event::Bans { bans }).unwrap(), value("bans"));
        let kicked = value("kicked");
        let ids = kicked["ids"].as_array().unwrap().iter().map(|i| i.as_str().unwrap().to_string()).collect();
        assert_eq!(serde_json::to_value(Event::Kicked { ids, name: "Dalua".into(), ban: true }).unwrap(), kicked);
    }
}
