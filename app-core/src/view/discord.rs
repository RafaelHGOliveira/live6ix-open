//! The Discord card (spec 2026-10-10-app-host-window 5.6; page.js `drawAnnounce` and its
//! handlers): the login, the linked view, where the announce goes, the announce toggle. Channel,
//! server and user names are Discord's text, shown as text.
use crate::announce_line::{CallPart, announce_line, call_line, link_line};
use crate::control::Command;
use crate::protocol::{AnnounceMode, AnnounceState, AnnounceStatus, Call, CallStatus, LinkStatus};

pub const LOGIN_UNAVAILABLE: &str = "Discord login unavailable.";

/// "Add the bot to a server": `/discord/invite` on the server the viewer link is on.
pub fn invite_url(viewer: &str) -> Option<String> {
    let (origin, _id) = viewer.rsplit_once('/')?;
    origin.contains("://").then(|| format!("{origin}/discord/invite"))
}

#[derive(Debug, Default)]
pub struct Discord {
    announce: Option<AnnounceState>,
    /// "Change" pressed: the login shows although an account is linked.
    changing_link: bool,
    /// A login opened in the browser hasn't answered yet.
    logging_in: bool,
    /// A local problem with the login, shown instead of the server's line.
    note: Option<&'static str>,
    ended: bool,
    /// `announce_state` messages so far: each is the server's word on the switch, a repeated mode too.
    received: u64,
    /// What "Announce in" showed when it took focus (its server, its channels' ids): a pick reads it.
    held: Option<(Option<String>, Vec<String>)>,
}

impl Discord {
    /// page.js's `announce_state` handler: a message that differs from the last only in `call` is
    /// no link event (it must not close "Change" or wipe a note); an identical one still is (a
    /// login again with the same account).
    pub fn announce_state(&mut self, m: AnnounceState) {
        let call_only = self.announce.as_ref().is_some_and(|a| a.call != m.call && AnnounceState { call: None, ..a.clone() } == AnnounceState { call: None, ..m.clone() });
        if !call_only {
            let linked = m.link.as_ref().is_some_and(|l| l.status == LinkStatus::Linked);
            let was_linked = self.announce.as_ref().and_then(|a| a.link.as_ref()).is_some_and(|l| l.status == LinkStatus::Linked);
            if linked {
                self.note = None;
            }
            // After "Change", a login's `linked` follows the old one.
            if linked && (!was_linked || self.logging_in) {
                self.changing_link = false;
                self.logging_in = false;
            }
            if m.link.as_ref().is_some_and(|l| l.status == LinkStatus::Failed) {
                self.logging_in = false;
            }
        }
        self.announce = Some(m);
        self.received += 1;
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// The session ended: the card stays, its controls go.
    pub fn end(&mut self) {
        self.ended = true;
    }

    /// The session's answer to Log in (`Event::DiscordLogin`).
    pub fn login_result(&mut self, opened: bool) {
        if opened {
            self.note = None;
            self.logging_in = true;
        } else {
            self.note = Some(LOGIN_UNAVAILABLE);
        }
    }

    pub fn change(&mut self) {
        self.changing_link = true;
    }

    fn call(&self) -> Option<&Call> {
        self.announce.as_ref()?.call.as_ref()
    }

    fn status(&self) -> Option<AnnounceStatus> {
        self.announce.as_ref().map(|a| a.status)
    }

    pub fn shown(&self) -> bool {
        self.announce.as_ref().is_some_and(|a| a.configured)
    }

    /// The linked view; otherwise the login (or why there is none).
    pub fn linked_view(&self) -> bool {
        self.announce.as_ref().is_some_and(|a| a.available) && !self.changing_link
    }

    /// Discord login is set up on this server: Log in, Change and the bot invite show.
    pub fn login_offered(&self) -> bool {
        self.announce.as_ref().is_some_and(|a| a.login)
    }

    pub fn buttons_enabled(&self) -> bool {
        !self.ended
    }

    /// The line under the login: a local note, or the server's word on the last link attempt.
    pub fn result(&self) -> String {
        match self.note {
            Some(note) => note.into(),
            None => link_line(self.announce.as_ref().and_then(|a| a.link.as_ref())),
        }
    }

    /// The call the bot sees the host in, as one text.
    pub fn call_text(&self) -> String {
        call_line(self.call())
            .into_iter()
            .map(|p| match p {
                CallPart::Text(t) | CallPart::Channel(t) | CallPart::Guild(t) => t,
            })
            .collect()
    }

    /// The call line is a warning unless the bot sees the host in a call: the announcement
    /// won't go out (page.js: `announce.call?.status !== 'in'`, so no call at all warns too).
    pub fn call_warn(&self) -> bool {
        self.call().is_none_or(|c| c.status != CallStatus::In)
    }

    /// "Announce in" shows while the bot sees the host in a call in a server it names.
    pub fn channel_shown(&self) -> bool {
        self.call().is_some_and(|c| c.status == CallStatus::In && c.guild_id.is_some())
    }

    /// The call's chat first, then the server's text channels the bot lists.
    pub fn channels(&self) -> Vec<String> {
        let mut list = vec!["call chat".to_string()];
        if let Some(call) = self.call() {
            list.extend(call.channels.iter().map(|c| format!("#{}", c.name)));
        }
        list
    }

    pub fn channel_index(&self) -> usize {
        self.call()
            .and_then(|c| {
                let chosen = c.chosen.as_deref()?;
                c.channels.iter().position(|ch| ch.id == chosen)
            })
            .map_or(0, |i| i + 1)
    }

    /// The server and channel ids the select shows now.
    fn channel_rows(&self) -> (Option<String>, Vec<String>) {
        self.call().map_or((None, Vec::new()), |c| (c.guild_id.clone(), c.channels.iter().map(|ch| ch.id.clone()).collect()))
    }

    /// "Announce in" took focus (true) or gave it up: keeps the rows it shows until the blur.
    pub fn hold_channels(&mut self, on: bool) {
        if !on {
            self.held = None;
        } else if self.held.is_none() {
            self.held = Some(self.channel_rows());
        }
    }

    /// Where the announce goes, in the server the options belong to; 0 is the call's chat. Read in
    /// the held rows while the select has focus.
    pub fn pick_channel(&self, index: usize) -> Option<Command> {
        let (guild, ids) = self.held.clone().unwrap_or_else(|| self.channel_rows());
        let guild = guild?;
        let channel = match index {
            0 => None,
            i => Some(ids.get(i - 1)?.clone()),
        };
        Some(Command::DiscordChannel { guild, channel })
    }

    pub fn announce_shown(&self) -> bool {
        self.announce.as_ref().is_some_and(|a| a.available)
    }

    pub fn announce_on(&self) -> bool {
        self.announce.as_ref().is_some_and(|a| a.mode == AnnounceMode::Chat)
    }

    /// The toggle waits while an announce is out or done for this live.
    pub fn announce_enabled(&self) -> bool {
        !self.ended && self.status().is_some_and(|s| !matches!(s, AnnounceStatus::Pending | AnnounceStatus::Sent))
    }

    pub fn retry_shown(&self) -> bool {
        !self.ended && self.status() == Some(AnnounceStatus::Failed)
    }

    pub fn announce_result(&self) -> String {
        announce_line(self.announce.as_ref())
    }

    pub fn toggle_announce(&self, on: bool) -> Command {
        Command::Announce { mode: if on { AnnounceMode::Chat } else { AnnounceMode::Off }, remembered: false }
    }

    /// Try again: the announce as the toggle says.
    pub fn retry(&self) -> Option<Command> {
        self.announce.as_ref().map(|a| self.toggle_announce(a.mode == AnnounceMode::Chat))
    }

    pub fn login(&self) -> Command {
        Command::DiscordLogin
    }

    pub fn unlink(&self) -> Command {
        Command::DiscordUnlink
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CallChannel, Link};

    fn fixture() -> AnnounceState {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/announce_state.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn linked(username: &str) -> AnnounceState {
        AnnounceState { link: Some(Link { status: LinkStatus::Linked, username: Some(username.into()), error: None }), ..fixture() }
    }

    #[test]
    fn hidden_until_the_server_has_discord() {
        let mut d = Discord::default();
        assert!(!d.shown());
        d.announce_state(AnnounceState { configured: false, ..fixture() });
        assert!(!d.shown());
    }

    #[test]
    fn the_linked_view_from_the_fixture() {
        let mut d = Discord::default();
        d.announce_state(fixture());
        assert!(d.shown() && d.linked_view() && d.login_offered() && d.buttons_enabled());
        assert_eq!(d.call_text(), "The bot sees you in General (Server X).");
        assert!(d.channel_shown());
        assert_eq!((d.channels(), d.channel_index()), (vec!["call chat".to_string(), "#lives".to_string()], 1));
        assert!(d.announce_shown() && d.announce_on() && !d.announce_enabled(), "sent: the toggle waits");
        assert_eq!(d.announce_result(), "Announced in #general chat");
        assert!(!d.retry_shown());
        assert_eq!(d.result(), "", "no link attempt in this session");
        assert_eq!(d.unlink(), Command::DiscordUnlink);
    }

    #[test]
    fn a_channel_pick_names_the_server_and_the_call_chat_is_none() {
        let mut d = Discord::default();
        d.announce_state(fixture());
        assert_eq!(d.pick_channel(0), Some(Command::DiscordChannel { guild: "345678901234567890".into(), channel: None }));
        assert_eq!(d.pick_channel(1), Some(Command::DiscordChannel { guild: "345678901234567890".into(), channel: Some("234567890123456789".into()) }));
        assert_eq!(d.pick_channel(2), None);
        d.announce_state(AnnounceState { call: None, ..fixture() });
        assert_eq!(d.pick_channel(0), None, "no server to choose in");
        assert!(!d.channel_shown());
    }

    #[test]
    fn change_shows_the_login_until_a_login_answers() {
        let mut d = Discord::default();
        d.announce_state(linked("old"));
        d.change();
        assert!(!d.linked_view());
        assert_eq!(d.login(), Command::DiscordLogin);
        d.login_result(true);
        d.announce_state(linked("old"));
        assert!(d.linked_view(), "an identical message after a login is a link event (the same account again)");
        assert_eq!(d.result(), "Linked as @old.");
    }

    #[test]
    fn an_update_of_the_call_alone_is_no_link_event() {
        let mut d = Discord::default();
        d.announce_state(linked("old"));
        d.change();
        d.login_result(true);
        let mut moved = linked("old");
        moved.call.as_mut().unwrap().channel = Some("Other".into());
        d.announce_state(moved);
        assert!(!d.linked_view(), "still choosing: only the call changed");
    }

    #[test]
    fn a_failed_login_request_says_so_until_a_link_lands() {
        let mut d = Discord::default();
        d.announce_state(AnnounceState { available: false, ..fixture() });
        assert!(!d.linked_view());
        d.login_result(false);
        assert_eq!(d.result(), LOGIN_UNAVAILABLE);
        d.announce_state(linked("new"));
        assert_eq!(d.result(), "Linked as @new.");
    }

    #[test]
    fn retry_after_a_failure_and_nothing_after_ended() {
        let mut d = Discord::default();
        d.announce_state(AnnounceState { status: AnnounceStatus::Failed, ..fixture() });
        assert!(d.retry_shown() && d.announce_enabled());
        assert_eq!(d.retry(), Some(Command::Announce { mode: AnnounceMode::Chat, remembered: false }));
        assert_eq!(d.toggle_announce(false), Command::Announce { mode: AnnounceMode::Off, remembered: false });
        d.end();
        assert!(!d.retry_shown() && !d.announce_enabled() && !d.buttons_enabled());
    }

    #[test]
    fn a_channel_pick_reads_the_list_shown_when_it_took_focus() {
        let mut d = Discord::default();
        d.announce_state(fixture());
        d.hold_channels(true);
        let mut moved = fixture();
        moved.call.as_mut().unwrap().channels.insert(0, CallChannel { id: "111111111111111111".into(), name: "new".into() });
        d.announce_state(moved);
        let lives = Command::DiscordChannel { guild: "345678901234567890".into(), channel: Some("234567890123456789".into()) };
        assert_eq!(d.pick_channel(1), Some(lives), "the second row shown was #lives");
        d.hold_channels(false);
        assert_eq!(d.pick_channel(1), Some(Command::DiscordChannel { guild: "345678901234567890".into(), channel: Some("111111111111111111".into()) }), "redrawn");
    }

    #[test]
    fn every_announce_state_counts_even_one_that_repeats_the_mode() {
        let mut d = Discord::default();
        d.announce_state(fixture());
        let first = d.received();
        d.announce_state(fixture());
        assert_eq!(d.received(), first + 1, "the server said chat again: the switch is set back to it");
    }

    #[test]
    fn the_call_line_warns_unless_the_bot_sees_the_host_in_a_call() {
        let mut d = Discord::default();
        d.announce_state(fixture());
        assert!(!d.call_warn(), "in a call");
        for status in [CallStatus::Away, CallStatus::Unknown] {
            let mut m = fixture();
            m.call.as_mut().unwrap().status = status;
            d.announce_state(m);
            assert!(d.call_warn(), "{status:?}: the announcement won't go out");
        }
        d.announce_state(AnnounceState { call: None, ..fixture() });
        assert!(d.call_warn(), "no call known (page.js: undefined !== 'in')");
    }

    #[test]
    fn the_bot_invite_is_on_the_viewer_links_server() {
        assert_eq!(invite_url("https://live.example/abcdefghij").as_deref(), Some("https://live.example/discord/invite"));
        assert_eq!(invite_url("http://localhost:8080/abcdefghij").as_deref(), Some("http://localhost:8080/discord/invite"));
        assert_eq!(invite_url(""), None);
    }
}
