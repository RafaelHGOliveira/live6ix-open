//! The Stream's lifecycle (GLOSSARY "Stream"): the state everyone sees and the message it carries.
//! Pure: the session loop (`app.rs`) feeds it Start, Stop, the transmitter's status and Configure,
//! and carries out what it answers: spawn, stop, report.
use crate::config;
use crate::protocol::{Codec, Inventory, Source, StreamConfig, StreamState};
use crate::transmitter::Status;

pub const SOURCE_GONE: &str = "That window or monitor is gone. Pick another source.";
/// Start needs Transmit or Replay (issue #49): the page says so first, this is for what gets past it.
pub const BOTH_OFF: &str = "Turn on Transmit or Replay.";

#[derive(Debug)]
pub struct Stream {
    state: StreamState,
    codec: Option<Codec>,
    message: Option<String>,
    /// Reported `streaming` once in this Live (the Host page's `streamed`): `stopped` is a Pause
    /// from then on (issue #130). Replay only is never `streaming`, so it doesn't count.
    streamed: bool,
}

impl Default for Stream {
    fn default() -> Self {
        Stream { state: StreamState::Stopped, codec: None, message: None, streamed: false }
    }
}

/// What a Configure does to the Stream (`Stream::configure`).
#[derive(Debug, PartialEq)]
pub enum Configure {
    /// Refused: the message says why; report it and go no further.
    Refused,
    /// The refusal it shows is over: report, then take the config.
    Cleared,
    /// Nothing to show: take the config.
    Take,
}

impl Stream {
    pub fn state(&self) -> StreamState {
        self.state
    }

    pub fn codec(&self) -> Option<Codec> {
        self.codec
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// The Stream has been on air in this Live: the Card reads Paused, not Stopped (`ui_text::status_text`).
    pub fn streamed(&self) -> bool {
        self.streamed
    }

    /// The state just reported (`reported`): the first `streaming` makes this Live's Stops Pauses.
    /// Neither Stop nor anything else forgets it; a new Live is a new `Stream`.
    pub fn heard(&mut self, reported: StreamState) {
        self.streamed |= reported == StreamState::Streaming;
    }

    /// The state as everyone else hears it: Replay only is never `streaming` nor `restarting`, so the
    /// Viewers see a Live that hasn't started, whatever FFmpeg is doing (issue #49).
    pub fn reported(&self, transmit: bool) -> StreamState {
        match self.state {
            StreamState::Streaming | StreamState::Restarting if !transmit => StreamState::Replay,
            state => state,
        }
    }

    /// Stopped or errored is off air: `Status::Error` and `Status::Stopped` come after the
    /// transmitter's FFmpeg exited, though the transmitter stays until the next Start.
    pub fn off_air(&self) -> bool {
        matches!(self.state, StreamState::Stopped | StreamState::Error)
    }

    /// A Configure for a gone source is refused: the config still names the previous source, which
    /// the form no longer shows.
    pub fn refused(&self) -> bool {
        self.message.as_deref() == Some(SOURCE_GONE)
    }

    /// What the transmitter captures for `source` now: itself while it exists.
    pub fn capture(&self, source: &Source, inventory: &Inventory) -> Option<Source> {
        config::source_exists(source, inventory).then(|| source.clone())
    }

    /// The transmitter started.
    pub fn spawned(&mut self) {
        self.state = StreamState::Restarting;
        self.codec = None;
        self.message = None;
    }

    /// The Stream ended in an error the session found (Direct's MediaMTX), not the transmitter.
    pub fn failed(&mut self, message: String) {
        self.state = StreamState::Error;
        self.codec = None;
        self.message = Some(message);
    }

    pub fn stop(&mut self) {
        self.state = StreamState::Stopped;
        self.codec = None;
        self.message = None;
    }

    /// The transmitter's word on the Stream; its other statuses aren't the Stream's.
    pub fn status(&mut self, status: Status) {
        match status {
            Status::Streaming(c) => {
                self.state = StreamState::Streaming;
                self.codec = Some(c);
                self.message = None;
            }
            Status::Restarting => self.state = StreamState::Restarting,
            Status::Stopped => {
                self.state = StreamState::Stopped;
                self.codec = None;
            }
            Status::Error(m) => {
                self.state = StreamState::Error;
                self.codec = None;
                self.message = Some(m);
            }
            _ => {}
        }
    }

    /// The form's settings against the Stream: a gone source (spec 5: whoever streams picks another;
    /// never a whole monitor on their behalf) or both outputs off on air is refused; a config past
    /// either refusal ends it.
    pub fn configure(&mut self, config: &StreamConfig, inventory: &Inventory, running: bool) -> Configure {
        if !config::source_exists(&config.source, inventory) {
            self.message = Some(SOURCE_GONE.into());
            if !running {
                self.state = StreamState::Error;
            }
            return Configure::Refused;
        }
        if !config.transmit && !config.replay && running {
            self.message = Some(BOTH_OFF.into());
            return Configure::Refused;
        }
        if self.message.as_deref() == Some(BOTH_OFF) {
            self.message = None;
            return Configure::Cleared;
        }
        if self.refused() {
            // The source the page now shows exists: the refusal is over (and with it the thumbnail's pause).
            self.message = None;
            if self.state == StreamState::Error {
                self.state = StreamState::Stopped;
            }
            return Configure::Cleared;
        }
        Configure::Take
    }

    /// Start with neither Transmit nor Replay is refused (issue #49). True: it may start.
    pub fn startable(&mut self, config: &StreamConfig) -> bool {
        if !config.transmit && !config.replay {
            self.message = Some(BOTH_OFF.into());
            return false;
        }
        true
    }

    /// Start against the list just refreshed: a window closed since the page's list is refused as
    /// Configure refuses it, never handed to FFmpeg.
    pub fn listed(&mut self, source: &Source, inventory: &Inventory) -> bool {
        if !config::source_exists(source, inventory) {
            self.message = Some(SOURCE_GONE.into());
            self.state = StreamState::Error;
            self.codec = None;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Window;

    fn inventory(windows: &[(&str, &str)]) -> Inventory {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        let mut inv: Inventory = serde_json::from_str(&text).unwrap();
        inv.windows = windows.iter().map(|(id, exe)| Window { id: (*id).into(), title: "t".into(), exe: (*exe).into() }).collect();
        inv
    }

    fn window(id: &str) -> Source {
        Source::Window { id: id.into() }
    }

    fn config(source: Source, transmit: bool, replay: bool) -> StreamConfig {
        StreamConfig { source, transmit, replay, ..config::default_config(&[Codec::H264], &[]) }
    }

    #[test]
    fn the_transmitters_statuses_set_the_state_and_its_message() {
        let mut s = Stream::default();
        // (status, state, codec, message)
        let table = [
            (Status::Streaming(Codec::Av1), StreamState::Streaming, Some(Codec::Av1), None),
            (Status::Restarting, StreamState::Restarting, Some(Codec::Av1), None),
            (Status::Error("boom".into()), StreamState::Error, None, Some("boom")),
            (Status::Stopped, StreamState::Stopped, None, Some("boom")),
            (Status::Warnings(vec!["w".into()]), StreamState::Stopped, None, Some("boom")),
            (Status::Streaming(Codec::H264), StreamState::Streaming, Some(Codec::H264), None),
            (Status::Bitrate(5000), StreamState::Streaming, Some(Codec::H264), None),
        ];
        for (status, state, codec, message) in table {
            let seen = format!("{status:?}");
            s.status(status);
            assert_eq!((s.state(), s.codec(), s.message()), (state, codec, message), "after {seen}");
        }
    }

    #[test]
    fn replay_only_is_reported_as_replay_while_ffmpeg_runs() {
        let mut s = Stream::default();
        for (status, transmit, reported) in [
            (Status::Restarting, false, StreamState::Replay),
            (Status::Streaming(Codec::H264), false, StreamState::Replay),
            (Status::Streaming(Codec::H264), true, StreamState::Streaming),
            (Status::Error("x".into()), false, StreamState::Error),
            (Status::Stopped, false, StreamState::Stopped),
        ] {
            s.status(status);
            assert_eq!(s.reported(transmit), reported);
        }
    }

    #[test]
    fn configure_refuses_and_clears_both_off_and_a_gone_source() {
        let inv = inventory(&[("0x1", "Spotify.exe")]);
        let monitor = Source::Monitor { index: 0 };
        // (message before, state before, running, config, verdict, message after, state after)
        let table = [
            (None, StreamState::Stopped, false, config(window("0x9"), true, false), Configure::Refused, Some(SOURCE_GONE), StreamState::Error),
            (None, StreamState::Streaming, true, config(window("0x9"), true, false), Configure::Refused, Some(SOURCE_GONE), StreamState::Streaming),
            (None, StreamState::Streaming, true, config(monitor.clone(), false, false), Configure::Refused, Some(BOTH_OFF), StreamState::Streaming),
            (None, StreamState::Stopped, false, config(monitor.clone(), false, false), Configure::Take, None, StreamState::Stopped),
            (Some(BOTH_OFF), StreamState::Stopped, false, config(monitor.clone(), true, false), Configure::Cleared, None, StreamState::Stopped),
            (Some(SOURCE_GONE), StreamState::Error, false, config(window("0x1"), true, false), Configure::Cleared, None, StreamState::Stopped),
            (Some(SOURCE_GONE), StreamState::Streaming, true, config(monitor.clone(), true, true), Configure::Cleared, None, StreamState::Streaming),
            (Some("FFmpeg failed: x"), StreamState::Error, false, config(monitor.clone(), true, false), Configure::Take, Some("FFmpeg failed: x"), StreamState::Error),
        ];
        for (i, (message, state, running, config, verdict, after, state_after)) in table.into_iter().enumerate() {
            let mut s = Stream { state, message: message.map(String::from), ..Stream::default() };
            assert_eq!(s.configure(&config, &inv, running), verdict, "case {i}");
            assert_eq!((s.message(), s.state()), (after, state_after), "case {i}");
        }
    }

    #[test]
    fn start_refuses_both_off_and_a_window_closed_since_the_list() {
        let inv = inventory(&[("0x1", "Spotify.exe")]);
        let mut s = Stream::default();
        assert!(!s.startable(&config(window("0x1"), false, false)));
        assert_eq!((s.message(), s.state()), (Some(BOTH_OFF), StreamState::Stopped));
        assert!(s.startable(&config(window("0x1"), false, true)), "Replay only");
        assert!(s.listed(&window("0x1"), &inv));
        assert!(!s.listed(&window("0x9"), &inv));
        assert_eq!((s.message(), s.state(), s.codec()), (Some(SOURCE_GONE), StreamState::Error, None));
        assert!(s.refused());
    }

    #[test]
    fn stop_and_a_failure_clear_what_the_stream_showed() {
        let mut s = Stream::default();
        s.spawned();
        s.status(Status::Error("boom".into()));
        s.stop();
        assert_eq!((s.state(), s.codec(), s.message()), (StreamState::Stopped, None, None));
        s.failed("MediaMTX failed: x".into());
        assert_eq!((s.state(), s.codec(), s.message()), (StreamState::Error, None, Some("MediaMTX failed: x")));
        assert!(s.off_air());
    }

    #[test]
    fn the_capture_is_the_source_while_it_is_listed() {
        let s = Stream::default();
        let inv = inventory(&[("0x1", "notepad.exe")]);
        assert_eq!(s.capture(&window("0x1"), &inv), Some(window("0x1")));
        assert_eq!(s.capture(&window("0x9"), &inv), None);
        assert_eq!(s.capture(&Source::Monitor { index: 0 }, &inv), Some(Source::Monitor { index: 0 }));
        assert_eq!(s.capture(&Source::Monitor { index: 3 }, &inv), None);
    }

    #[test]
    fn streamed_once_reported_streaming_and_kept_after_stop() {
        let mut s = Stream::default();
        assert!(!s.streamed(), "a new Live");
        s.spawned();
        s.status(Status::Streaming(Codec::Av1));
        s.heard(s.reported(false));
        assert!(!s.streamed(), "Replay only is never streaming");
        s.heard(s.reported(true));
        assert!(s.streamed());
        s.stop();
        s.heard(s.reported(true));
        assert!(s.streamed(), "a Pause keeps it");
        s.failed("MediaMTX failed: x".into());
        assert!(s.streamed());
    }
}
