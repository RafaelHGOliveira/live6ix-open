//! The window (plan 4 of the app-host-window spec) or the headless stdin (spec 6) on one side, the
//! session loop on the other (spec 2026-10-10-app-host-window 4.3).
use crate::preview::Still;
use crate::protocol::{AnnounceMode, AnnounceState, HostCount, Inventory, State, StreamConfig, Viewer};
use serde::Serialize;
use tokio::sync::mpsc;

/// What the broadcaster asks of the session. Works whenever the session exists, connected or not.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Configure(StreamConfig),
    Start,
    Stop,
    RefreshInventory,
    /// live-control's own (its announcer): sent as is while connected, dropped with a warning offline.
    Announce { mode: AnnounceMode, remembered: bool },
    DiscordChannel { guild: String, channel: Option<String> },
    /// Unlink (spec 5.6): `discord_link` with no username, for live-control's announcer.
    DiscordUnlink,
    /// Log in with Discord (spec 3.5): the session asks live-control for a `/discord/start` link and
    /// opens it in the browser; `Event::DiscordLogin` tells whether it did.
    DiscordLogin,
    /// Whether the window shows (Windows: not minimized): the preview's capture runs only then (spec 5.4).
    Visible(bool),
    /// Saves the Replay buffer; `Event::ReplayResult` says how it went.
    SaveReplay,
    /// The host page's Choose folder: the app's native picker. Never from stdin: a headless run sets
    /// `clips_dir` in `config.json`.
    ChooseClipsFolder,
}

/// What the session tells the window or the headless stdout. Each one but `Thumbnail` serializes as the
/// wire message of the same name, so an `event` line reads like what the host page received.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Inventory(Inventory),
    State(State),
    Count(HostCount),
    Viewers { viewers: Vec<Viewer> },
    AnnounceState(AnnounceState),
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
    /// The control socket came up or went down (spec 5.2: "Server connection lost. Reconnecting…").
    Online { online: bool },
    /// live-control ended the session (ended.json's shape); the app makes a new one or stops.
    Ended { reason: String },
    /// The Discord login link opened in the browser, or none could be had (spec 3.5).
    DiscordLogin { ok: bool },
    /// How a save went (replay_result.json's shape).
    ReplayResult { ok: bool, message: String },
    /// Where Clips go now: the headless stdout only, no wire message (issue #51).
    ClipsFolder { path: String },
    /// The preview's latest still (spec 5.4). Never printed: a JPEG is no stdout line.
    #[serde(skip)]
    Thumbnail(Still),
}

/// Both ends a session gets: the commands it takes, the events it tells.
pub struct Control {
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub events: mpsc::UnboundedSender<Event>,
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
        assert_eq!(serde_json::to_value(Event::Viewers { viewers }).unwrap(), value("viewers"), "discord only when true");
        let announce: AnnounceState = serde_json::from_value(value("announce_state")).unwrap();
        assert_eq!(serde_json::to_value(Event::AnnounceState(announce)).unwrap(), value("announce_state"), "chat.error only when set");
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
        assert_eq!(serde_json::to_value(Event::Ended { reason: "app_closed".into() }).unwrap(), value("ended"));
        assert_eq!(serde_json::to_value(Event::Online { online: false }).unwrap(), serde_json::json!({ "type": "online", "online": false }));
        assert_eq!(serde_json::to_value(Event::DiscordLogin { ok: true }).unwrap(), serde_json::json!({ "type": "discord_login", "ok": true }));
        assert_eq!(serde_json::to_value(Event::ReplayResult { ok: true, message: "Clip saved: League of Legends, 5:00".into() }).unwrap(), value("replay_result"));
        assert_eq!(serde_json::to_value(Event::ClipsFolder { path: "C:\\Users\\ana\\Videos\\Live6ix".into() }).unwrap(), serde_json::json!({ "type": "clips_folder", "path": "C:\\Users\\ana\\Videos\\Live6ix" }));
        let still = crate::preview::Still { source: crate::protocol::Source::Monitor { index: 0 }, jpeg: None, at: 0 };
        assert!(serde_json::to_value(Event::Thumbnail(still)).is_err(), "a still is never a stdout line");
    }
}
