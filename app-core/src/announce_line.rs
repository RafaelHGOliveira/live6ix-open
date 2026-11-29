//! The Discord card's lines (server/public/announce-line.js). Channel, server and user names are
//! Discord text: shown as text, never parsed.
use crate::protocol::{AnnounceMode, AnnounceState, AnnounceStatus, Call, CallStatus, ChatPlace, Link, LinkStatus};

/// A piece of the call line: the app's words, or a name drawn in its own color.
#[derive(Debug, Clone, PartialEq)]
pub enum CallPart {
    Text(String),
    Channel(String),
    Guild(String),
}

/// The saved text channel's name when the bot lists it (discord-text-channel spec 3.3).
fn chosen_name(call: Option<&Call>) -> Option<&str> {
    let call = call?;
    let chosen = call.chosen.as_deref()?;
    call.channels.iter().find(|c| c.id == chosen).map(|c| c.name.as_str())
}

/// The line under the announce toggle.
pub fn announce_line(a: Option<&AnnounceState>) -> String {
    let Some(a) = a.filter(|a| a.mode != AnnounceMode::Off) else { return String::new() };
    match a.status {
        AnnounceStatus::Idle => {
            return match chosen_name(a.call.as_ref()) {
                Some(name) => format!("Announces in #{name} when the live starts, mentioning everyone in the call."),
                None => "Announces in your call's chat when the live starts, mentioning everyone in the call.".into(),
            };
        }
        AnnounceStatus::Pending => return "Announcing…".into(),
        AnnounceStatus::Other => return String::new(),
        AnnounceStatus::Sent | AnnounceStatus::Failed => {}
    }
    if a.error.as_deref() == Some("not_in_call") {
        return "You were not in a Discord call when it tried. Join one, then Try again.".into();
    }
    let chat = match (&a.error, &a.chat) {
        (Some(e), _) if e == "bot_unavailable" => None,
        (_, chat) => chat.as_ref(),
    };
    let Some(chat) = chat else { return "Discord bot unavailable.".into() };
    let text = match chat.error.as_deref() {
        Some("refused") => format!("Discord refused the announce in #{}", chat.channel),
        Some(_) => format!("No permission to write in #{}", chat.channel),
        None if chat.place == Some(ChatPlace::Text) => format!("Announced in #{}", chat.channel),
        None => format!("Announced in #{} chat", chat.channel),
    };
    if a.paused { format!("{text} (paused)") } else { text }
}

/// The line under the login, from `announce_state.link`.
pub fn link_line(link: Option<&Link>) -> String {
    let Some(link) = link else { return String::new() };
    if link.status == LinkStatus::Linked {
        return format!("Linked as @{}.", link.username.as_deref().unwrap_or_default());
    }
    if link.status == LinkStatus::Other {
        return String::new();
    }
    if link.error.as_deref() == Some("login_failed") { "Discord login failed.".into() } else { "Discord bot unavailable.".into() }
}

/// The call the bot sees the broadcaster in (discord-call-status spec 3.3); empty hides the line.
pub fn call_line(call: Option<&Call>) -> Vec<CallPart> {
    let Some(call) = call else { return Vec::new() };
    match call.status {
        CallStatus::In => vec![
            CallPart::Text("The bot sees you in ".into()),
            CallPart::Channel(call.channel.clone().unwrap_or_default()),
            CallPart::Text(" (".into()),
            CallPart::Guild(call.guild.clone().unwrap_or_default()),
            CallPart::Text(").".into()),
        ],
        CallStatus::Away => vec![CallPart::Text("The bot doesn't see you in a call. Join a voice channel in a server the bot is in.".into())],
        CallStatus::Unknown => vec![CallPart::Text("Can't reach the Discord bot.".into())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CallChannel, Chat};

    const IDLE_CALL_CHAT: &str = "Announces in your call's chat when the live starts, mentioning everyone in the call.";

    fn st() -> AnnounceState {
        AnnounceState {
            available: true, mode: AnnounceMode::Chat, status: AnnounceStatus::Idle, paused: false, chat: None, error: None,
            configured: true, login: true, link: None, call: None,
        }
    }
    fn chat(channel: &str, place: Option<ChatPlace>, error: Option<&str>) -> Option<Chat> {
        Some(Chat { channel: channel.into(), place, error: error.map(String::from) })
    }
    fn fixture() -> AnnounceState {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/announce_state.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }
    fn line(a: AnnounceState) -> String {
        announce_line(Some(&a))
    }

    #[test]
    fn announce_line_every_state_the_card_can_be_in() {
        assert_eq!(announce_line(None), "");
        assert_eq!(line(AnnounceState { mode: AnnounceMode::Off, ..st() }), "");
        assert_eq!(line(st()), IDLE_CALL_CHAT);
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Pending, ..st() }), "Announcing…");
        assert_eq!(line(fixture()), "Announced in #general chat");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Sent, paused: true, chat: chat("g", None, None), ..st() }), "Announced in #g chat (paused)");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Failed, error: Some("not_in_call".into()), ..st() }), "You were not in a Discord call when it tried. Join one, then Try again.");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Failed, error: Some("bot_unavailable".into()), ..st() }), "Discord bot unavailable.");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Failed, chat: chat("g", None, Some("no_permission")), ..st() }), "No permission to write in #g");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Failed, ..st() }), "Discord bot unavailable.", "nothing out, no reason");
    }

    #[test]
    fn announce_line_the_chosen_text_channel() {
        let call = fixture().call.unwrap();
        assert_eq!(line(AnnounceState { call: Some(call.clone()), ..st() }), "Announces in #lives when the live starts, mentioning everyone in the call.");
        assert_eq!(line(AnnounceState { call: Some(Call { chosen: None, ..call.clone() }), ..st() }), IDLE_CALL_CHAT);
        let older = Call { status: CallStatus::In, channel: Some("General".into()), guild: Some("Server X".into()), guild_id: None, channels: Vec::new(), chosen: None };
        assert_eq!(line(AnnounceState { call: Some(older), ..st() }), IDLE_CALL_CHAT, "an older bot");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Sent, chat: chat("lives", Some(ChatPlace::Text), None), ..st() }), "Announced in #lives");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Sent, paused: true, chat: chat("lives", Some(ChatPlace::Text), None), ..st() }), "Announced in #lives (paused)");
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Failed, chat: chat("lives", Some(ChatPlace::Text), Some("refused")), ..st() }), "Discord refused the announce in #lives");
        let markup = "<img src=x onerror=alert(1)>";
        let named = Call { channels: vec![CallChannel { id: call.chosen.clone().unwrap(), name: markup.into() }], ..call };
        assert_eq!(line(AnnounceState { call: Some(named), ..st() }), format!("Announces in #{markup} when the live starts, mentioning everyone in the call."), "verbatim");
    }

    #[test]
    fn values_this_app_doesnt_know_show_no_line() {
        assert_eq!(line(AnnounceState { status: AnnounceStatus::Other, ..st() }), "");
        assert_eq!(link_line(Some(&Link { status: LinkStatus::Other, username: None, error: None })), "");
    }

    #[test]
    fn link_line_the_last_link_attempt() {
        assert_eq!(link_line(None), "");
        assert_eq!(link_line(Some(&Link { status: LinkStatus::Linked, username: Some("tavinho".into()), error: None })), "Linked as @tavinho.");
        assert_eq!(link_line(Some(&Link { status: LinkStatus::Failed, username: None, error: Some("login_failed".into()) })), "Discord login failed.");
        assert_eq!(link_line(Some(&Link { status: LinkStatus::Failed, username: None, error: Some("bot_unavailable".into()) })), "Discord bot unavailable.");
    }

    #[test]
    fn call_line_one_line_per_status_names_verbatim_and_marked() {
        assert!(call_line(None).is_empty());
        let t = |s: &str| CallPart::Text(s.into());
        assert_eq!(call_line(fixture().call.as_ref()), [t("The bot sees you in "), CallPart::Channel("General".into()), t(" ("), CallPart::Guild("Server X".into()), t(").")]);
        let away = Call { status: CallStatus::Away, channel: None, guild: None, guild_id: None, channels: Vec::new(), chosen: None };
        assert_eq!(call_line(Some(&away)), [t("The bot doesn't see you in a call. Join a voice channel in a server the bot is in.")]);
        assert_eq!(call_line(Some(&Call { status: CallStatus::Unknown, ..away.clone() })), [t("Can't reach the Discord bot.")]);
        let markup = "<img src=x onerror=alert(1)>";
        let odd = Call { status: CallStatus::In, channel: Some(markup.into()), guild: Some("g".into()), ..away };
        assert_eq!(call_line(Some(&odd))[1], CallPart::Channel(markup.into()));
    }
}
