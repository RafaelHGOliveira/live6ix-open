//! What the window shows (spec 2026-10-06-app-window-design.md, 4; moved from app/src/view.rs by spec 2026-10-10-app-host-window 4.1), as plain state: each OS's `ui` turns
//! each call into an `Event`, the window applies it here and copies the fields into Slint
//! properties. No Slint here, so it tests without a window.
use crate::protocol::StreamState;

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
    /// The viewer link and the Host page's: the Card shows them as they come.
    Links { viewer: String, host: String },
    /// The Reach text, its next step and the link to send (`reach::State::link`: the internet's
    /// when a Path holds, else the LAN's), on each change: a new network moves the link.
    Reach { text: String, step: String, link: String },
    /// The first one opens the Card.
    Status { state: StreamState, text: String },
    AskUpdate { current: String, available: String },
    Fatal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Starting,
    Update,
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
    /// Live, restarting or Replay only: ask first (`View::confirm`).
    Confirm,
    /// On the Card: end the session through the shutdown channel, no question.
    End,
    /// Before the Card: leave now.
    Exit,
    /// Already ending: keep waiting.
    Wait,
}

/// Under the stopped line, only once the Card has the control page's link (`Event::Links`): until
/// then there is no page to point at.
pub const STOPPED_HINT: &str = "Pick what to share on the control page";
/// Under `ui_text::PAUSED`: the Live and its link stay (issue #130).
pub const PAUSED_HINT: &str = "The link still works; Resume on the control page";
/// What the X asks in Replay only: nobody is watching, and what goes with the App is the buffer.
pub const CLOSE_REPLAY: &str = "Close Live6ix? The Replay minutes you haven't saved will be lost.";

#[derive(Debug, Default)]
pub struct View {
    pub screen: Screen,
    /// Starting screen: what is in progress.
    pub step: String,
    /// Starting screen: the update download's bar, under the step.
    pub progress: Option<u8>,
    /// Inventory summary, dimmed in the footer.
    pub summary: String,
    /// Update screen: "A new version is ready: 0.2.0 (you have 0.1.0)." (`update::ready_text`)
    pub update_text: String,
    pub status: String,
    pub detail: String,
    pub tone: Tone,
    pub viewer: String,
    /// Who can watch (`reach::State::text`), by the viewer link.
    pub reach: String,
    /// What to do next, under the Reach text (`reach::State::step`).
    pub reach_step: String,
    /// Secret: copied or opened, never shown.
    pub host: String,
    pub warning: Option<String>,
    pub end_message: String,
    pub confirming: bool,
    pub ending: bool,
    /// The last stream state reported; None before the first.
    state: Option<StreamState>,
}

impl View {
    pub fn apply(&mut self, event: Event) {
        if self.screen == Screen::End {
            return;
        }
        match event {
            // No step comes after the Card opened: one would only replace the status.
            Event::Step(_) if self.screen == Screen::Card => {}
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
                self.viewer = viewer;
                self.host = host;
            }
            Event::Reach { text, step, link } => {
                self.reach = text;
                self.reach_step = step;
                self.viewer = link;
            }
            Event::Status { state, text } => {
                self.screen = Screen::Card;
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
                    StreamState::Stopped if self.host.is_empty() => (text.clone(), String::new()),
                    StreamState::Stopped if text == crate::ui_text::PAUSED => (text.clone(), PAUSED_HINT.to_string()),
                    StreamState::Stopped => (text.clone(), STOPPED_HINT.to_string()),
                    StreamState::Restarting | StreamState::Replay => (text.clone(), String::new()),
                };
                self.set_status(Some(state), status, detail);
                self.warning = None;
            }
            Event::AskUpdate { current, available } => {
                self.screen = Screen::Update;
                self.update_text = crate::update::ready_text(&current, &available);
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

    /// The viewer link's row shows only with a link: Copy would copy nothing.
    pub fn viewer_shown(&self) -> bool {
        !self.viewer.is_empty()
    }

    /// The control page's row shows only with its link: Open and Copy would act on nothing.
    pub fn host_shown(&self) -> bool {
        !self.host.is_empty()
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
            (Screen::Card, Some(StreamState::Streaming | StreamState::Restarting | StreamState::Replay)) => {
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

    /// The confirm's question, its button that keeps the App open and the one that ends.
    pub fn confirm(&self) -> [&'static str; 3] {
        match self.state {
            Some(StreamState::Replay) => [CLOSE_REPLAY, "Keep it open", "Close"],
            _ => ["End the stream? Your friends will be disconnected.", "Keep streaming", "End stream"],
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
        assert_eq!(v.update_text, "A new version is ready: 0.2.0 (you have 0.1.0).");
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
    fn a_warning_before_the_card_shows_on_the_starting_screen() {
        let mut v = View::default();
        v.apply(Event::Warn("21:04 Could not write ffmpeg.exe".into()));
        assert_eq!(v.screen, Screen::Starting);
        assert_eq!(v.warning.as_deref(), Some("21:04 Could not write ffmpeg.exe"));
    }

    #[test]
    fn live_splits_the_status_line() {
        let mut v = View::default();
        live(&mut v);
        assert_eq!(v.screen, Screen::Card);
        assert_eq!((v.status.as_str(), v.detail.as_str(), v.tone), ("Live", "AV1 · 1440p60 · 10 Mbit/s", Tone::Live));
    }

    #[test]
    fn the_first_status_opens_the_card_and_links_fill_it_without_moving_it() {
        let mut v = View::default();
        v.apply(Event::Links { viewer: "http://x/abc".into(), host: "http://127.0.0.1:1/".into() });
        assert_eq!(v.screen, Screen::Starting, "links alone open nothing");
        v.apply(Event::Status { state: StreamState::Stopped, text: "■ Stopped".into() });
        assert_eq!((v.screen, v.status.as_str(), v.detail.as_str()), (Screen::Card, "■ Stopped", STOPPED_HINT));
        assert_eq!((v.viewer.as_str(), v.host.as_str()), ("http://x/abc", "http://127.0.0.1:1/"));
        v.apply(Event::Step("Checking monitors, windows, audio and encoders…".into()));
        assert_eq!(v.screen, Screen::Card, "a step never takes the Card away");
        assert!(v.viewer_shown() && v.host_shown());
    }

    #[test]
    fn without_links_the_card_shows_no_link_rows_and_no_hint_about_the_control_page() {
        let mut v = View::default();
        v.apply(Event::Status { state: StreamState::Stopped, text: "■ Stopped".into() });
        assert_eq!((v.screen, v.status.as_str(), v.detail.as_str()), (Screen::Card, "■ Stopped", ""));
        assert!(!v.viewer_shown() && !v.host_shown(), "no rows to Copy or Open nothing");
        v.apply(Event::Status { state: StreamState::Stopped, text: crate::ui_text::PAUSED.into() });
        assert_eq!(v.detail, "", "no page to Resume on");
        v.apply(Event::Links { viewer: "http://x/abc".into(), host: String::new() });
        assert!(v.viewer_shown() && !v.host_shown(), "each row on its own link");
    }

    #[test]
    fn the_reach_text_sits_by_the_lan_link_and_a_new_network_moves_the_link() {
        let mut v = View::default();
        v.apply(Event::Links { viewer: "http://192.168.1.20:8190/abc".into(), host: "http://127.0.0.1:1/".into() });
        v.apply(Event::Reach { text: crate::reach::LAN_TEXT.into(), step: crate::reach::LAN_STEP.into(), link: "http://192.168.1.20:8190/abc".into() });
        assert_eq!((v.reach.as_str(), v.viewer.as_str()), ("Only people on this Wi-Fi can watch", "http://192.168.1.20:8190/abc"));
        assert_eq!(v.reach_step, "Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.", "the next step, under the text");
        v.apply(Event::Reach { text: crate::reach::LAN_TEXT.into(), step: crate::reach::LAN_STEP.into(), link: "http://10.0.0.5:8190/abc".into() });
        assert_eq!((v.viewer.as_str(), v.host.as_str()), ("http://10.0.0.5:8190/abc", "http://127.0.0.1:1/"), "the control page stays");
    }

    #[test]
    fn while_the_checks_run_the_card_shows_no_viewer_link() {
        let mut v = View::default();
        v.apply(Event::Links { viewer: String::new(), host: "http://127.0.0.1:1/".into() });
        v.apply(Event::Reach { text: crate::reach::CHECKING_TEXT.into(), step: String::new(), link: String::new() });
        assert_eq!((v.reach.as_str(), v.viewer_shown(), v.host_shown()), ("Checking who can watch…", false, true), "no LAN link to Copy beforehand");
        v.apply(Event::Reach { text: crate::reach::TRY_TEXT.into(), step: crate::reach::TRY_STEP.into(), link: "https://example.org/#abc.key".into() });
        assert!(v.viewer_shown(), "the link comes with the checks' end");
    }

    #[test]
    fn the_card_shows_the_internet_link_and_friends_anywhere_once_the_mapped_path_holds() {
        let mut v = View::default();
        v.apply(Event::Links { viewer: "http://192.168.1.20:8190/abc".into(), host: "http://127.0.0.1:1/".into() });
        v.apply(Event::Reach { text: crate::reach::ANYWHERE_TEXT.into(), step: crate::reach::ANYWHERE_STEP.into(), link: "http://203.0.113.7:8190/abc".into() });
        assert_eq!((v.reach.as_str(), v.reach_step.as_str(), v.viewer.as_str()), ("Friends anywhere can watch", "Copy the link and send it to your friends.", "http://203.0.113.7:8190/abc"));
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
        v.apply(Event::Warn("21:04 The bitrate didn't change on the air (x)".into()));
        assert_eq!(v.warning.as_deref(), Some("21:04 The bitrate didn't change on the air (x)"));
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!(v.warning, None);
    }

    #[test]
    fn an_ok_clears_the_warning() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Warn("21:04 The bitrate didn't change on the air (x)".into()));
        v.apply(Event::Ok("Viewers changed: switching to H.264".into()));
        assert_eq!(v.warning, None);
        assert_eq!(v.status, "Live", "the status line is untouched");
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
    fn close_in_replay_only_asks_about_the_replay() {
        let mut v = View::default();
        live(&mut v);
        assert_eq!(v.confirm(), ["End the stream? Your friends will be disconnected.", "Keep streaming", "End stream"]);
        v.apply(Event::Status { state: StreamState::Replay, text: "◆ Replay active".into() });
        assert_eq!(v.close_requested(), Close::Confirm, "the buffer goes with the App");
        assert!(v.confirming && !v.ending);
        assert_eq!(v.confirm(), ["Close Live6ix? The Replay minutes you haven't saved will be lost.", "Keep it open", "Close"]);
        v.end_stream();
        assert!(v.ending);
    }

    #[test]
    fn close_on_a_card_that_is_not_live_ends_without_asking() {
        let mut v = View::default();
        live(&mut v);
        v.apply(Event::Status { state: StreamState::Stopped, text: "⏸ Paused".into() });
        assert_eq!(v.close_requested(), Close::End);
        assert!(v.ending && !v.confirming);
    }

    #[test]
    fn close_before_the_card_exits() {
        let mut v = View::default();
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
