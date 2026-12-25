//! The Host page's messages (spec 4): what the App tells it and what it asks of the App. Fixed
//! examples shared with the pages in docs/protocol/.
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    Av1,
    H265,
    H264,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CodecChoice {
    Auto,
    Av1,
    H265,
    H264,
}

impl CodecChoice {
    pub fn fixed(self) -> Option<Codec> {
        match self {
            CodecChoice::Auto => None,
            CodecChoice::Av1 => Some(Codec::Av1),
            CodecChoice::H265 => Some(Codec::H265),
            CodecChoice::H264 => Some(Codec::H264),
        }
    }
}

/// Where the Broadcaster wants the encode (GLOSSARY "Encode on", issue #135). Missing = Gpu, so an
/// older saved config reads as the GPU; written only when Cpu. `encoders::in_use` says which side encodes.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum EncodeOn {
    #[default]
    Gpu,
    Cpu,
}

impl EncodeOn {
    fn is_gpu(&self) -> bool {
        *self == EncodeOn::Gpu
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    Monitor { index: u32 },
    Window { id: String },
}

/// The host page's Advanced section (spec 2026-10-11-advanced-encoder 3). NVENC takes all of it,
/// every Windows encoder the keyframe interval; Default is today's flags.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Advanced {
    /// `p1`…`p7`.
    pub preset: String,
    /// `ll` or `ull`.
    pub tune: String,
    pub spatial_aq: bool,
    /// `off`, `qres` or `fullres`.
    pub multipass: String,
    /// 1–10.
    pub keyframe_sec: u32,
}

impl Default for Advanced {
    fn default() -> Self {
        Advanced { preset: "p4".into(), tune: "ll".into(), spatial_aq: false, multipass: "off".into(), keyframe_sec: 2 }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StreamConfig {
    pub source: Source,
    /// The Broadcaster's choice, kept as it is while the side in use can't make it.
    pub codec: CodecChoice,
    /// Changing it on the air is a Restart.
    #[serde(default, skip_serializing_if = "EncodeOn::is_gpu")]
    pub encode_on: EncodeOn,
    pub resolution: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// The page filled the bitrate from the table; it follows the codec going on air.
    /// Missing (an older page or saved file) is typed (spec 2026-10-08-auto-codec-by-audience 3).
    #[serde(default)]
    pub bitrate_from_table: bool,
    /// Auto-lower: the app lowers the bitrate on air when the upload can't keep up. Missing (an
    /// older page or saved file) is on (live-bitrate spec section 6).
    #[serde(default = "on")]
    pub lower_bitrate: bool,
    pub microphone: bool,
    /// The chosen capture device's id; missing is Windows default (issue #29).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone_device: Option<String>,
    pub exclusions: Vec<String>,
    /// Missing: every default (spec 2026-10-11-advanced-encoder 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advanced: Option<Advanced>,
    /// Replay (issue #48): FFmpeg's `tee` also feeds the Replay buffer. Missing (an older page or
    /// saved file) is off; changing it on the air is a Restart.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replay: bool,
    /// What the Replay buffer holds, 1-10 minutes. Missing is 5; a change needs no Restart.
    #[serde(default = "default_replay_minutes", skip_serializing_if = "is_default_replay_minutes")]
    pub replay_minutes: u32,
    /// Off, with Replay on: FFmpeg publishes nothing and the state says `replay` (issue #49). Missing
    /// (an older page or saved file) is on; changing it on the air is a Restart.
    #[serde(default = "on", skip_serializing_if = "is_on")]
    pub transmit: bool,
    /// The combination that saves the Replay buffer (`hotkey::parse`). Missing is the default; a
    /// change needs no Restart.
    #[serde(default = "default_hotkey", skip_serializing_if = "is_default_hotkey")]
    pub replay_hotkey: String,
}

fn on() -> bool {
    true
}

fn is_on(value: &bool) -> bool {
    *value
}

fn default_replay_minutes() -> u32 {
    crate::replay::DEFAULT_MINUTES
}

fn is_default_replay_minutes(minutes: &u32) -> bool {
    *minutes == default_replay_minutes()
}

fn default_hotkey() -> String {
    crate::hotkey::DEFAULT.into()
}

fn is_default_hotkey(combo: &str) -> bool {
    combo == crate::hotkey::DEFAULT
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Monitor {
    pub index: u32,
    pub name: String,
    pub width: i32,
    pub height: i32,
    /// The screen across runs of the App (its Windows device path), for `config::restore`; empty when
    /// Windows doesn't tell. Never on the wire.
    #[serde(skip)]
    pub device: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Window {
    pub id: String,
    pub title: String,
    pub exe: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct App {
    pub exe: String,
    pub name: String,
}

/// A capture device (issue #29).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Encoder {
    pub codec: Codec,
    pub encoder: String,
    /// The bitrate changes inside the running FFmpeg (ADR 0013, the "reconfigures" set); missing
    /// (an older app) is false: a bitrate change Restarts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reconfigures: bool,
    /// It runs on the CPU (issue #135): the App says it, so nobody guesses from the name. Missing is false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cpu: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub monitors: Vec<Monitor>,
    pub windows: Vec<Window>,
    pub apps: Vec<App>,
    pub encoders: Vec<Encoder>,
    pub microphone: bool,
    pub process_loopback: bool,
    /// The active capture devices. Missing in older apps: no choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphones: Option<Vec<Microphone>>,
    /// The app takes the host page's `quit`. Missing in older apps, so the page hides its button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quit: Option<bool>,
    /// The app can Replay, so the page shows its controls. Missing in older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<bool>,
    /// The app takes `StreamConfig::encode_on`, so the page shows its field. Missing in older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encode_on: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamState {
    Stopped,
    /// Replay without a Live: FFmpeg feeds the buffer and nothing is on air (issue #49). Only what
    /// the session reports says it; the loop itself goes through `Restarting` and `Streaming`.
    Replay,
    Streaming,
    Restarting,
    Error,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct State {
    pub state: StreamState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<Codec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub config: StreamConfig,
    /// Replay is on and the OS refused `config.replayHotkey`: the host page warns, the button still
    /// saves. Missing is false.
    #[serde(default, rename = "hotkeyTaken", skip_serializing_if = "std::ops::Not::not")]
    pub hotkey_taken: bool,
}

/// The codec advice in a host `count` (count-host.json; server/src/count.js `codecAdvice`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    #[serde(default)]
    pub cannot_decode: Vec<String>,
    #[serde(default)]
    pub failed: Vec<String>,
    #[serde(default)]
    pub unreachable: Vec<String>,
    #[serde(default)]
    pub best_common: Option<Codec>,
    #[serde(default)]
    pub blocked: Vec<Blocked>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Blocked {
    pub codec: Codec,
    pub names: Vec<String>,
}

/// The host `count` (spec 2026-10-10-app-host-window 3.3): who watches, the advice and the ingest
/// (null until two samples).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostCount {
    pub watching: u32,
    #[serde(flatten)]
    pub advice: Advice,
    #[serde(default)]
    pub ingest_mbps: Option<f64>,
    /// The host's side when viewers froze (spec 2026-10-12-freeze-causes 4), kept as sent when
    /// present (a `null` reads as absent, which readers treat the same): the app shows nothing of
    /// it, but headless prints the wire message and the tests round-trip it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<serde_json::Value>,
}

/// Where a Viewer in the Room stands (issue #34): joined and not yet playing, playing, or reported
/// `unreachable` (its connection failed or timed out on the network) and not playing since.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewerState {
    #[default]
    Connecting,
    Watching,
    /// "couldn't connect directly" on the Host page.
    Unreachable,
}

/// One entry of `viewers` (viewers.json): one per page tab.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Viewer {
    pub id: String,
    pub name: String,
    pub watching: bool,
    #[serde(default)]
    pub state: ViewerState,
    /// Freezes in the last minute from the tab's `playback` reports; None until one arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freezes: Option<u32>,
    #[serde(default, rename = "freezeMs", skip_serializing_if = "Option::is_none")]
    pub freeze_ms: Option<u64>,
    /// Why it froze (spec 2026-10-12-freeze-causes 4), kept as sent when present, as `HostCount::upstream`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<serde_json::Value>,
}

/// App → Host page.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outgoing {
    Inventory(Inventory),
    State(State),
    /// Encoder and output frame rate, about every 2 s while FFmpeg produces frames, with its recent
    /// speed (`out_time_us` deltas) and the upload (spec 2026-10-11-live-diagnostics 4.1; None fields left out).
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
        /// The bitrate on air: the config's unless Auto-lower moved it (live-bitrate spec section 6).
        #[serde(rename = "bitrateKbps", skip_serializing_if = "Option::is_none")]
        bitrate_kbps: Option<u32>,
    },
    /// The host thumbnail before the live (spec 2026-10-09-host-thumbnail 3): the source captured
    /// and a JPEG of it in base64, or `minimized` for a minimized window.
    Thumbnail {
        source: Source,
        #[serde(skip_serializing_if = "Option::is_none")]
        jpeg: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        minimized: Option<bool>,
    },
    /// How the last save went, as the host page's result line says it (replay_result.json).
    ReplayResult { ok: bool, message: String },
}

/// Host page → App. Anything else is `Other` and ignored.
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Incoming {
    Configure { config: StreamConfig },
    Start,
    Stop,
    /// The host page's "End stream": stop the stream, exit (the window's End stream).
    Quit,
    RefreshInventory,
    /// The host page's save button (save_replay.json).
    SaveReplay,
    /// The host page's Choose folder (choose_clips_folder.json): the app's picker, no path.
    ChooseClipsFolder,
    /// Whether the page's tab shows (visible.json): the preview's capture runs only then.
    Visible { visible: bool },
    /// Kick a Viewer's tab, or Ban it (kick.json; issue #28).
    Kick { id: String, ban: bool },
    /// Lift a ban (unban.json).
    Unban { id: String },
    /// The Host page's chat message (chat_send.json).
    ChatSend { text: String },
    #[serde(other)]
    Other,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn microphones_and_the_chosen_device_are_optional() {
        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(inventory.microphones.as_deref().map(<[Microphone]>::len), Some(1));
        let mut old = value("inventory");
        old.as_object_mut().unwrap().remove("microphones");
        let old: Inventory = serde_json::from_value(old).unwrap();
        assert_eq!(old.microphones, None);
        assert!(serde_json::to_value(Outgoing::Inventory(old)).unwrap().get("microphones").is_none(), "none is left out");
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else { panic!() };
        assert_eq!(config.microphone_device.as_deref(), Some("{0.0.1.00000000}.{b3f8fa53-0004-438e-9003-51a46e139bfc}"));
        let mut configure = value("configure");
        configure["config"]["microphoneDevice"] = Value::Null;
        let Incoming::Configure { config } = serde_json::from_value(configure).unwrap() else { panic!() };
        assert_eq!(config.microphone_device, None, "null is Windows default");
        assert!(serde_json::to_value(&config).unwrap().get("microphoneDevice").is_none(), "and goes out as missing");
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn value(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).unwrap()
    }

    /// A configure from an older page: no Replay fields, no Auto-lower.
    const OLDER_CONFIGURE: &str = r#"{"type":"configure","config":{"source":{"type":"monitor","index":0},"codec":"auto","resolution":1080,"fps":60,"bitrateKbps":10000,"bitrateFromTable":true,"microphone":true,"exclusions":[]}}"#;

    #[test]
    fn replays_messages_and_fields_follow_the_fixtures() {
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("save_replay")).unwrap(), Incoming::SaveReplay);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("choose_clips_folder")).unwrap(), Incoming::ChooseClipsFolder);
        let result = Outgoing::ReplayResult { ok: true, message: "Clip saved: League of Legends, 5:00".into() };
        assert_eq!(serde_json::to_value(&result).unwrap(), value("replay_result"));
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else { panic!("configure") };
        assert_eq!((config.replay, config.replay_minutes, config.transmit), (true, 3, true));
        assert_eq!(config.replay_hotkey, "Ctrl+Shift+5");
        let Incoming::Configure { config } = serde_json::from_str(OLDER_CONFIGURE).unwrap() else { panic!("older configure") };
        assert_eq!((config.replay, config.replay_minutes, config.transmit), (false, 5, true), "an older page: off, 5 minutes, on air");
        assert_eq!(config.replay_hotkey, "Ctrl+Alt+R", "an older page: the default");
        let written = serde_json::to_value(&config).unwrap();
        assert!(written.get("replay").is_none() && written.get("replayMinutes").is_none() && written.get("transmit").is_none() && written.get("replayHotkey").is_none(), "defaults aren't written: {written}");
        let inventory: Inventory = serde_json::from_str(&fixture("inventory")).unwrap();
        assert_eq!(inventory.replay, Some(true));
        let state: State = serde_json::from_str(&fixture("state")).unwrap();
        assert!(state.hotkey_taken);
        let state = serde_json::to_value(State { hotkey_taken: false, ..state }).unwrap();
        assert!(state.get("hotkeyTaken").is_none(), "false isn't written: {state}");
        let state: State = serde_json::from_str(&fixture("state-replay")).unwrap();
        assert_eq!((state.state, state.config.replay, state.config.transmit), (StreamState::Replay, true, false));
    }

    #[test]
    fn incoming_examples_parse() {
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("start")).unwrap(), Incoming::Start);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("stop")).unwrap(), Incoming::Stop);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("quit")).unwrap(), Incoming::Quit);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("visible")).unwrap(), Incoming::Visible { visible: false });
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("refresh_inventory")).unwrap(), Incoming::RefreshInventory);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("kick")).unwrap(), Incoming::Kick { id: "1b9d6bcd-bbfd-4b2d-9b5d-ab8dfbbd4bed".into(), ban: true });
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("unban")).unwrap(), Incoming::Unban { id: "Vh2sY0rQ8m1xL4bT9cN6pW3eK7aZ5dF2gH8jR1uI0oE".into() });
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("chat_send")).unwrap(), Incoming::ChatSend { text: "que jogada".into() });
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else {
            panic!("configure did not parse as Configure");
        };
        assert_eq!(config.source, Source::Window { id: "0x000A12F4".into() });
        assert_eq!(config.codec, CodecChoice::H264);
        assert_eq!((config.resolution, config.fps, config.bitrate_kbps), (1080, 60, 8500));
        assert!(!config.microphone);
        assert_eq!(config.exclusions, vec!["Spotify.exe".to_string()]);
        assert!(!config.bitrate_from_table);
        let mut old = value("configure");
        old["config"].as_object_mut().unwrap().remove("bitrateFromTable");
        let Incoming::Configure { config } = serde_json::from_value(old).unwrap() else {
            panic!("configure without bitrateFromTable did not parse");
        };
        assert!(!config.bitrate_from_table, "a page from before the field: typed");
        assert!(!config.lower_bitrate, "the fixture turns Auto-lower off");
        let mut old = value("configure");
        old["config"].as_object_mut().unwrap().remove("lowerBitrate");
        let Incoming::Configure { config } = serde_json::from_value(old).unwrap() else {
            panic!("configure without lowerBitrate did not parse");
        };
        assert!(config.lower_bitrate, "a page from before the field: Auto-lower on");
    }

    #[test]
    fn encode_on_is_the_gpu_when_missing_and_only_written_for_the_cpu() {
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure-cpu")).unwrap() else { panic!() };
        assert_eq!((config.encode_on, config.codec), (EncodeOn::Cpu, CodecChoice::Av1));
        assert_eq!(serde_json::to_value(&config).unwrap()["encodeOn"], "cpu");
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else { panic!() };
        assert_eq!(config.encode_on, EncodeOn::Gpu, "missing");
        assert!(serde_json::to_value(&config).unwrap().get("encodeOn").is_none(), "the GPU isn't written");
        let mut unknown = value("configure-cpu");
        unknown["config"]["encodeOn"] = "npu".into();
        assert!(serde_json::from_value::<Incoming>(unknown).is_err(), "a third side is refused");

        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(inventory.encode_on, Some(true));
        assert_eq!(inventory.encoders.iter().map(|e| e.cpu).collect::<Vec<_>>(), [false, false, false, true], "missing is false");
        let mut old = value("inventory");
        old.as_object_mut().unwrap().remove("encodeOn");
        assert_eq!(serde_json::from_value::<Inventory>(old).unwrap().encode_on, None, "an older app");
    }

    #[test]
    fn sources_are_a_monitor_or_a_window_only() {
        let mut game = value("configure");
        game["config"]["source"] = serde_json::json!({ "type": "game", "id": "lol" });
        assert!(serde_json::from_value::<Incoming>(game).is_err(), "no Game Source");
        let inventory = value("inventory");
        for cut in ["games", "direct"] {
            assert!(inventory.get(cut).is_none(), "the inventory reports no {cut}");
        }
        let mut older = inventory.clone();
        older["games"] = serde_json::json!([{ "id": "lol", "name": "League of Legends" }]);
        older["direct"] = Value::Bool(true);
        let parsed: Inventory = serde_json::from_value(older).unwrap();
        assert_eq!(serde_json::to_value(Outgoing::Inventory(parsed)).unwrap(), inventory, "nor passes them on");
    }

    #[test]
    fn unknown_message_types_are_ignored() {
        let m: Incoming = serde_json::from_str(r#"{"type":"something_new","x":1}"#).unwrap();
        assert_eq!(m, Incoming::Other);
    }

    #[test]
    fn outgoing_examples_match_the_fixtures() {
        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(inventory.encoders.iter().map(|e| e.reconfigures).collect::<Vec<_>>(), [true, true, true, false], "missing is false");
        assert_eq!(serde_json::to_value(Outgoing::Inventory(inventory)).unwrap(), value("inventory"));
        let state: State = serde_json::from_value(value("state")).unwrap();
        assert_eq!(state.codec, Some(Codec::Av1));
        assert_eq!(serde_json::to_value(Outgoing::State(state)).unwrap(), value("state"));
        let stats = Outgoing::Stats { encoder: "av1_nvenc".into(), fps: 84.2, dropped: 212, speed: Some(0.93), sent_kbps: Some(12100), send_wait: Some(0.03), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: Some(9000) };
        assert_eq!(serde_json::to_value(stats).unwrap(), value("stats"));
        let old = Outgoing::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None, bitrate_kbps: None };
        assert_eq!(serde_json::to_value(old).unwrap(), serde_json::json!({ "type": "stats", "encoder": "av1_nvenc", "fps": 59.8, "dropped": 0 }), "None fields left out");
    }

    #[test]
    fn thumbnail_messages_match_the_fixtures() {
        let image: Value = value("thumbnail");
        let out = Outgoing::Thumbnail { source: Source::Monitor { index: 0 }, jpeg: image["jpeg"].as_str().map(String::from), minimized: None };
        assert_eq!(serde_json::to_value(out).unwrap(), image);
        let minimized = Outgoing::Thumbnail { source: Source::Window { id: "0x000A12F4".into() }, jpeg: None, minimized: Some(true) };
        assert_eq!(serde_json::to_value(minimized).unwrap(), value("thumbnail-minimized"));
    }

    #[test]
    fn codec_choice_fixed() {
        assert_eq!(CodecChoice::Auto.fixed(), None);
        assert_eq!(CodecChoice::H265.fixed(), Some(Codec::H265));
    }

    #[test]
    fn a_config_with_a_transport_reads_without_it() {
        let mut configure = value("configure");
        configure["config"]["transport"] = Value::String("direct".into());
        let Incoming::Configure { config } = serde_json::from_value(configure).unwrap() else { panic!() };
        assert!(serde_json::to_value(&config).unwrap().get("transport").is_none(), "never written");
    }

    #[test]
    fn advanced_is_optional_and_defaults_to_today() {
        let configure: Value = value("configure");
        let c: StreamConfig = serde_json::from_value(configure["config"].clone()).unwrap();
        assert_eq!(c.advanced, Some(Advanced { preset: "p6".into(), tune: "ull".into(), spatial_aq: true, multipass: "qres".into(), keyframe_sec: 4 }));
        assert_eq!(serde_json::to_value(&c).unwrap()["advanced"], configure["config"]["advanced"], "camelCase round trip");
        let mut old = configure["config"].clone();
        old.as_object_mut().unwrap().remove("advanced");
        let c: StreamConfig = serde_json::from_value(old).unwrap();
        assert_eq!(c.advanced, None);
        assert!(serde_json::to_value(&c).unwrap().get("advanced").is_none(), "left out when None");
        assert_eq!(Advanced::default(), Advanced { preset: "p4".into(), tune: "ll".into(), spatial_aq: false, multipass: "off".into(), keyframe_sec: 2 });
    }

    #[test]
    fn the_host_count_keeps_the_upstream_and_the_causes() {
        let count: HostCount = serde_json::from_str(&fixture("count-host")).unwrap();
        let old: HostCount = serde_json::from_value(serde_json::json!({ "watching": 1, "cannotDecode": [], "failed": [], "unreachable": [], "bestCommon": null, "blocked": [], "ingestMbps": null })).unwrap();
        assert_eq!(count.upstream, Some(serde_json::json!({ "kind": "encoder", "fps": 22.8, "target": 90 })));
        assert_eq!(old.upstream, None, "before freeze causes");
        let viewers: Vec<Viewer> = serde_json::from_value(value("viewers")["viewers"].clone()).unwrap();
        assert_eq!(viewers[0].cause, Some(serde_json::json!({ "kind": "pc", "decodeMs": 74.1 })));
    }

    #[test]
    fn host_feeds_match_the_fixtures() {
        let count: HostCount = serde_json::from_str(&fixture("count-host")).unwrap();
        assert_eq!((count.watching, count.ingest_mbps), (3, Some(9.8)));
        assert_eq!(count.advice.cannot_decode, vec!["Dalua".to_string()]);
        assert_eq!(count.advice.best_common, Some(Codec::H264));
        assert_eq!(count.advice.blocked[1], Blocked { codec: Codec::H265, names: vec!["Dalua".into(), "Firefox on Windows".into()] });
        let empty: HostCount = serde_json::from_str(r#"{"type":"count","watching":0,"cannotDecode":[],"failed":[],"unreachable":[],"bestCommon":null,"blocked":[],"ingestMbps":null}"#).unwrap();
        assert_eq!((empty.advice, empty.ingest_mbps), (Advice::default(), None));

        let viewers: Vec<Viewer> = serde_json::from_value(value("viewers")["viewers"].clone()).unwrap();
        assert_eq!(viewers.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Dalua", "tavinho", "Viewer", "Bia"]);
        assert_eq!(viewers.iter().map(|v| v.state).collect::<Vec<_>>(), [ViewerState::Watching, ViewerState::Watching, ViewerState::Connecting, ViewerState::Unreachable], "the three states");
        assert_eq!((viewers[0].freezes, viewers[0].freeze_ms), (Some(2), Some(1400)));
        assert_eq!(viewers[1], Viewer { id: "7c0e2f4a-5d8b-4e1f-9a3c-2b6d8f0e1a47".into(), name: "tavinho".into(), watching: true, state: ViewerState::Watching, freezes: None, freeze_ms: None, cause: None }, "missing until a report");
    }
}
