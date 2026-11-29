//! Headless mode's local control (spec 2026-10-10-app-host-window 6). One thread reads stdin for the
//! whole process and hands each line to whoever waits: the invite prompt and `pause` take the next
//! line; while a session runs, a line is a command. Every event the session sends the window goes
//! to stdout as an `event <json>` line (`state`, `inventory`, `count`, `viewers`, `announce_state`,
//! `stats`, `ended`, `discord_login`, `replay_result`, `clips_folder`, `online`): all but the preview's stills, which are no line.
//! Window mode never starts the reader.
use crate::control::{Command, Event};
use crate::protocol::{AnnounceMode, StreamConfig};
use serde::Deserialize;
use std::collections::VecDeque;
use std::io::BufRead;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use tokio::sync::mpsc;

/// A stdin line: the host page's messages, in their shapes (configure.json, start.json…). Its own
/// type: `Incoming` is what the socket parses, and stdin takes none of the server's messages.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    Configure { config: StreamConfig },
    Start,
    Stop,
    RefreshInventory,
    Announce {
        mode: AnnounceMode,
        #[serde(default)]
        remembered: bool,
    },
    DiscordChannel { guild: String, channel: Option<String> },
    SaveReplay,
}

/// One stdin line as a command; the error says why it is ignored.
pub fn parse(line: &str) -> Result<Command, String> {
    let line: Line = serde_json::from_str(line).map_err(|e| e.to_string())?;
    Ok(match line {
        Line::Configure { config } => Command::Configure(config),
        Line::Start => Command::Start,
        Line::Stop => Command::Stop,
        Line::RefreshInventory => Command::RefreshInventory,
        Line::Announce { mode, remembered } => Command::Announce { mode, remembered },
        Line::DiscordChannel { guild, channel } => Command::DiscordChannel { guild, channel },
        Line::SaveReplay => Command::SaveReplay,
    })
}

/// The lines of stdin, for whoever waits.
pub struct Stdin(Arc<Shared>);

struct Shared {
    inner: Mutex<Inner>,
    arrived: Condvar,
    report: Box<dyn Fn(&str) + Send + Sync>,
}

#[derive(Default)]
struct Inner {
    /// Lines nobody took yet: the next prompt's, or the next session's first commands.
    queue: VecDeque<String>,
    /// stdin ended.
    closed: bool,
    /// The running session's commands; its receiver drops when the session ends.
    session: Option<mpsc::UnboundedSender<Command>>,
}

impl Stdin {
    /// Lines come only from `push` and `close` (the tests).
    pub fn new(report: impl Fn(&str) + Send + Sync + 'static) -> Stdin {
        Stdin(Arc::new(Shared { inner: Mutex::new(Inner::default()), arrived: Condvar::new(), report: Box::new(report) }))
    }

    /// Reads `input` to its end on a thread of its own.
    pub fn reading(input: impl BufRead + Send + 'static, report: impl Fn(&str) + Send + Sync + 'static) -> Stdin {
        let stdin = Stdin::new(report);
        let reader = Stdin(stdin.0.clone());
        std::thread::Builder::new()
            .name("stdin".into())
            .spawn(move || {
                for line in input.lines() {
                    match line {
                        Ok(line) => reader.push(line),
                        // `lines()` consumed the bad bytes: report it and read on.
                        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => (reader.0.report)(&format!("ignored stdin line: {e}")),
                        Err(_) => break,
                    }
                }
                reader.close();
            })
            .expect("stdin thread");
        stdin
    }

    /// A line as a command: `None` for a blank line (silently) and for anything else that isn't one
    /// (reported).
    fn command_of(&self, line: &str) -> Option<Command> {
        let text = line.trim();
        if text.is_empty() {
            return None;
        }
        // The line's first 80 characters, so a script's author sees which one it was.
        parse(text).map_err(|e| (self.0.report)(&format!("ignored stdin line {:?}: {e}", text.chars().take(80).collect::<String>()))).ok()
    }

    /// One line: the running session's command, else queued for whoever asks next.
    pub fn push(&self, line: String) {
        let mut inner = self.0.inner.lock().unwrap();
        // A session that ended dropped its receiver: from now on lines wait for the prompt.
        if inner.session.as_ref().is_some_and(|s| s.is_closed()) {
            inner.session = None;
        }
        if let Some(session) = &inner.session {
            let Some(command) = self.command_of(&line) else { return };
            if session.send(command).is_ok() {
                return;
            }
            inner.session = None;
        }
        inner.queue.push_back(line);
        self.0.arrived.notify_all();
    }

    /// stdin ended: a prompt gets `None`; a running session keeps running.
    pub fn close(&self) {
        self.0.inner.lock().unwrap().closed = true;
        self.0.arrived.notify_all();
    }

    /// Blocking: the next line nobody took, `None` once stdin ended (the invite prompt, `pause`).
    pub fn next_line(&self) -> Option<String> {
        let mut inner = self.0.inner.lock().unwrap();
        loop {
            if let Some(line) = inner.queue.pop_front() {
                return Some(line);
            }
            if inner.closed {
                return None;
            }
            inner = self.0.arrived.wait(inner).unwrap();
        }
    }

    /// A session's commands: the lines already queued, then every line until the receiver drops.
    pub fn commands(&self) -> mpsc::UnboundedReceiver<Command> {
        let (sender, commands) = mpsc::unbounded_channel();
        let mut inner = self.0.inner.lock().unwrap();
        for line in std::mem::take(&mut inner.queue) {
            if let Some(command) = self.command_of(&line) {
                let _ = sender.send(command);
            }
        }
        inner.session = Some(sender);
        commands
    }
}

static STDIN: OnceLock<Stdin> = OnceLock::new();

/// The process's stdin, read from the first call on. Headless only: window mode never calls it.
pub fn stdin() -> &'static Stdin {
    STDIN.get_or_init(|| Stdin::reading(std::io::BufReader::new(std::io::stdin()), |m| eprintln!("  ! {m}")))
}

/// `event ` and the wire message of the same name, on one line (spec 6).
pub fn event_line(event: &Event) -> String {
    format!("event {}", serde_json::to_string(event).expect("events serialize"))
}

/// Prints every event until the session loop's senders are gone. A still is the window's preview:
/// headless runs a capture only for an open host page, and a JPEG is no line.
pub async fn print_events(mut events: mpsc::UnboundedReceiver<Event>) {
    while let Some(event) = events.recv().await {
        if !matches!(event, Event::Thumbnail(_)) {
            println!("{}", event_line(&event));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CodecChoice, Source};
    use std::time::Duration;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// A Stdin with no reader thread, and what it reported.
    fn fake_stdin() -> (Stdin, Arc<Mutex<Vec<String>>>) {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let kept = reports.clone();
        (Stdin::new(move |m| kept.lock().unwrap().push(m.to_string())), reports)
    }

    #[test]
    fn the_host_pages_messages_parse_into_commands() {
        let Ok(Command::Configure(config)) = parse(&fixture("configure")) else { panic!("configure") };
        assert_eq!((config.source, config.codec, config.bitrate_kbps), (Source::Window { id: "0x000A12F4".into() }, CodecChoice::H264, 8500));
        assert_eq!(parse(&fixture("start")), Ok(Command::Start));
        assert_eq!(parse(&fixture("stop")), Ok(Command::Stop));
        assert_eq!(parse(&fixture("refresh_inventory")), Ok(Command::RefreshInventory));
        assert_eq!(parse(&fixture("save_replay")), Ok(Command::SaveReplay));
        assert_eq!(parse(&fixture("announce")), Ok(Command::Announce { mode: AnnounceMode::Chat, remembered: true }));
        assert_eq!(parse(r#"{"type":"announce","mode":"off"}"#), Ok(Command::Announce { mode: AnnounceMode::Off, remembered: false }));
        let guild = "345678901234567890".to_string();
        assert_eq!(parse(&fixture("discord_channel")), Ok(Command::DiscordChannel { guild: guild.clone(), channel: Some("234567890123456789".into()) }));
        assert_eq!(parse(r#"{"type":"discord_channel","guild":"345678901234567890","channel":null}"#), Ok(Command::DiscordChannel { guild, channel: None }));
    }

    #[test]
    fn what_isnt_a_command_is_an_error() {
        for line in [
            "not json",
            "{}",
            r#"{"type":"hello","role":"app","secret":"x"}"#,
            r#"{"type":"discord_link","username":null}"#,
            r#"{"type":"configure"}"#,
            r#"{"type":"announce","mode":"loud"}"#,
            r#"{"type":"ended","reason":"app_closed"}"#,
            r#"{"type":"choose_clips_folder"}"#,
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn an_invite_line_then_commands_and_a_bad_line_is_ignored() {
        let (stdin, reports) = fake_stdin();
        stdin.push("devinvitedevinvitedevinvit".into());
        assert_eq!(stdin.next_line().as_deref(), Some("devinvitedevinvitedevinvit"), "the prompt takes the invite");
        let mut commands = stdin.commands();
        stdin.push(r#"{"type":"start"}"#.into());
        stdin.push("this is not a command".into());
        stdin.push(r#"{"type":"stop"}"#.into());
        assert_eq!(commands.try_recv(), Ok(Command::Start));
        assert_eq!(commands.try_recv(), Ok(Command::Stop), "the bad line in between is skipped");
        assert!(commands.try_recv().is_err());
        let reports = reports.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].starts_with(r#"ignored stdin line "this is not a command": "#), "{}", reports[0]);
    }

    #[test]
    fn the_report_names_at_most_80_characters_of_the_line() {
        let (stdin, reports) = fake_stdin();
        let _commands = stdin.commands();
        stdin.push("x".repeat(200));
        let reports = reports.lock().unwrap();
        assert!(reports[0].starts_with(&format!("ignored stdin line \"{}\": ", "x".repeat(80))), "{}", reports[0]);
    }

    #[test]
    fn lines_before_the_session_are_its_first_commands() {
        let (stdin, _) = fake_stdin();
        stdin.push(r#"{"type":"refresh_inventory"}"#.into());
        let mut commands = stdin.commands();
        assert_eq!(commands.try_recv(), Ok(Command::RefreshInventory));
    }

    #[test]
    fn after_the_session_ends_a_line_goes_to_the_next_prompt() {
        // An invite revoked: the session ends and the prompt asks for a new one.
        let (stdin, reports) = fake_stdin();
        drop(stdin.commands());
        stdin.push("abcdefghijklmnopqrstuvwxyz".into());
        assert_eq!(stdin.next_line().as_deref(), Some("abcdefghijklmnopqrstuvwxyz"));
        assert!(reports.lock().unwrap().is_empty(), "not taken for a bad command");
    }

    #[test]
    fn a_session_that_closed_its_commands_stops_taking_lines_before_it_drops_them() {
        // `run_session` closes the receiver before the seconds `stop_stream` can take: the next
        // invite, pushed meanwhile, is the prompt's, not a command to report and drop.
        let (stdin, reports) = fake_stdin();
        let mut commands = stdin.commands();
        commands.close();
        stdin.push("abcdefghijklmnopqrstuvwxyz".into());
        assert_eq!(stdin.next_line().as_deref(), Some("abcdefghijklmnopqrstuvwxyz"));
        assert!(reports.lock().unwrap().is_empty());
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn a_stray_enter_during_the_live_is_skipped_silently() {
        let (stdin, reports) = fake_stdin();
        let mut commands = stdin.commands();
        stdin.push(String::new());
        stdin.push("   ".into());
        assert!(commands.try_recv().is_err());
        assert!(reports.lock().unwrap().is_empty());
    }

    #[test]
    fn the_end_of_stdin_ends_the_prompt_not_the_session() {
        let (stdin, _) = fake_stdin();
        let mut commands = stdin.commands();
        stdin.close();
        assert_eq!(commands.try_recv(), Err(mpsc::error::TryRecvError::Empty), "the session keeps its commands open");
        drop(commands);
        assert_eq!(stdin.next_line(), None, "the prompt sees the end");
    }

    #[tokio::test]
    async fn the_reader_thread_reads_its_input_to_the_end() {
        let stdin = Stdin::reading(&b"devinvitedevinvitedevinvit\r\n{\"type\":\"stop\"}\n"[..], |_| {});
        assert_eq!(stdin.next_line().as_deref(), Some("devinvitedevinvitedevinvit"), "CRLF stripped");
        let mut commands = stdin.commands();
        let stop = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.unwrap();
        assert_eq!(stop, Some(Command::Stop));
    }

    #[tokio::test]
    async fn a_line_that_isnt_utf8_is_reported_and_skipped_not_the_end_of_stdin() {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let kept = reports.clone();
        let stdin = Stdin::reading(&b"\xff\xfe not text\n{\"type\":\"stop\"}\n"[..], move |m| kept.lock().unwrap().push(m.to_string()));
        let mut commands = stdin.commands();
        let stop = tokio::time::timeout(Duration::from_secs(2), commands.recv()).await.unwrap();
        assert_eq!(stop, Some(Command::Stop), "the line after the bad one still arrives");
        let reports = reports.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].starts_with("ignored stdin line: "), "{}", reports[0]);
    }

    #[test]
    fn an_event_line_is_event_and_the_wire_message() {
        let count: crate::protocol::HostCount = serde_json::from_str(&fixture("count-host")).unwrap();
        let line = event_line(&Event::Count(count));
        let json = line.strip_prefix("event ").expect("the prefix");
        assert!(!json.contains('\n'), "one line");
        let wire: serde_json::Value = serde_json::from_str(&fixture("count-host")).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(json).unwrap(), wire);
    }
}
