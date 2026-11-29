//! WebSocket messages (spec 4). Fixed examples shared with the server in docs/protocol/.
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

/// How the media reaches viewers (spec 2026-10-08-direct-mode). Missing = Server, so an older
/// page or saved config reads as Server; written only when Direct.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Server,
    Direct,
}

impl Transport {
    pub fn is_server(&self) -> bool {
        *self == Transport::Server
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    Monitor { index: u32 },
    Window { id: String },
    /// A game's windows, the one to capture chosen by the app as they come and go (`games`, issue #35).
    Game { id: String },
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
    pub codec: CodecChoice,
    pub resolution: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// The page filled the bitrate from the table; under auto it follows the codec going on air.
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
    #[serde(default, skip_serializing_if = "Transport::is_server")]
    pub transport: Transport,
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
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Window {
    pub id: String,
    pub title: String,
    pub exe: String,
}

/// A game source the app offers while one of its windows is open (issue #35).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Game {
    pub id: String,
    pub name: String,
    /// The executables' names (never paths) whose windows make the game: the page tells a window of
    /// the game from another by them (issue #94).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exes: Vec<String>,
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
    /// (an older app, the Mac) is false: a bitrate change Restarts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reconfigures: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    pub monitors: Vec<Monitor>,
    pub windows: Vec<Window>,
    /// Filled by the session from `windows` (`games::available`); missing in older apps and empty on the Mac.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub games: Vec<Game>,
    pub apps: Vec<App>,
    pub encoders: Vec<Encoder>,
    pub microphone: bool,
    pub process_loopback: bool,
    /// The active capture devices (Windows). Missing in older apps and on the Mac: no choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphones: Option<Vec<Microphone>>,
    /// The app can run its own MediaMTX (Direct mode). Missing in older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct: Option<bool>,
    /// The app takes the host page's `quit`. Missing in older apps, so the page hides its button.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quit: Option<bool>,
    /// The app can Replay, so the page shows its controls. Missing in older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<bool>,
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
    /// The VPS part (spec 2026-10-11-live-diagnostics 4.3); None from a live-control before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerHealth>,
    /// The host's side when viewers froze (spec 2026-10-12-freeze-causes 4), kept as sent when
    /// present (a `null` reads as absent, which readers treat the same): the app shows nothing of
    /// it, but headless prints the wire message and the tests round-trip it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<serde_json::Value>,
}

/// The VPS side of the host `count` (spec 2026-10-11-live-diagnostics 4.3): CPU % of the last poll
/// window and frames MediaMTX discarded toward this session's readers in it; null until known.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct ServerHealth {
    pub cpu: Option<f64>,
    pub discarded: Option<u64>,
}

/// One entry of `viewers` (viewers.json): one per page tab.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Viewer {
    pub id: String,
    pub name: String,
    pub watching: bool,
    /// The name comes from a Discord login (viewer-name-gate spec 4.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discord: bool,
    /// Freezes in the last minute from the tab's `playback` reports; None until one arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freezes: Option<u32>,
    #[serde(default, rename = "freezeMs", skip_serializing_if = "Option::is_none")]
    pub freeze_ms: Option<u64>,
    /// Why it froze (spec 2026-10-12-freeze-causes 4), kept as sent when present, as `HostCount::upstream`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<serde_json::Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnnounceMode {
    Off,
    Chat,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnnounceStatus {
    Idle,
    Pending,
    Sent,
    Failed,
    /// A value a newer live-control added: no line for it.
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChatPlace {
    Call,
    Text,
    /// A place a newer live-control added: read as the call's chat.
    #[serde(other)]
    Other,
}

/// Where the announce went (server/src/announce.js `checkResult`); `error` is `no_permission` or `refused`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Chat {
    pub channel: String,
    #[serde(rename = "in", default)]
    pub place: Option<ChatPlace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LinkStatus {
    Linked,
    Failed,
    Pending,
    /// A value a newer live-control added: no line for it.
    #[serde(other)]
    Other,
}

/// This session's last Discord link attempt; `error` is `login_failed` or `bot_unavailable`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Link {
    pub status: LinkStatus,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CallStatus {
    In,
    /// The bot sees the account in no call.
    #[serde(rename = "none")]
    Away,
    /// The bot can't be asked, or a value a newer live-control added.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CallChannel {
    pub id: String,
    pub name: String,
}

/// The call the bot sees the broadcaster in (discord-call-status spec 3.2).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Call {
    pub status: CallStatus,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub guild: Option<String>,
    #[serde(default)]
    pub guild_id: Option<String>,
    #[serde(default)]
    pub channels: Vec<CallChannel>,
    #[serde(default)]
    pub chosen: Option<String>,
}

/// The Discord card's state (announce_state.json, built by server/src/announce.js `msgAnnounceState`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AnnounceState {
    pub available: bool,
    pub mode: AnnounceMode,
    pub status: AnnounceStatus,
    pub paused: bool,
    #[serde(default)]
    pub chat: Option<Chat>,
    /// `not_in_call` or `bot_unavailable`.
    #[serde(default)]
    pub error: Option<String>,
    pub configured: bool,
    pub login: bool,
    #[serde(default)]
    pub link: Option<Link>,
    #[serde(default)]
    pub call: Option<Call>,
}

/// App → control.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Outgoing {
    /// `host`: this app takes the host feeds (`count`, `viewers`, `announce_state`; spec
    /// 2026-10-10-app-host-window 3.3). Every app from this version says so.
    Hello { role: String, secret: String, host: bool },
    Inventory(Inventory),
    State(State),
    /// Encoder and output frame rate, about every 2 s while FFmpeg produces frames, with its recent
    /// speed (`out_time_us` deltas) and the relay's upload (spec 2026-10-11-live-diagnostics 4.1; None fields left out).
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
    /// The local MediaMTX's answer to a `whep_offer`: `session` from `Location` (DELETE only),
    /// `id` from the `ID` header (what its API lists). Both only with 201.
    WhepAnswer {
        rid: String,
        status: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        sdp: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Every 2 s in Direct mode: the path's readiness, its readers' ids and the bytes received.
    Readers {
        ready: bool,
        ids: Vec<String>,
        #[serde(rename = "bytesReceived")]
        bytes_received: u64,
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
    /// The Discord announce choice (announce.json), for live-control's announcer; `remembered` marks
    /// a saved choice resent on join.
    Announce { mode: AnnounceMode, remembered: bool },
    /// The text channel the announce goes to in `guild` (discord_channel.json); `None` is the call's chat.
    DiscordChannel { guild: String, channel: Option<String> },
    /// Unlink: live-control's announcer forgets this invite's Discord account (discord_link.json;
    /// only `username: null`, security-hardening spec 4).
    DiscordLink { username: Option<String> },
    /// How the last save went, as the host page's result line says it (replay_result.json).
    ReplayResult { ok: bool, message: String },
    End,
}

/// Control → app. Anything else the server may send is `Other` and ignored.
#[derive(Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Incoming {
    HelloOk,
    Configure { config: StreamConfig },
    Start,
    Stop,
    /// The host page's "End stream": `end` to the server, stop the stream, exit (the window's End stream).
    Quit,
    RefreshInventory,
    /// What every viewer declares, `None` with no viewer known (spec 2026-10-08-auto-codec-by-audience 3).
    Audience { codecs: Option<Vec<Codec>> },
    Ended { reason: String },
    WhepOffer { rid: String, sdp: String },
    WhepDelete { session: String },
    /// Some host page is connected and visible (spec 2026-10-09-host-thumbnail 3).
    Hosts { open: bool },
    /// The host feeds, only to an app whose hello says `host` (spec 2026-10-10-app-host-window 3.3).
    Count(HostCount),
    Viewers { viewers: Vec<Viewer> },
    AnnounceState(AnnounceState),
    /// The host page's save button (save_replay.json).
    SaveReplay,
    /// The host page's Choose folder (choose_clips_folder.json): the app's picker, no path.
    ChooseClipsFolder,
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
        assert!(serde_json::to_value(Outgoing::Inventory(old)).unwrap().get("microphones").is_none(), "the Mac sends none");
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

    #[test]
    fn replays_messages_and_fields_follow_the_fixtures() {
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("save_replay")).unwrap(), Incoming::SaveReplay);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("choose_clips_folder")).unwrap(), Incoming::ChooseClipsFolder);
        let result = Outgoing::ReplayResult { ok: true, message: "Clip saved: League of Legends, 5:00".into() };
        assert_eq!(serde_json::to_value(&result).unwrap(), value("replay_result"));
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else { panic!("configure") };
        assert_eq!((config.replay, config.replay_minutes, config.transmit), (true, 3, true));
        assert_eq!(config.replay_hotkey, "Ctrl+Shift+5");
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure-game")).unwrap() else { panic!("configure-game") };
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
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("hello_ok")).unwrap(), Incoming::HelloOk);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("start")).unwrap(), Incoming::Start);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("stop")).unwrap(), Incoming::Stop);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("quit")).unwrap(), Incoming::Quit);
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("refresh_inventory")).unwrap(), Incoming::RefreshInventory);
        assert_eq!(
            serde_json::from_str::<Incoming>(&fixture("ended")).unwrap(),
            Incoming::Ended { reason: "app_closed".into() }
        );
        assert_eq!(
            serde_json::from_str::<Incoming>(&fixture("audience")).unwrap(),
            Incoming::Audience { codecs: Some(vec![Codec::Av1, Codec::H264]) }
        );
        assert_eq!(serde_json::from_str::<Incoming>(r#"{"type":"audience","codecs":null}"#).unwrap(), Incoming::Audience { codecs: None });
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
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure-game")).unwrap() else { panic!() };
        assert_eq!(config.source, Source::Game { id: "lol".into() });
        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(inventory.games, vec![Game { id: "lol".into(), name: "League of Legends".into(), exes: vec!["League of Legends.exe".into(), "LeagueClientUx.exe".into(), "LeagueClient.exe".into()] }]);
        let mut old = value("inventory");
        old.as_object_mut().unwrap().remove("games");
        assert!(serde_json::from_value::<Inventory>(old).unwrap().games.is_empty(), "an older app sends none");
    }

    #[test]
    fn unknown_message_types_are_ignored() {
        let m: Incoming = serde_json::from_str(r#"{"type":"something_new","x":1}"#).unwrap();
        assert_eq!(m, Incoming::Other);
    }

    #[test]
    fn host_feeds_arrive_as_incoming() {
        let Incoming::Count(count) = serde_json::from_str(&fixture("count-host")).unwrap() else {
            panic!("count-host did not parse as Count");
        };
        assert_eq!((count.watching, count.ingest_mbps, count.advice.best_common), (3, Some(9.8), Some(Codec::H264)));
        let Incoming::Viewers { viewers } = serde_json::from_str(&fixture("viewers")).unwrap() else {
            panic!("viewers did not parse as Viewers");
        };
        assert_eq!(viewers.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Dalua", "tavinho", "Viewer"]);
        assert_eq!((viewers[0].freezes, viewers[0].freeze_ms), (Some(2), Some(1400)));
        assert_eq!((viewers[1].freezes, viewers[1].freeze_ms), (None, None), "missing until a report");
        let Incoming::AnnounceState(announce) = serde_json::from_str(&fixture("announce_state")).unwrap() else {
            panic!("announce_state did not parse as AnnounceState");
        };
        assert_eq!((announce.mode, announce.status), (AnnounceMode::Chat, AnnounceStatus::Sent));
    }

    #[test]
    fn outgoing_examples_match_the_fixtures() {
        let hello = Outgoing::Hello { role: "app".into(), secret: "PUBLISH_TOKEN".into(), host: true };
        assert_eq!(serde_json::to_value(hello).unwrap(), value("hello-app"));
        assert_eq!(serde_json::to_value(Outgoing::End).unwrap(), value("end"));
        let announce = Outgoing::Announce { mode: AnnounceMode::Chat, remembered: true };
        assert_eq!(serde_json::to_value(announce).unwrap(), value("announce"));
        let channel = Outgoing::DiscordChannel { guild: "345678901234567890".into(), channel: Some("234567890123456789".into()) };
        assert_eq!(serde_json::to_value(channel).unwrap(), value("discord_channel"));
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
    fn unlink_is_discord_link_with_no_username() {
        let unlink = serde_json::to_value(Outgoing::DiscordLink { username: None }).unwrap();
        assert_eq!(unlink, serde_json::from_str::<serde_json::Value>(&fixture("discord_link")).unwrap());
    }

    #[test]
    fn unknown_values_in_announce_state_still_parse() {
        let newer: AnnounceState = serde_json::from_str(
            r#"{"available":true,"mode":"chat","status":"queued","paused":false,"chat":{"channel":"general","in":"thread"},"error":null,"configured":true,"login":true,"link":{"status":"revoked"},"call":{"status":"busy"}}"#,
        )
        .unwrap();
        assert_eq!(newer.status, AnnounceStatus::Other);
        assert_eq!(newer.chat.unwrap().place, Some(ChatPlace::Other));
        assert_eq!(newer.link.unwrap().status, LinkStatus::Other);
        assert_eq!(newer.call.unwrap().status, CallStatus::Unknown);
    }

    #[test]
    fn thumbnail_messages_match_the_fixtures() {
        assert_eq!(serde_json::from_str::<Incoming>(&fixture("hosts")).unwrap(), Incoming::Hosts { open: true });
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
    fn direct_messages_match_the_fixtures() {
        let Incoming::WhepOffer { rid, sdp } = serde_json::from_str(&fixture("whep_offer")).unwrap() else {
            panic!("whep_offer did not parse");
        };
        assert_eq!(rid, "Yk3fQm9TzLwPq2Rs");
        assert!(sdp.starts_with("v=0\r\n"));
        let Incoming::WhepDelete { session } = serde_json::from_str(&fixture("whep_delete")).unwrap() else {
            panic!("whep_delete did not parse");
        };
        let answer: Value = value("whep_answer");
        let out = Outgoing::WhepAnswer {
            rid: rid.clone(),
            status: 201,
            sdp: answer["sdp"].as_str().map(String::from),
            session: Some(session),
            id: answer["id"].as_str().map(String::from),
        };
        assert_eq!(serde_json::to_value(out).unwrap(), answer);
        let refused = Outgoing::WhepAnswer { rid, status: 404, sdp: None, session: None, id: None };
        assert_eq!(serde_json::to_value(refused).unwrap(), serde_json::json!({ "type": "whep_answer", "rid": "Yk3fQm9TzLwPq2Rs", "status": 404 }));
        let readers = Outgoing::Readers { ready: true, ids: vec!["d173a57c-1f7a-46de-9e44-b77d48bb5be4".into()], bytes_received: 14044895 };
        assert_eq!(serde_json::to_value(readers).unwrap(), value("readers"));
    }

    #[test]
    fn transport_is_server_when_missing_and_only_written_when_direct() {
        let Incoming::Configure { config } = serde_json::from_str(&fixture("configure")).unwrap() else { panic!() };
        assert_eq!(config.transport, Transport::Server);
        assert!(serde_json::to_value(&config).unwrap().get("transport").is_none(), "an older server never sees it for Server");
        let state: State = serde_json::from_value(value("state")).unwrap();
        assert_eq!(state.config.transport, Transport::Direct);
        let inventory: Inventory = serde_json::from_value(value("inventory")).unwrap();
        assert_eq!(inventory.direct, Some(true));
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
    fn the_host_count_parses_the_server_part() {
        let count: HostCount = serde_json::from_str(&fixture("count-host")).unwrap();
        assert_eq!(count.server, Some(ServerHealth { cpu: Some(12.5), discarded: Some(0) }));
        let old: HostCount = serde_json::from_value(serde_json::json!({ "watching": 1, "cannotDecode": [], "failed": [], "unreachable": [], "bestCommon": null, "blocked": [], "ingestMbps": null })).unwrap();
        assert_eq!(old.server, None, "a live-control before this version");
        assert_eq!(count.upstream, Some(serde_json::json!({ "kind": "encoder", "fps": 22.8, "target": 90 })));
        assert_eq!(old.upstream, None, "a live-control before freeze causes");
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
        assert_eq!(viewers[1], Viewer { id: "7c0e2f4a-5d8b-4e1f-9a3c-2b6d8f0e1a47".into(), name: "tavinho".into(), watching: true, discord: true, freezes: None, freeze_ms: None, cause: None });
        assert!(!viewers[0].discord, "missing discord is false");

        let a: AnnounceState = serde_json::from_str(&fixture("announce_state")).unwrap();
        assert_eq!((a.available, a.mode, a.status, a.paused, a.configured, a.login), (true, AnnounceMode::Chat, AnnounceStatus::Sent, false, true, true));
        assert_eq!(a.chat, Some(Chat { channel: "general".into(), place: Some(ChatPlace::Call), error: None }));
        assert_eq!((a.error, a.link), (None, None));
        let call = a.call.unwrap();
        assert_eq!((call.status, call.channel.as_deref(), call.guild.as_deref(), call.guild_id.as_deref()), (CallStatus::In, Some("General"), Some("Server X"), Some("345678901234567890")));
        assert_eq!(call.channels, vec![CallChannel { id: "234567890123456789".into(), name: "lives".into() }]);
        assert_eq!(call.chosen.as_deref(), Some("234567890123456789"));

        let other: AnnounceState = serde_json::from_str(r#"{"type":"announce_state","available":false,"mode":"off","status":"failed","paused":true,"chat":null,"error":"not_in_call","configured":true,"login":false,"link":{"status":"failed","error":"login_failed"},"call":{"status":"none"}}"#).unwrap();
        assert_eq!((other.mode, other.status, other.error.as_deref()), (AnnounceMode::Off, AnnounceStatus::Failed, Some("not_in_call")));
        assert_eq!(other.link, Some(Link { status: LinkStatus::Failed, username: None, error: Some("login_failed".into()) }));
        assert_eq!(other.call.map(|c| c.status), Some(CallStatus::Away));
        let older: AnnounceState = serde_json::from_str(r#"{"available":true,"mode":"chat","status":"idle","paused":false,"chat":null,"error":null,"configured":true,"login":true,"link":null}"#).unwrap();
        assert_eq!(older.call, None, "an older server sends no call");
    }
}
