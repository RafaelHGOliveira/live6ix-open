//! The Stream's lifecycle (GLOSSARY "Stream"): the state everyone sees and the message it carries,
//! and which Source the transmitter captures for a game Source (issue #35): the window chosen, the
//! wait for the game's next one, and the window whose capture ended. Pure: the session loop
//! (`app.rs`) feeds it Start, Stop, the transmitter's status, the game tick and Configure (time
//! injected), and carries out what it answers: spawn, stop, report.
use crate::config;
use crate::games;
use crate::protocol::{Codec, Inventory, Source, StreamConfig, StreamState};
use crate::transmitter::{CAPTURE_GONE, Status};
use std::time::Duration;
use tokio::time::Instant;

pub const SOURCE_GONE: &str = "That window or monitor is gone. Pick another source.";
/// Start needs Transmit or Replay (issue #49): the page says so first, this is for what gets past it.
pub const BOTH_OFF: &str = "Turn on Transmit or Replay.";
/// A game source on air with none of its windows open (the client comes back a moment after the
/// match): how long the Stream waits before it ends as for a closed window (issue #35).
pub const GAME_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Stream {
    state: StreamState,
    codec: Option<Codec>,
    message: Option<String>,
    /// What the transmitter captures: the config's source, or the game's window it chose (issue
    /// #35); None once that capture ended by itself.
    capturing: Option<Source>,
    /// A game source on air with none of its windows open since then (`game_step`); the
    /// transmitter is gone meanwhile.
    game_lost: Option<Instant>,
    /// A game's window whose capture ended by itself, skipped while it is still listed (issue #35).
    ended: Option<Source>,
    /// Reported `streaming` once in this Live (the Host page's `streamed`): `stopped` is a Pause
    /// from then on (issue #130). Replay only is never `streaming`, so it doesn't count.
    streamed: bool,
}

impl Default for Stream {
    fn default() -> Self {
        Stream { state: StreamState::Stopped, codec: None, message: None, capturing: None, game_lost: None, ended: None, streamed: false }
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

/// The game tick's answer (`Stream::game_step`).
#[derive(Debug, PartialEq)]
pub enum Step {
    Keep,
    /// Another of the game's windows: the Stream Restarts on it.
    Follow(Source),
    /// None for `GAME_WAIT`: the Stream ended as for a closed window; stop the transmitter, report.
    End,
}

/// The transmitter says the game's window it captured closed (the match ended): not an error, the
/// game's next window goes on air (`Stream::window_closed`).
pub fn game_window_closed(source: &Source, status: &Status) -> bool {
    matches!(status, Status::Error(m) if m == CAPTURE_GONE) && matches!(source, Source::Game { .. })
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

    /// When the game's windows went away, while the Stream waits for the next one.
    pub fn game_lost(&self) -> Option<Instant> {
        self.game_lost
    }

    /// The game's window skipped since its capture ended.
    pub fn ended(&self) -> Option<&Source> {
        self.ended.as_ref()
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

    /// What the transmitter captures for `source` now (`games::follow`, issue #35).
    pub fn capture(&self, source: &Source, inventory: &Inventory) -> Option<Source> {
        games::follow(source, inventory, self.capturing.as_ref(), self.ended.as_ref())
    }

    /// What a new transmitter captures for `source`: itself, or the game's window open now (issue
    /// #35). None: the game has none. A Stream that was on (`following`) waits for one (`game_step`:
    /// a viewer joining must not end it between matches); a Start ends as a closed window does.
    pub fn begin(&mut self, source: &Source, inventory: &Inventory, following: bool, now: Instant) -> Option<Source> {
        let source = if matches!(source, Source::Game { .. }) {
            let Some(window) = self.capture(source, inventory) else {
                self.capturing = None;
                self.codec = None;
                if following {
                    self.game_lost.get_or_insert(now);
                    self.state = StreamState::Restarting;
                    self.message = None;
                } else {
                    self.game_lost = None;
                    self.state = StreamState::Error;
                    self.message = Some(CAPTURE_GONE.into());
                }
                return None;
            };
            window
        } else {
            source.clone()
        };
        self.capturing = Some(source.clone());
        self.game_lost = None;
        Some(source)
    }

    /// The transmitter for `begin`'s Source started.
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
        self.capturing = None;
        self.game_lost = None;
        self.ended = None;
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

    /// After `game_window_closed`, its transmitter stopped: that window is skipped while it is still
    /// listed, so a capture that keeps ending can't Restart on it in a loop; the wait starts `now`.
    pub fn window_closed(&mut self, now: Instant) {
        self.ended = self.capturing.take();
        self.game_lost = Some(now);
        self.state = StreamState::Restarting;
        self.codec = None;
    }

    /// The game's window to capture now against the one on air: another one Restarts on it; none
    /// for `GAME_WAIT` ends the Stream as a closed window does. Only while a game Source follows.
    pub fn game_step(&mut self, source: &Source, inventory: &Inventory, now: Instant) -> Step {
        if let Some(Source::Window { id }) = &self.ended
            && !inventory.windows.iter().any(|w| &w.id == id)
        {
            self.ended = None;
        }
        match self.capture(source, inventory) {
            Some(window) if self.capturing.as_ref() != Some(&window) => Step::Follow(window),
            Some(_) => Step::Keep,
            None => {
                let since = *self.game_lost.get_or_insert(now);
                if now.duration_since(since) < GAME_WAIT {
                    return Step::Keep;
                }
                self.capturing = None;
                self.game_lost = None;
                self.ended = None;
                self.state = StreamState::Error;
                self.codec = None;
                self.message = Some(CAPTURE_GONE.into());
                Step::End
            }
        }
    }

    /// The form's settings against the Stream: a gone source (spec 5: whoever streams picks another;
    /// never a whole monitor on their behalf) or both outputs off on air is refused; a config past
    /// either refusal ends it. A known game stays chosen while it is closed (`config::reconcile`).
    pub fn configure(&mut self, config: &StreamConfig, inventory: &Inventory, running: bool) -> Configure {
        let game = matches!(&config.source, Source::Game { id } if games::known(id, inventory));
        if !game && !config::source_exists(&config.source, inventory) {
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
    /// Configure refuses it, never handed to FFmpeg. A game without a window is `begin`'s to explain.
    pub fn listed(&mut self, source: &Source, inventory: &Inventory) -> bool {
        if !matches!(source, Source::Game { .. }) && !config::source_exists(source, inventory) {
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

    fn lol() -> Source {
        Source::Game { id: "lol".into() }
    }

    fn window(id: &str) -> Source {
        Source::Window { id: id.into() }
    }

    fn config(source: Source, transmit: bool, replay: bool) -> StreamConfig {
        StreamConfig { source, transmit, replay, ..config::default_config(&[Codec::H264], &[]) }
    }

    /// On air on the game's match window 0x2, as after a Start.
    fn on_the_match(now: Instant) -> (Stream, Inventory) {
        let inv = inventory(&[("0x1", "LeagueClientUx.exe"), ("0x2", "League of Legends.exe")]);
        let mut s = Stream::default();
        assert_eq!(s.begin(&lol(), &inv, false, now), Some(window("0x2")), "the match before the client");
        s.spawned();
        s.status(Status::Streaming(Codec::H264));
        (s, inv)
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
    fn start_with_the_game_closed_ends_as_a_closed_window_and_a_restart_while_waiting_waits() {
        let t0 = Instant::now();
        let closed = inventory(&[]);
        let mut s = Stream::default();
        assert_eq!(s.begin(&lol(), &closed, false, t0), None);
        assert_eq!((s.state(), s.message(), s.game_lost()), (StreamState::Error, Some(CAPTURE_GONE), None), "a Start: not the refused-configure message");
        let (mut s, _) = on_the_match(t0);
        s.window_closed(t0);
        // A viewer joins between matches: the Restart finds no window and keeps waiting, same clock.
        assert_eq!(s.begin(&lol(), &closed, true, t0 + Duration::from_secs(5)), None);
        assert_eq!((s.state(), s.message(), s.game_lost()), (StreamState::Restarting, None, Some(t0)));
    }

    #[test]
    fn an_ended_window_is_skipped_while_listed_and_forgotten_once_it_leaves() {
        let t0 = Instant::now();
        let (mut s, inv) = on_the_match(t0);
        assert!(game_window_closed(&lol(), &Status::Error(CAPTURE_GONE.into())));
        assert!(!game_window_closed(&window("0x2"), &Status::Error(CAPTURE_GONE.into())), "a window Source ends");
        assert!(!game_window_closed(&lol(), &Status::Error("FFmpeg failed: x".into())));
        s.window_closed(t0);
        assert_eq!((s.state(), s.codec(), s.ended()), (StreamState::Restarting, None, Some(&window("0x2"))));
        // The match window is still listed: the client goes on air, never the ended one again.
        assert_eq!(s.game_step(&lol(), &inv, t0), Step::Follow(window("0x1")));
        assert_eq!(s.begin(&lol(), &inv, true, t0), Some(window("0x1")));
        assert_eq!(s.game_lost(), None, "on air again");
        s.spawned();
        assert_eq!(s.game_step(&lol(), &inv, t0), Step::Keep, "the window on air");
        // Gone from the list, it is forgotten: the next match's window goes on air.
        let client = inventory(&[("0x1", "LeagueClientUx.exe")]);
        assert_eq!(s.game_step(&lol(), &client, t0), Step::Keep);
        assert_eq!(s.ended(), None);
        let next = inventory(&[("0x1", "LeagueClientUx.exe"), ("0x2", "League of Legends.exe")]);
        assert_eq!(s.game_step(&lol(), &next, t0), Step::Follow(window("0x2")));
    }

    #[test]
    fn no_window_for_the_game_wait_ends_the_stream() {
        let t0 = Instant::now();
        let (mut s, _) = on_the_match(t0);
        s.window_closed(t0);
        let closed = inventory(&[]);
        assert_eq!(s.game_step(&lol(), &closed, t0 + GAME_WAIT - Duration::from_millis(1)), Step::Keep);
        assert_eq!(s.game_lost(), Some(t0), "the wait keeps its start");
        assert_eq!(s.game_step(&lol(), &closed, t0 + GAME_WAIT), Step::End);
        assert_eq!((s.state(), s.codec(), s.message(), s.game_lost(), s.ended()), (StreamState::Error, None, Some(CAPTURE_GONE), None, None));
    }

    #[test]
    fn a_game_window_that_comes_back_in_time_restarts_on_it() {
        let t0 = Instant::now();
        let (mut s, inv) = on_the_match(t0);
        s.window_closed(t0);
        assert_eq!(s.game_step(&lol(), &inventory(&[]), t0 + Duration::from_secs(2)), Step::Keep, "waiting");
        assert_eq!(s.ended(), None, "0x2 left the list");
        assert_eq!(s.game_step(&lol(), &inv, t0 + Duration::from_secs(4)), Step::Follow(window("0x2")), "the next match");
    }

    #[test]
    fn configure_refuses_and_clears_both_off_and_a_gone_source() {
        let inv = inventory(&[("0x1", "Spotify.exe")]);
        let monitor = Source::Monitor { index: 0 };
        // (message before, state before, running, config, verdict, message after, state after)
        let table = [
            (None, StreamState::Stopped, false, config(window("0x9"), true, false), Configure::Refused, Some(SOURCE_GONE), StreamState::Error),
            (None, StreamState::Streaming, true, config(window("0x9"), true, false), Configure::Refused, Some(SOURCE_GONE), StreamState::Streaming),
            (None, StreamState::Stopped, false, config(lol(), true, false), Configure::Take, None, StreamState::Stopped),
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
        assert!(s.listed(&lol(), &inv), "begin's to explain");
        assert!(!s.listed(&window("0x9"), &inv));
        assert_eq!((s.message(), s.state(), s.codec()), (Some(SOURCE_GONE), StreamState::Error, None));
        assert!(s.refused());
    }

    #[test]
    fn stop_and_a_failure_clear_what_the_stream_showed() {
        let t0 = Instant::now();
        let (mut s, _) = on_the_match(t0);
        s.window_closed(t0);
        s.stop();
        assert_eq!((s.state(), s.codec(), s.message(), s.game_lost(), s.ended()), (StreamState::Stopped, None, None, None, None));
        assert_eq!(s.capture(&lol(), &inventory(&[("0x2", "League of Legends.exe")])), Some(window("0x2")), "nothing skipped after Stop");
        s.failed("MediaMTX failed: x".into());
        assert_eq!((s.state(), s.codec(), s.message()), (StreamState::Error, None, Some("MediaMTX failed: x")));
        assert!(s.off_air());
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
