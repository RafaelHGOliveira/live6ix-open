//! What the window shows (spec 2026-10-06-app-window-design.md, 4; moved from app/src/view.rs by spec 2026-10-10-app-host-window 4.1), as plain state: each OS's `ui` turns
//! each call into an `Event`, the window applies it here and copies the fields into Slint
//! properties. No Slint here, so it tests without a window.
use crate::protocol::StreamState;

pub mod discord;
pub mod form;
pub mod host;

/// docs/protocol/<name>.json as `T`, for the view modules' tests.
#[cfg(test)]
pub(crate) fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let text = std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Step(String),
    /// The update's download: a step with a bar.
    Download { text: String, percent: u8 },
    Ok(String),
    /// Already prefixed with its time ("21:04 …").
    Warn(String),
    Links { viewer: String, host: String },
    Status { state: StreamState, text: String },
    AskInvite { error: Option<String> },
    AskUpdate { current: String, available: String },
    Fatal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Starting,
    Update,
    Invite,
    Card,
    End,
}

/// Color of the big status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Muted,
    Live,
    Warning,
}

/// What the X does (spec 5).
#[derive(Debug, PartialEq, Eq)]
pub enum Close {
    /// Live or restarting: ask first.
    Confirm,
    /// A session exists: send `end` through the shutdown channel, no question.
    End,
    /// No session: leave now.
    Exit,
    /// Already ending: keep waiting.
    Wait,
}

pub const BAD_INVITE: &str = "That doesn't look like an invite (26 letters and digits 2-7).";
pub const STOPPED_HINT: &str = "Pick what to share on the control page";
/// Under `ui_text::PAUSED`: the Live and its link stay (issue #130).
pub const PAUSED_HINT: &str = "The link still works; Resume on the control page";

#[derive(Debug, Default)]
pub struct View {
    pub screen: Screen,
    /// Starting screen: what is in progress.
    pub step: String,
    /// Starting screen: the update download's bar, under the step.
    pub progress: Option<u8>,
    /// Inventory summary, dimmed in the footer.
    pub summary: String,
    pub invite_error: Option<String>,
    /// Update screen: "Version 0.2.0 is available (you have 0.1.0)."
    pub update_text: String,
    pub status: String,
    pub detail: String,
    pub tone: Tone,
    pub viewer: String,
    /// Secret: copied or opened, never shown.
    pub host: String,
    pub warning: Option<String>,
    pub end_message: String,
    pub confirming: bool,
    pub ending: bool,
    /// The last stream state reported; None before the first and while a new link is created.
    state: Option<StreamState>,
}

impl View {
    pub fn apply(&mut self, event: Event) {
        if self.screen == Screen::End {
            return;
        }
        match event {
            // The only step on the card is "The session expired; creating a new link…" (main.rs).
            // The card stays until the new links, and the status says it short (spec 4).
            Event::Step(_) if self.screen == Screen::Card => {
                self.set_status(None, "Creating a new link…".into(), String::new());
                self.warning = None;
            }
            Event::Step(text) => {
                self.screen = Screen::Starting;
                self.step = text;
                self.progress = None;
            }
            Event::Download { text, percent } => {
                self.screen = Screen::Starting;
                self.step = text;
                self.progress = Some(percent);
            }
            Event::Ok(text) if self.screen == Screen::Starting && self.summary.is_empty() => self.summary = text,
            Event::Ok(_) => self.warning = None,
            Event::Warn(text) => self.warning = Some(text),
            Event::Links { viewer, host } => {
                self.screen = Screen::Card;
                self.viewer = viewer;
                self.host = host;
                self.set_status(None, "Connecting…".into(), String::new());
                self.warning = None;
            }
            Event::Status { state, text } => {
                let split = |at: &str| match text.split_once(at) {
                    Some((a, b)) => (a.to_string(), b.to_string()),
                    None => (text.clone(), String::new()),
                };
                let (status, detail) = match state {
                    StreamState::Streaming => {
                        let (s, d) = split("  ");
                        (s.trim_start_matches("● ").to_string(), d)
                    }
                    StreamState::Error => split(": "),
                    StreamState::Stopped if text == crate::ui_text::PAUSED => (text.clone(), PAUSED_HINT.to_string()),
                    StreamState::Stopped => (text.clone(), STOPPED_HINT.to_string()),
                    StreamState::Restarting | StreamState::Replay => (text.clone(), String::new()),
                };
                self.set_status(Some(state), status, detail);
                self.warning = None;
            }
            Event::AskInvite { error } => {
                self.screen = Screen::Invite;
                self.invite_error = error;
                self.confirming = false;
            }
            Event::AskUpdate { current, available } => {
                self.screen = Screen::Update;
                self.update_text = format!("Version {available} is available (you have {current}).");
            }
            Event::Fatal(message) => {
                self.screen = Screen::End;
                self.end_message = message;
                self.confirming = false;
                self.ending = false;
            }
        }
    }

    fn set_status(&mut self, state: Option<StreamState>, status: String, detail: String) {
        self.tone = match state {
            Some(StreamState::Streaming) => Tone::Live,
            Some(StreamState::Restarting | StreamState::Error) => Tone::Warning,
            Some(StreamState::Stopped | StreamState::Replay) | None => Tone::Muted,
        };
        self.state = state;
        self.status = status;
        self.detail = detail;
    }

    /// The invite field's Continue: Some(invite) goes to the core, None shows the error.
    pub fn submit_invite(&mut self, text: &str) -> Option<String> {
        let Some(invite) = crate::config::normalize_invite(text) else {
            self.invite_error = Some(BAD_INVITE.into());
            return None;
        };
        self.screen = Screen::Starting;
        self.step = "Connecting…".into();
        self.invite_error = None;
        self.warning = None;
        Some(invite)
    }

    /// Update or Not now: back to Starting, where the download's progress (or the next step) shows.
    pub fn answer_update(&mut self) {
        self.screen = Screen::Starting;
        self.step = String::new();
    }

    pub fn close_requested(&mut self) -> Close {
        if self.ending {
            return Close::Wait;
        }
        match (self.screen, self.state) {
            (Screen::Card, Some(StreamState::Streaming | StreamState::Restarting)) => {
                self.confirming = true;
                Close::Confirm
            }
            (Screen::Card, _) => {
                self.ending = true;
                Close::End
            }
            _ => Close::Exit,
        }
    }

    pub fn keep_streaming(&mut self) {
        self.confirming = false;
    }

    pub fn end_stream(&mut self) {
        self.confirming = false;
        self.ending = true;
    }

    /// The core returned: true quits the window, false keeps the End screen until Close.
    pub fn core_finished(&self) -> bool {
        self.screen != Screen::End
    }
}

/// Whether a panic on this thread ends the window (spec 5, any thread or task); `survivable` names
/// the threads whose panic the OS crate catches on purpose or can lose (its audio probe, its chime
/// player).
pub fn panic_is_fatal(thread: Option<&str>, survivable: &[&str]) -> bool {
    thread.is_none_or(|t| !survivable.contains(&t))
}

/// What the End screen says after a panic: its first line only.
pub fn panic_message(text: &str) -> String {
    format!("Something went wrong: {}", text.lines().next().filter(|l| !l.is_empty()).unwrap_or("unknown"))
}

/// A long URL keeps its start and its end, with "…" in the middle, in `max` characters.
pub fn elide_middle(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let keep = max.saturating_sub(1);
    let (head, tail) = (keep - keep / 2, keep / 2);
    chars[..head].iter().chain(std::iter::once(&'…')).chain(&chars[chars.len() - tail..]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_offer_shows_both_versions() {
        let mut v = View::default();
        v.apply(Event::AskUpdate { current: "0.1.0".into(), available: "0.2.0".into() });
        assert_eq!(v.screen, Screen::Update);
        assert_eq!(v.update_text, "Version 0.2.0 is available (you have 0.1.0).");
    }

    #[test]
    fn answering_the_update_returns_to_starting_for_the_progress() {
        let mut v = View::default();
        v.apply(Event::AskUpdate { current: "0.1.0".into(), available: "0.2.0".into() });
        v.answer_update();
        assert_eq!(v.screen, Screen::Starting);
        v.apply(Event::Download { text: "Downloading 0.2.0… 40%".into(), percent: 40 });
        assert_eq!((v.step.as_str(), v.progress), ("Downloading 0.2.0… 40%", Some(40)));
    }

    #[test]
    fn a_later_step_drops_the_download_bar() {
        let mut v = View::default();
        v.apply(Event::Download { text: "Downloading 0.2.0… 40%".into(), percent: 40 });
        v.apply(Event::Step("Checking monitors, windows, audio and encoders…".into()));
        assert_eq!(v.progress, None);
    }

    #[test]
    fn close_on_the_update_screen_exits() {
        let mut v = View::default();
        v.apply(Event::AskUpdate { current: "0.1.0".into(), available: "0.2.0".into() });
        assert_eq!(v.close_requested(), Close::Exit);
    }

    fn live(v: &mut View) {
        v.apply(Event::Links { viewer: "https://x/abc".into(), host: "https://x/abc#k".into() });
        v.apply(Event::Status { state: StreamState::Streaming, text: "● Live  AV1 · 1440p60 · 10 Mbit/s".into() });
    }

    #[test]
    fn starting_shows_the_step_then_keeps_the_summary() {
        let mut v = View::default();
        v.apply(Event::Step("Checking monitors, windows, audio and encoders…".into()));
        v.apply(Event::Ok("1 monitor · 1 window · AV1 via NVENC".into()));
        assert_eq!(v.screen, Screen::Starting);
        assert_eq!(v.step, "Checking monitors, windows, audio and encoders…");
        assert_eq!(v.summary, "1 monitor · 1 window · AV1 via NVENC");
    }

    #[test]
    fn the_invite_error_travels_with_the_request() {
        let mut v = View::default();
        v.apply(Event::AskInvite { error: Some("Your invite was revoked. Paste a new one.".into()) });
        assert_eq!(v.screen, Screen::Invite);
        assert_eq!(v.invite_error.as_deref(), Some("Your invite was revoked. Paste a new one."));
    }

    #[test]
    fn submit_invite_normalizes_or_explains() {
        let mut v = View::default();
        v.apply(Event::AskInvite { error: None });
        assert_eq!(v.submit_invite("not an invite"), None);
        assert_eq!(v.invite_error.as_deref(), Some(BAD_INVITE));
        assert_eq!(v.screen, Screen::Invite);
        assert_eq!(v.submit_invite("  DEVINVITEDEVINVITEDEVINVIT \n"), Some("devinvitedevinvitedevinvit".into()));
        assert_eq!((v.screen, v.step.as_str(), v.invite_error.as_deref()), (Screen::Starting, "Connecting…", None));
    }

    #[test]
    fn server_unreachable_shows_on_the_starting_screen() {
        let mut v = View::default();
        v.apply(Event::Warn("21:04 Server unreachable (refused); trying again in 4 s (attempt 3)".into()));
        assert_eq!(v.screen, Screen::Starting);
        assert_eq!(v.warning.as_deref(), Some("21:04 Server unreachable (refused); trying again in 4 s (attempt 3)"));
    }

    #[test]
    fn live_splits_the_status_line() {
        let mut v = View::default();
        live(&mut v);
        assert_eq!(v.screen, Screen::Card);
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("Live", "AV1 · 1440p60 · 10 Mbit/s", Tone::Live));
        assert_eq!(v.viewer, "https://x/abc");
        assert_eq!(v.host, "https://x/abc#k");
    }

    #[test]
    fn links_wait_for_the_first_status() {
        let mut v = View::default();
        v.apply(Event::Links { viewer: "v".into(), host: "h".into() });
        assert_eq!((v.status.as_str(), v.tone), ("Connecting…", Tone::Muted));
    }

    #[test]
    fn other_states() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Status { state: StreamState::Restarting, text: "↻ Restarting…".into() });
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("↻ Restarting…", "", Tone::Warning));
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("⏸ Paused", PAUSED_HINT, Tone::Muted), "after a Pause");
        v.apply(Event::Status { state: StreamState::Stopped, text: "■ Stopped".into() });
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("■ Stopped", STOPPED_HINT, Tone::Muted), "before the first Start");
        v.apply(Event::Status { state: StreamState::Error, text: "! Error: FFmpeg exited".into() });
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("! Error", "FFmpeg exited", Tone::Warning));
    }

    #[test]
    fn a_status_clears_the_warning() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Warn("21:04 Lost the server; trying again in 4 s".into()));
        assert_eq!(v.warning.as_deref(), Some("21:04 Lost the server; trying again in 4 s"));
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!(v.warning, None);
    }

    #[test]
    fn back_online_clears_the_warning() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Warn("21:04 Lost the server; trying again in 4 s".into()));
        v.apply(Event::Ok("Back online".into()));
        assert_eq!(v.warning, None);
        assert_eq!(v.status, "Live", "the status line is untouched");
    }

    #[test]
    fn an_expired_session_keeps_the_card_and_replaces_the_links() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Step("The session expired; creating a new link…".into()));
        // Spec 4: the 20 px status line reads "Creating a new link…", not the terminal's sentence.
        assert_eq!((v.screen, v.status.as_str(), v.detail.as_str(), v.tone), (Screen::Card, "Creating a new link…", "", Tone::Muted));
        v.apply(Event::Links { viewer: "https://x/new".into(), host: "https://x/new#k".into() });
        assert_eq!((v.viewer.as_str(), v.host.as_str()), ("https://x/new", "https://x/new#k"));
    }

    #[test]
    fn close_while_live_or_restarting_asks_first() {
        let mut v = View::default();
        live(&mut v);
        assert_eq!(v.close_requested(), Close::Confirm);
        assert!(v.confirming);
        v.keep_streaming();
        assert!(!v.confirming);
        v.apply(Event::Status { state: StreamState::Restarting, text: "↻ Restarting…".into() });
        assert_eq!(v.close_requested(), Close::Confirm);
        v.end_stream();
        assert!(!v.confirming && v.ending);
        assert_eq!(v.close_requested(), Close::Wait, "a second X while ending does nothing");
    }

    #[test]
    fn close_on_a_card_that_is_not_live_ends_without_asking() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!(v.close_requested(), Close::End);
        assert!(v.ending && !v.confirming);
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Step("The session expired; creating a new link…".into()));
        assert_eq!(v.close_requested(), Close::End, "still sends end through the shutdown channel");
    }

    #[test]
    fn close_without_a_session_exits() {
        let mut v = View::default();
        assert_eq!(v.close_requested(), Close::Exit);
        v.apply(Event::AskInvite { error: None });
        assert_eq!(v.close_requested(), Close::Exit);
        v.apply(Event::Fatal("ffmpeg.exe not found: C:\\x".into()));
        assert_eq!(v.close_requested(), Close::Exit);
    }

    #[test]
    fn fatal_is_final() {
        let mut v = View::default();
        live(&mut v);
        v.close_requested();
        v.apply(Event::Fatal(panic_message("boom")));
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!((v.screen, v.end_message.as_str(), v.confirming), (Screen::End, "Something went wrong: boom", false));
        assert!(!v.core_finished(), "the End screen waits for Close");
    }

    #[test]
    fn core_finished_quits_unless_the_end_screen_waits() {
        let mut v = View::default();
        live(&mut v);
        assert!(v.core_finished());
    }

    #[test]
    fn panic_message_keeps_the_first_line() {
        assert_eq!(panic_message("job object: Access denied\nmore"), "Something went wrong: job object: Access denied");
        assert_eq!(panic_message(""), "Something went wrong: unknown");
    }

    #[test]
    fn a_panic_on_a_survivable_thread_is_not_fatal() {
        let survivable = ["probe", "chime"];
        assert!(!panic_is_fatal(Some("chime"), &survivable));
        assert!(!panic_is_fatal(Some("probe"), &survivable));
        assert!(panic_is_fatal(Some("core"), &survivable));
        assert!(panic_is_fatal(Some("tokio-runtime-worker"), &survivable));
        assert!(panic_is_fatal(None, &survivable));
    }

    #[test]
    fn elide_middle_keeps_both_ends() {
        assert_eq!(elide_middle("https://x/abc", 40), "https://x/abc");
        assert_eq!(elide_middle("abcdefghij", 5), "ab…ij");
        assert_eq!(elide_middle("abcdefghij", 6), "abc…ij");
        assert_eq!(elide_middle("abcdefghij", 6).chars().count(), 6);
    }
}
