//! The host screen (spec 2026-10-10-app-host-window 5.2–5.5, 5.7): what `page.js`'s hostMode drew,
//! as plain state (stats.js and the stats parts of the live diagnostics live in `stats`). Session events come in with their arrival time (`clock::now_ms`); `tick` is the
//! page's once-a-second check. The form and the Discord card are their own models.
use super::discord::Discord;
use super::form::Form;
use crate::advice::{Part, advice_lines};
use crate::bitrate::codec_name;
use crate::chime::{Cue, Tone};
use crate::config::Chime;
use crate::control::Event;
use crate::presence::{self, Action, Line, Presence};
use crate::preview::{Still, StillView, still_view};
use crate::protocol::{ServerHealth, State, StreamState, Viewer};
use crate::stats::{Sample, StatsPart, freeze_note, server_parts, stats_parts, upstream_line};

/// An `ended` reason as the page's `REASONS` said it (server/public/page.js).
pub fn ended_text(reason: &str) -> &'static str {
    match reason {
        "grace_expired" => "Stream ended: the app lost connection.",
        "replaced" => "Stream ended: the broadcaster opened a new one.",
        "server_stopped" => "Stream ended: the server restarted.",
        "ended_by_admin" => "Stream ended by the server admin.",
        "update_required" => "Stream ended: the broadcaster's app needs an update.",
        _ => "Stream ended.",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Badge {
    #[default]
    Waiting,
    Live,
    Restarting,
    /// Stopped before this session's first live (page.js: Ready).
    Ready,
    /// Stopped after a live: the Stream paused, the Live kept (page.js: Paused).
    Paused,
    Error,
    Reconnecting,
    Ended,
}

impl Badge {
    pub fn text(self) -> &'static str {
        match self {
            Badge::Waiting => "Waiting",
            Badge::Live => "Live",
            Badge::Restarting => "Restarting",
            Badge::Ready => "Ready",
            Badge::Paused => "Paused",
            Badge::Error => "Error",
            Badge::Reconnecting => "Reconnecting",
            Badge::Ended => "Ended",
        }
    }

    /// Its look in the window (main.slint's `badge-kind`).
    pub fn kind(self) -> &'static str {
        match self {
            Badge::Waiting => "waiting",
            Badge::Live => "live",
            Badge::Restarting => "restarting",
            Badge::Ready | Badge::Paused => "stopped",
            Badge::Error => "error",
            Badge::Reconnecting => "reconnecting",
            Badge::Ended => "ended",
        }
    }
}

/// A field that holds focus: never redrawn while it does (spec 5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Source,
    Codec,
    Resolution,
    Fps,
    Bitrate,
    Transport,
    Channel,
}

impl Field {
    /// main.slint's name for it (`field-focus`).
    pub fn named(name: &str) -> Option<Field> {
        Some(match name {
            "source" => Field::Source,
            "codec" => Field::Codec,
            "resolution" => Field::Resolution,
            "fps" => Field::Fps,
            "bitrate" => Field::Bitrate,
            "transport" => Field::Transport,
            "channel" => Field::Channel,
            _ => return None,
        })
    }
}

/// The room log's color for an action (main.slint's `kind`; style.css's `data-kind`).
pub fn log_kind(action: Action) -> &'static str {
    match action {
        Action::StartedWatching => "watching",
        Action::OpenedThePage => "page",
        Action::StoppedWatching => "stopped",
        Action::Left => "left",
    }
}

/// A warning line as one text. Names are plain text: never parsed, never markup.
pub fn line_text(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) | Part::Name(t) => t.as_str(),
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct HostView {
    pub form: Form,
    pub discord: Discord,
    pub chime: Chime,
    /// The room log, newest first.
    pub log: Vec<Line>,
    state: Option<State>,
    online: bool,
    /// Online once in this session: a drop reads "Reconnecting", not "Waiting".
    was_online: bool,
    watching: Option<u32>,
    ingest_mbps: Option<f64>,
    /// The count's VPS part and the host's side of a freeze, as sent (stats.js reads them).
    server: Option<ServerHealth>,
    upstream: Option<serde_json::Value>,
    stats: Option<Sample>,
    still: Option<Still>,
    /// The last `viewers` list, kept across reconnections.
    room: Option<Vec<Viewer>>,
    presence: Presence,
    /// The `ended` reason's text: every control is off after it.
    ended: Option<&'static str>,
    /// A new link is being created (the session expired).
    creating: bool,
    /// This session has been live: Paused, not Ready, and Start reads Resume (page.js `streamed`).
    streamed: bool,
    cue: Cue,
    focused: Option<Field>,
}

impl HostView {
    /// A new session: a new room, card and form; the chime's settings stay.
    pub fn new_session(&mut self) {
        *self = HostView { chime: self.chime, ..HostView::default() };
    }

    /// One session event; `at` is when it arrived. Returns the chime to play, if any.
    pub fn apply(&mut self, event: Event, at: u64) -> Option<Tone> {
        match event {
            Event::Inventory(inventory) => self.form.set_inventory(inventory),
            Event::State(state) => {
                let was_live = self.live();
                self.form.state_config(&state.config);
                self.streamed |= state.state == StreamState::Streaming;
                self.state = Some(state);
                self.left_air(was_live);
            }
            Event::Online { online } => {
                let was_live = self.live();
                self.online = online;
                self.was_online |= online;
                self.left_air(was_live);
            }
            Event::Count(count) => {
                // Only while live: stopping or restarting drops every viewer at once, which is no news.
                let tone = self.cue.count(count.watching, self.live());
                self.watching = Some(count.watching);
                self.ingest_mbps = count.ingest_mbps;
                self.server = count.server;
                self.upstream = count.upstream;
                self.form.set_advice(count.advice);
                return tone.filter(|_| self.chime.on);
            }
            Event::Viewers { viewers } => {
                self.room = Some(viewers);
                self.settle(at);
            }
            Event::AnnounceState(announce) => {
                self.discord.announce_state(announce);
                self.release_hidden_channel();
            }
            Event::Stats { encoder, fps, dropped, speed, sent_kbps, send_wait, encoder_use, encoder_others, bitrate_kbps } => {
                self.stats = Some(Sample { encoder, fps, dropped, speed, sent_kbps, send_wait, encoder_use, encoder_others, bitrate_kbps, at })
            }
            Event::Thumbnail(still) => self.still = Some(still),
            Event::Ended { reason } => {
                self.ended = Some(ended_text(&reason));
                self.discord.end();
            }
            Event::DiscordLogin { ok } => self.discord.login_result(ok),
            // The result reaches the Card through `Ui::warn`; this screen has no Replay (#33, parked).
            Event::ReplayResult { .. } | Event::ClipsFolder { .. } => {}
        }
        None
    }

    /// The page's once-a-second check: a room change that lasted becomes a log line. The stats and
    /// still freshness are read when drawn.
    pub fn tick(&mut self, now: u64) {
        if self.ended.is_none() {
            self.settle(now);
        }
    }

    fn settle(&mut self, now: u64) {
        let Some(room) = &self.room else { return };
        let (presence, lines) = presence::settle(&self.presence, room, self.live(), now);
        self.presence = presence;
        if !lines.is_empty() {
            self.log = presence::append_log(&self.log, &lines);
        }
    }

    /// Off air from live (stopped, restarting, the socket down): whoever watched comes back with
    /// the stream, which is no news, and the encoder line goes.
    fn left_air(&mut self, was_live: bool) {
        if was_live && !self.live() {
            self.presence = presence::off_air(&self.presence, self.room.as_deref());
        }
        if !self.live() {
            self.stats = None;
        }
    }

    /// "The session expired; creating a new link…": no commands until the new session.
    pub fn creating(&mut self) {
        self.creating = true;
    }

    /// A field took or gave up focus. The focused list keeps the rows it shows for its pick; every
    /// other one lets go, also when focus moved on before the old field's blur arrived.
    pub fn focus(&mut self, field: Field, on: bool) {
        if on {
            self.focused = Some(field);
        } else if self.focused == Some(field) {
            self.focused = None;
        } else {
            return;
        }
        let held = self.focused;
        self.form.hold_sources(held == Some(Field::Source));
        self.form.hold_codecs(held == Some(Field::Codec));
        self.discord.hold_channels(held == Some(Field::Channel));
    }

    /// "Change" on the Discord card: the linked view, and with it "Announce in", gives way to the login.
    pub fn change_link(&mut self) {
        self.discord.change();
        self.release_hidden_channel();
    }

    /// Slint sends no focus-out for an element it destroys: when "Announce in" leaves the window while
    /// it holds focus, its hold ends here, or the next pick would read the old server's rows.
    fn release_hidden_channel(&mut self) {
        let d = &self.discord;
        if self.focused == Some(Field::Channel) && !(d.shown() && d.linked_view() && d.channel_shown()) {
            self.focus(Field::Channel, false);
        }
    }

    /// Not focused: the window may redraw it.
    pub fn is_free(&self, field: Field) -> bool {
        self.focused != Some(field)
    }

    /// Streaming, the server connected, the session not ended (page.js `isLive`).
    pub fn live(&self) -> bool {
        self.ended.is_none() && self.online && self.state.as_ref().is_some_and(|s| s.state == StreamState::Streaming)
    }

    /// The session takes commands: not ended, no new link on its way.
    pub fn controls(&self) -> bool {
        self.ended.is_none() && !self.creating
    }

    pub fn badge(&self) -> Badge {
        if self.ended.is_some() {
            return Badge::Ended;
        }
        if self.creating {
            return Badge::Waiting;
        }
        if !self.online {
            return if self.was_online { Badge::Reconnecting } else { Badge::Waiting };
        }
        match self.state.as_ref().map(|s| s.state) {
            None => Badge::Waiting,
            Some(StreamState::Streaming) => Badge::Live,
            Some(StreamState::Restarting) => Badge::Restarting,
            Some(StreamState::Replay) => Badge::Ready, // this model has no caller: no badge of its own
            Some(StreamState::Stopped) if self.streamed => Badge::Paused,
            Some(StreamState::Stopped) => Badge::Ready,
            Some(StreamState::Error) => Badge::Error,
        }
    }

    pub fn watching(&self) -> u32 {
        self.watching.unwrap_or(0)
    }

    /// "upload 9.8 Mbit/s" (the window prefixes "upload "), or a dash until two samples.
    pub fn ingest_text(&self) -> String {
        self.ingest_mbps.map_or_else(|| "—".to_string(), |m| format!("{m:.1} Mbit/s"))
    }

    /// The window title (the page's tab title): how the live is doing while the window is behind a game.
    /// `brand` is the OS crate's.
    pub fn title(&self, brand: &str) -> String {
        format!("{} · {} watching — {brand}", self.badge().text(), self.watching())
    }

    /// The state line (page.js `showState`, `ended`, the socket's close).
    pub fn state_line(&self) -> String {
        if let Some(text) = self.ended {
            return text.into();
        }
        if self.creating {
            return "Creating a new link…".into();
        }
        let Some(s) = self.state.as_ref().filter(|_| self.online) else {
            return if self.was_online { "Server connection lost. Reconnecting…" } else { "Connecting to the server…" }.into();
        };
        let mut text = match s.state {
            StreamState::Stopped if self.streamed => "Paused. Click Resume.".to_string(),
            StreamState::Stopped => "Ready. Click Start.".to_string(),
            StreamState::Streaming => "Streaming".to_string(),
            StreamState::Restarting => "Restarting…".to_string(),
            StreamState::Replay => "Replay active".to_string(),
            StreamState::Error => "Error".to_string(),
        };
        if s.state == StreamState::Streaming
            && let Some(codec) = s.codec
        {
            text += &format!(" in {}", codec_name(codec));
        }
        if let Some(message) = &s.message {
            text += &format!(": {message}");
        }
        text
    }

    fn target_fps(&self) -> Option<u32> {
        self.state.as_ref().map(|s| s.config.fps)
    }

    /// The same line in parts, each with the level that colors it.
    pub fn stats_parts(&self, now: u64) -> Option<Vec<StatsPart>> {
        stats_parts(self.stats.as_ref(), self.live(), now, self.target_fps(), self.state.as_ref().map(|s| s.config.bitrate_kbps))
    }

    /// "Server · 0 frames discarded" in parts, from the host count; None with nothing to say.
    pub fn server_parts(&self) -> Option<Vec<StatsPart>> {
        server_parts(self.server.as_ref(), self.live())
    }

    /// "Viewers froze: …", a warning about the host's side; None with nothing to say.
    pub fn upstream_line(&self) -> Option<String> {
        upstream_line(self.upstream.as_ref(), self.live())
    }

    /// The note under a room row for a viewer who froze; the host's side to blame hides their cause.
    pub fn freeze_note(&self, viewer: &Viewer) -> Option<String> {
        freeze_note(viewer, self.upstream.as_ref())
    }

    /// The session's warnings, then the codec advice: about the codec on air while streaming, about
    /// the form's before Start.
    pub fn warnings(&self) -> Vec<Vec<Part>> {
        let Some(s) = &self.state else { return Vec::new() };
        let streaming = s.state == StreamState::Streaming && s.codec.is_some();
        let current = if streaming { s.codec } else { self.form.effective_codec() };
        let mut lines: Vec<Vec<Part>> = s.warnings.iter().map(|w| vec![Part::Text(w.clone())]).collect();
        lines.extend(advice_lines(self.form.advice(), current, streaming, self.form.auto_codec(), s.config.transport));
        lines
    }

    /// The preview box: a fresh still of the form's source; empty after `ended`.
    pub fn preview(&self, now: u64) -> Option<StillView> {
        if self.ended.is_some() {
            return None;
        }
        still_view(self.still.as_ref(), self.form.config().map(|c| &c.source), now)
    }

    /// In the room: who is watching, then who is on the page, in arrival order.
    pub fn room(&self) -> (Vec<&Viewer>, Vec<&Viewer>) {
        let list = self.room.as_deref().unwrap_or_default();
        (list.iter().filter(|v| v.watching).collect(), list.iter().filter(|v| !v.watching).collect())
    }

    /// Start: lists in, the server connected, not already streaming, nothing blocking (spec 5.3).
    pub fn start_enabled(&self) -> bool {
        self.controls()
            && self.online
            && self.form.ready()
            && self.form.blocker().is_none()
            && self.state.as_ref().is_some_and(|s| s.state != StreamState::Streaming)
    }

    /// The start button's label: Start until this session's first live, Resume from then on (page.js `startLabel`).
    pub fn start_label(&self) -> &'static str {
        if self.streamed { "Resume" } else { "Start" }
    }

    /// Pause (the `stop` command): something to stop; the socket may be down (spec 4.3).
    pub fn stop_enabled(&self) -> bool {
        self.controls() && self.state.as_ref().is_some_and(|s| s.state != StreamState::Stopped)
    }

    /// The chime toggle: turned on, it plays the rising chime at the volume, so the host hears it.
    pub fn set_chime(&mut self, on: bool) -> Option<Tone> {
        self.chime.on = on;
        on.then_some(Tone::Rising)
    }

    /// The volume slider let go: the rising chime at the new level, when the chime is on.
    pub fn volume_released(&mut self, volume: f32) -> Option<Tone> {
        self.chime.volume = volume;
        self.chime.on.then_some(Tone::Rising)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Command;
    use crate::protocol::{AnnounceState, Codec, HostCount, Inventory, Source, Window};
    use crate::stats::{Level, parts_line};
    use crate::view::fixture;
    use std::sync::Arc;

    /// What the OS crate passes as the brand.
    const BRAND: &str = "Live6ix";

    /// state.json's config (monitor 0, Auto, Direct) in another state, with no warnings.
    fn state(state: StreamState, codec: Option<Codec>, message: Option<&str>) -> State {
        let mut s: State = fixture("state");
        s.state = state;
        s.codec = codec;
        s.message = message.map(String::from);
        s.warnings.clear();
        s
    }

    /// The lists, the socket up, stopped.
    fn ready() -> HostView {
        let mut h = HostView::default();
        h.apply(Event::Inventory(fixture::<Inventory>("inventory")), 0);
        h.apply(Event::Online { online: true }, 0);
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        h
    }

    fn live(h: &mut HostView) {
        h.apply(Event::State(state(StreamState::Streaming, Some(Codec::Av1), None)), 0);
    }

    /// The stats and server lines as the window draws them: the parts joined.
    fn stats_text(h: &HostView, now: u64) -> Option<String> {
        h.stats_parts(now).map(|p| parts_line(&p))
    }

    fn server_text(h: &HostView) -> Option<String> {
        h.server_parts().map(|p| parts_line(&p))
    }

    fn count(watching: u32) -> Event {
        let mut c: HostCount = fixture("count-host");
        c.watching = watching;
        Event::Count(c)
    }

    #[test]
    fn waiting_until_the_socket_is_up_then_the_pages_texts() {
        let mut h = HostView::default();
        assert_eq!((h.badge(), h.state_line().as_str(), h.title(BRAND).as_str()), (Badge::Waiting, "Connecting to the server…", "Waiting · 0 watching — Live6ix"));
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        assert_eq!(h.badge(), Badge::Waiting, "the session's own state, before the server");
        h.apply(Event::Online { online: true }, 0);
        assert_eq!((h.badge(), h.state_line().as_str(), h.badge().kind()), (Badge::Ready, "Ready. Click Start.", "stopped"));
        live(&mut h);
        assert_eq!((h.badge(), h.state_line().as_str(), h.badge().kind()), (Badge::Live, "Streaming in AV1", "live"));
        h.apply(Event::State(state(StreamState::Restarting, None, None)), 0);
        assert_eq!(h.state_line(), "Restarting…");
        h.apply(Event::State(state(StreamState::Error, None, Some("FFmpeg exited"))), 0);
        assert_eq!((h.badge(), h.state_line().as_str()), (Badge::Error, "Error: FFmpeg exited"));
    }

    #[test]
    fn after_a_live_stopped_reads_paused_and_resume_not_ready() {
        let mut h = ready();
        assert_eq!(h.start_label(), "Start");
        live(&mut h);
        assert_eq!(h.start_label(), "Resume", "from the first time on air");
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        assert_eq!((h.badge(), h.state_line().as_str(), h.badge().text()), (Badge::Paused, "Paused. Click Resume.", "Paused"));
        assert_eq!((h.badge().kind(), h.start_label()), ("stopped", "Resume"));
        assert_eq!(h.title(BRAND), "Paused · 0 watching — Live6ix");
        h.new_session();
        h.apply(Event::Online { online: true }, 0);
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        assert_eq!((h.badge(), h.state_line().as_str(), h.start_label()), (Badge::Ready, "Ready. Click Start.", "Start"), "a new session has not been live");
    }

    #[test]
    fn the_paused_texts_are_the_pages() {
        let model = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/host-model.js")).unwrap();
        assert!(model.contains("'Paused. Click Resume.'"), "the state line differs from host-model.js");
        assert!(model.contains("streamed ? 'Paused' : 'Ready'"), "the badge differs from host-model.js");
        assert!(model.contains("streamed ? 'Resume' : 'Start'"), "the start button's label differs from host-model.js");
        assert!(!model.contains("'Stopped. Click Start.'"), "host-model.js still reads Stopped");
    }

    #[test]
    fn the_title_takes_the_brand_the_os_crate_gives() {
        assert_eq!(HostView::default().title("Live6ix"), "Waiting · 0 watching — Live6ix");
    }

    #[test]
    fn a_dropped_socket_reads_reconnecting_start_waits_and_stop_still_works() {
        let mut h = ready();
        assert!(h.start_enabled() && !h.stop_enabled());
        live(&mut h);
        assert!(!h.start_enabled() && h.stop_enabled());
        h.apply(Event::Online { online: false }, 0);
        assert_eq!((h.badge(), h.state_line().as_str()), (Badge::Reconnecting, "Server connection lost. Reconnecting…"));
        assert!(h.stop_enabled(), "Pause works with the socket down (spec 4.3)");
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        assert!(!h.start_enabled(), "Start waits for the server, as on the page");
        h.apply(Event::Online { online: true }, 0);
        assert!(h.start_enabled());
    }

    #[test]
    fn start_needs_the_lists_and_a_source_that_is_there() {
        let mut h = HostView::default();
        h.apply(Event::Online { online: true }, 0);
        h.apply(Event::State(state(StreamState::Stopped, None, None)), 0);
        assert!(!h.start_enabled(), "no lists yet");
        h.apply(Event::Inventory(fixture::<Inventory>("inventory")), 0);
        assert!(h.start_enabled());
        let mut gone = state(StreamState::Stopped, None, None);
        gone.config.source = Source::Window { id: "0xDEAD".into() };
        h.apply(Event::State(gone), 0);
        assert!(!h.start_enabled());
        assert_eq!(h.form.source_help(), Some("The selected window is no longer open. Pick a screen or window."));
    }

    #[test]
    fn ended_shows_its_reason_and_turns_every_control_off() {
        let mut h = ready();
        live(&mut h);
        h.apply(Event::Ended { reason: "update_required".into() }, 0);
        assert_eq!((h.badge(), h.state_line().as_str()), (Badge::Ended, "Stream ended: the broadcaster's app needs an update."));
        assert!(!h.controls() && !h.start_enabled() && !h.stop_enabled() && !h.discord.buttons_enabled() && !h.live());
        assert_eq!(ended_text("a_reason_from_later"), "Stream ended.");
    }

    #[test]
    fn a_new_link_on_its_way_says_so_and_takes_no_commands() {
        let mut h = ready();
        h.creating();
        assert_eq!((h.badge(), h.state_line().as_str(), h.controls()), (Badge::Waiting, "Creating a new link…", false));
        assert!(!h.start_enabled() && !h.stop_enabled());
    }

    #[test]
    fn counts_fill_the_header_and_ring_only_while_live_with_the_chime_on() {
        let mut h = ready();
        assert_eq!(h.ingest_text(), "—");
        assert_eq!(h.apply(count(1), 0), None, "the first count is no news");
        assert_eq!(h.apply(count(2), 0), None, "not live");
        live(&mut h);
        assert_eq!(h.apply(count(3), 0), Some(Tone::Rising));
        assert_eq!(h.apply(count(1), 0), Some(Tone::Falling));
        h.set_chime(false);
        assert_eq!(h.apply(count(2), 0), None, "the chime is off");
        assert_eq!((h.watching(), h.ingest_text().as_str(), h.title(BRAND).as_str()), (2, "9.8 Mbit/s", "Live · 2 watching — Live6ix"));
    }

    #[test]
    fn warnings_are_the_sessions_then_the_advice() {
        let mut h = ready();
        h.apply(Event::State(fixture("state")), 0); // streaming AV1, Direct, one warning
        h.apply(count(3), 0);
        let lines = h.warnings();
        assert_eq!(lines, vec![
            vec![Part::Text("Discord.exe cannot be separated from steam.exe".into())],
            vec![Part::Name("Dalua".into()), Part::Text(" cannot decode AV1. H.264 works for everyone.".into())],
        ]);
        assert_eq!(line_text(&lines[1]), "Dalua cannot decode AV1. H.264 works for everyone.");
    }

    #[test]
    fn the_stats_line_shows_a_fresh_sample_only_while_live() {
        let mut h = ready();
        let stats = || Event::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None, bitrate_kbps: None };
        h.apply(stats(), 1000);
        assert_eq!(stats_text(&h, 1500), None, "stopped");
        live(&mut h);
        h.apply(stats(), 1000);
        assert_eq!(stats_text(&h, 1500).as_deref(), Some("NVENC · 59.8/60 fps · 0 dropped"), "against the state's 60 fps");
        assert_eq!(stats_text(&h, 7000), None, "three missed samples");
        h.apply(stats(), 7000);
        h.apply(Event::Online { online: false }, 7000);
        h.apply(Event::Online { online: true }, 7000);
        assert_eq!(stats_text(&h, 7500), None, "forgotten when the live dropped");
    }

    #[test]
    fn the_stats_parts_carry_the_levels_and_the_extra_fields() {
        let mut h = ready();
        live(&mut h);
        h.apply(Event::Stats { encoder: "av1_nvenc".into(), fps: 50.0, dropped: 3, speed: Some(0.93), sent_kbps: Some(12100), send_wait: Some(0.03), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: None }, 1000);
        let parts = h.stats_parts(1500).unwrap();
        assert_eq!(parts.iter().map(|p| p.level).collect::<Vec<_>>(), [None, Some(Level::Warn), None, Some(Level::Warn), None, Some(Level::Bad)], "50/60 fps and speed 0.93 are yellow, encoder 92 % red");
        assert_eq!(stats_text(&h, 1500).as_deref(), Some("NVENC · 50.0/60 fps · 3 dropped · speed 0.93× · upload 12.1 Mbit/s, blocked 3% · encoder 92% (others 35%)"));
        assert_eq!(h.stats_parts(7000), None);
    }

    #[test]
    fn the_server_and_upstream_lines_come_from_the_count_while_live() {
        let mut h = ready();
        h.apply(Event::Count(fixture("count-host")), 0);
        assert_eq!((server_text(&h), h.upstream_line()), (None, None), "not live");
        live(&mut h);
        assert_eq!(server_text(&h).as_deref(), Some("Server · 0 frames discarded"));
        assert_eq!(h.server_parts().unwrap().iter().map(|p| p.level).collect::<Vec<_>>(), [None, None]);
        assert_eq!(h.upstream_line().as_deref(), Some("Viewers froze: your PC sent 22.8/90 fps. Try a lower fps or resolution."));
        let mut older: HostCount = fixture("count-host");
        (older.server, older.upstream) = (None, None);
        h.apply(Event::Count(older), 0);
        assert_eq!((server_text(&h), h.upstream_line()), (None, None), "an older live-control");
    }

    #[test]
    fn a_room_row_carries_the_freeze_note_unless_the_hosts_side_is_to_blame() {
        let mut h = ready();
        live(&mut h);
        let viewers: Vec<Viewer> = serde_json::from_value(fixture::<serde_json::Value>("viewers")["viewers"].clone()).unwrap();
        h.apply(Event::Viewers { viewers }, 0);
        let (watching, page) = h.room();
        assert_eq!(h.freeze_note(watching[0]).as_deref(), Some("froze 2× (1.4 s): their PC can't keep up (decode 74 ms). 1080p or H.264 is lighter for it."));
        assert_eq!((h.freeze_note(watching[1]), h.freeze_note(page[0])), (None, None));
        h.apply(Event::Count(fixture("count-host")), 0); // upstream: the encoder
        let (watching, _) = h.room();
        assert_eq!(h.freeze_note(watching[0]).as_deref(), Some("froze 2× (1.4 s) in the last minute"));
    }

    #[test]
    fn the_preview_shows_a_fresh_still_of_the_forms_source() {
        let mut h = ready();
        let jpeg = Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9]);
        h.apply(Event::Thumbnail(Still { source: Source::Monitor { index: 0 }, jpeg: Some(jpeg.clone()), at: 1000 }), 1000);
        assert_eq!(h.preview(1500), Some(StillView::Jpeg(jpeg)));
        assert_eq!(h.preview(4000), None, "stale");
        h.apply(Event::Thumbnail(Still { source: Source::Window { id: "0x000A12F4".into() }, jpeg: None, at: 5000 }), 5000);
        assert_eq!(h.preview(5100), None, "a still of another source than the form's");
        let _ = h.form.pick_source(2);
        assert_eq!(h.preview(5100), Some(StillView::Minimized));
        h.apply(Event::Ended { reason: "app_closed".into() }, 5200);
        assert_eq!(h.preview(5300), None, "after ended the box stays empty");
    }

    #[test]
    fn the_room_groups_names_and_logs_a_change_that_lasted_8_s() {
        let mut h = ready();
        let viewers: Vec<Viewer> = serde_json::from_value(fixture::<serde_json::Value>("viewers")["viewers"].clone()).unwrap();
        h.apply(Event::Viewers { viewers: viewers.clone() }, 0);
        let (watching, page) = h.room();
        assert_eq!(watching.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Dalua", "tavinho"]);
        assert_eq!(page.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Viewer"]);
        assert!(h.log.is_empty(), "the first list is the baseline");
        let mut more = viewers;
        more.push(Viewer { id: "n".into(), name: "Nova".into(), watching: false, discord: false, freezes: None, freeze_ms: None, cause: None });
        h.apply(Event::Viewers { viewers: more }, 1000);
        h.tick(5000);
        assert!(h.log.is_empty(), "not 8 s yet");
        h.tick(9000);
        assert_eq!(h.log, vec![Line { name: "Nova".into(), action: Action::OpenedThePage, at: 1000 }]);
        assert_eq!(log_kind(Action::OpenedThePage), "page");
    }

    #[test]
    fn a_focused_field_stays_until_it_loses_focus() {
        let mut h = HostView::default();
        h.focus(Field::Bitrate, true);
        assert!(!h.is_free(Field::Bitrate) && h.is_free(Field::Source));
        h.focus(Field::Source, false);
        assert!(!h.is_free(Field::Bitrate), "another field's blur leaves it focused");
        h.focus(Field::Source, true);
        h.focus(Field::Bitrate, false);
        assert!(!h.is_free(Field::Source), "the old field's late blur doesn't free the new one");
        assert_eq!((Field::named("bitrate"), Field::named("channel"), Field::named("nope")), (Some(Field::Bitrate), Some(Field::Channel), None));
    }

    #[test]
    fn a_focused_list_picks_from_what_it_showed() {
        let mut h = ready();
        let mut two: Inventory = fixture("inventory");
        two.windows.push(Window { id: "0x000B0001".into(), title: "Game".into(), exe: "game.exe".into() });
        h.apply(Event::Inventory(two.clone()), 0);
        h.focus(Field::Source, true);
        two.windows.reverse(); // the 2 s refresh, in the new z-order
        h.apply(Event::Inventory(two), 0);
        let picked = |c: Option<Command>| match c {
            Some(Command::Configure(c)) => c.source,
            other => panic!("expected a Configure, got {other:?}"),
        };
        assert_eq!(picked(h.form.pick_source(2)), Source::Window { id: "0x000A12F4".into() }, "the row the host saw");
        h.focus(Field::Bitrate, true); // focus moved on before Source's blur arrived
        assert_eq!(picked(h.form.pick_source(2)), Source::Window { id: "0x000B0001".into() }, "Source let go: the list as redrawn");
    }

    #[test]
    fn a_list_is_redrawn_again_once_the_pick_released_it() {
        let mut h = ready();
        let mut two: Inventory = fixture("inventory");
        two.windows.push(Window { id: "0x000B0001".into(), title: "Game".into(), exe: "game.exe".into() });
        h.apply(Event::Inventory(two.clone()), 0);
        h.focus(Field::Source, true);
        two.windows.reverse();
        h.apply(Event::Inventory(two.clone()), 0);
        assert!(!h.is_free(Field::Source), "open: the window keeps the rows it drew");
        // The window's `selected` handler: the pick reads the rows shown, then the field lets go
        // (the combobox keeps Slint's focus after a pick, and nothing else would end the hold).
        let Some(Command::Configure(c)) = h.form.pick_source(2) else { panic!("a pick") };
        assert_eq!(c.source, Source::Window { id: "0x000A12F4".into() });
        h.focus(Field::Source, false);
        assert!(h.is_free(Field::Source), "the next refresh redraws the list");
        two.windows.push(Window { id: "0x000C0001".into(), title: "New".into(), exe: "new.exe".into() });
        h.apply(Event::Inventory(two), 0);
        assert_eq!(h.form.sources().len(), 5, "windows opened since are listed");
        let Some(Command::Configure(c)) = h.form.pick_source(4) else { panic!("a pick") };
        assert_eq!(c.source, Source::Window { id: "0x000C0001".into() }, "a pick reads the list as redrawn");
    }

    #[test]
    fn a_select_destroyed_while_focused_gives_up_its_hold() {
        let mut h = HostView::default();
        let announce = || -> AnnounceState { fixture("announce_state") };
        h.apply(Event::AnnounceState(announce()), 0);
        h.focus(Field::Channel, true);
        let pick = |h: &HostView| h.discord.pick_channel(0);
        assert_eq!(pick(&h).unwrap(), Command::DiscordChannel { guild: "345678901234567890".into(), channel: None });
        // The call is gone: the select leaves the window with focus on it, and Slint sends no blur.
        h.apply(Event::AnnounceState(AnnounceState { call: None, ..announce() }), 0);
        assert!(h.is_free(Field::Channel), "the hold ended with the select");
        let mut elsewhere = announce();
        elsewhere.call.as_mut().unwrap().guild_id = Some("999999999999999999".into());
        h.apply(Event::AnnounceState(elsewhere), 0);
        assert_eq!(pick(&h).unwrap(), Command::DiscordChannel { guild: "999999999999999999".into(), channel: None }, "the new server's, not the old one's");
        // "Change" hides it too.
        h.focus(Field::Channel, true);
        h.change_link();
        assert!(h.is_free(Field::Channel));
        // A select that stays does not lose its hold to a call-only update.
        let mut h = HostView::default();
        h.apply(Event::AnnounceState(announce()), 0);
        h.focus(Field::Channel, true);
        h.apply(Event::AnnounceState(announce()), 0);
        assert!(!h.is_free(Field::Channel));
    }

    #[test]
    fn the_chime_toggle_and_the_slider_play_the_level() {
        let mut h = HostView::default();
        assert_eq!(h.chime, Chime { on: true, volume: 0.5 });
        assert_eq!(h.set_chime(false), None);
        assert_eq!(h.volume_released(0.8), None, "off: the slider is quiet");
        assert_eq!(h.set_chime(true), Some(Tone::Rising), "turned on: heard at once");
        assert_eq!(h.volume_released(0.25), Some(Tone::Rising));
        h.apply(count(4), 0);
        h.new_session();
        assert_eq!((h.chime, h.watching()), (Chime { on: true, volume: 0.25 }, 0), "a new session keeps the settings, not the room");
    }
}
