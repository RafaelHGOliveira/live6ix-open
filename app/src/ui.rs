//! Terminal look: colors when stdout is a console that takes ANSI, plain text otherwise (pipes, old consoles).
use crate::protocol::{Codec, Inventory, StreamConfig, StreamState};
use crate::ui_text::status_text;
use crate::view::Event;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc as std_mpsc};
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode, SetConsoleTitleW,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::w;

static COLOR: AtomicBool = AtomicBool::new(false);
static BAR_OPEN: AtomicBool = AtomicBool::new(false);

/// Window mode (spec 2026-10-06-app-window-design.md, 3): installed once by `window::run`.
/// Without it every function prints, as in a terminal.
pub struct Window {
    pub send: Box<dyn Fn(Event) + Send + Sync>,
    pub invites: Mutex<std_mpsc::Receiver<String>>,
    pub updates: Mutex<std_mpsc::Receiver<bool>>,
}

static WINDOW: OnceLock<Window> = OnceLock::new();

pub fn use_window(window: Window) {
    let _ = WINDOW.set(window);
}

/// Window mode: a restart after an update leaves at once instead of waiting (restart.rs).
pub fn windowed() -> bool {
    WINDOW.get().is_some()
}

fn hhmm() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// Names the window and turns colors on when stdout is a console that accepts ANSI.
pub fn init() {
    if WINDOW.get().is_some() {
        return;
    }
    unsafe {
        let _ = SetConsoleTitleW(w!("Live6ix"));
        let Ok(out) = GetStdHandle(STD_OUTPUT_HANDLE) else { return };
        let mut mode = CONSOLE_MODE(0);
        if GetConsoleMode(out, &mut mode).is_ok() && SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING).is_ok() {
            COLOR.store(true, Ordering::Relaxed);
        }
    }
}

fn paint(code: &str, text: &str) -> String {
    if COLOR.load(Ordering::Relaxed) { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() }
}
fn bold(t: &str) -> String { paint("1", t) }
fn dim(t: &str) -> String { paint("2", t) }
fn red(t: &str) -> String { paint("1;91", t) }
fn green(t: &str) -> String { paint("92", t) }
fn yellow(t: &str) -> String { paint("93", t) }
fn cyan(t: &str) -> String { paint("1;96", t) }

pub fn header() {
    if WINDOW.get().is_some() {
        return;
    }
    println!("\n  {} {}\n", red("●"), bold("Live6ix"));
}

/// Something in progress.
pub fn step(text: &str) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Step(text.into()));
    }
    println!("  {}", dim(text));
}

/// The update's download: a bar in the window; one line redrawn in a console; a line every 10 %
/// when piped (agents, update-local.mjs).
pub fn download(version: &str, percent: u8) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Download { text: format!("Downloading {version}… {percent}%"), percent });
    }
    if !std::io::stdout().is_terminal() {
        if percent.is_multiple_of(10) {
            println!("  {}", dim(&format!("Downloading {version}… {percent}%")));
        }
        return;
    }
    print!("\r  {}", dim(&crate::update::download_line(version, percent)));
    if percent == 100 {
        println!();
    }
    let _ = std::io::stdout().flush();
    BAR_OPEN.store(percent < 100, Ordering::Relaxed);
}

pub fn ok(text: &str) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Ok(text.into()));
    }
    println!("  {} {text}", green("✓"));
}

pub fn warn(text: &str) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Warn(format!("{} {text}", hhmm())));
    }
    // A download that failed midway leaves its bar without a line end.
    if BAR_OPEN.swap(false, Ordering::Relaxed) {
        println!();
    }
    println!("  {} {}", yellow("!"), yellow(text));
}

pub fn links(viewer: &str, host: &str) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Links { viewer: viewer.into(), host: host.into() });
    }
    println!();
    println!("  {}  {}", bold("Viewer link "), cyan(viewer));
    println!("  {}  {}", " ".repeat(12), dim("send this one to your friends"));
    println!("  {}  {}", bold("Control page"), dim(host));
    println!("  {}  {}", " ".repeat(12), dim("opens in your browser; keep it to yourself"));
    println!();
    println!("  {}", dim("Closing this window ends the stream."));
    println!();
}

pub fn prompt(label: &str) {
    if WINDOW.get().is_some() {
        return;
    }
    print!("  {} ", bold(label));
    let _ = std::io::stdout().flush();
}

/// Blocking: call through spawn_blocking. The invite from the window's field, or from stdin;
/// `error` says why the last one was not taken and shows with the request.
pub fn ask_invite(error: Option<&str>) -> String {
    if let Some(w) = WINDOW.get() {
        (w.send)(Event::AskInvite { error: error.map(Into::into) });
        // The window only drops its sender when the process is leaving.
        return w.invites.lock().unwrap().recv().unwrap_or_else(|_| std::process::exit(0));
    }
    if let Some(e) = error {
        warn(e);
    }
    crate::console::prompt_invite()
}

/// Blocking: call through spawn_blocking. Update or Not now from the window's Update screen;
/// otherwise the terminal's [Y/n] (auto-update spec 4.3).
pub fn ask_update(current: &str, available: &str) -> bool {
    if let Some(w) = WINDOW.get() {
        (w.send)(Event::AskUpdate { current: current.into(), available: available.into() });
        // The window only drops its sender when the process is leaving.
        return w.updates.lock().unwrap().recv().unwrap_or_else(|_| std::process::exit(0));
    }
    crate::update::ask_in_terminal(&crate::platform::Ui, current, available)
}

/// An end the broadcaster did not ask for: the reason stays until they close it.
pub fn fatal(message: &str) {
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Fatal(message.into()));
    }
    warn(message);
    crate::console::pause();
}

/// A timestamped line for each change of the stream's state.
pub fn status(state: StreamState, streamed: bool, codec: Option<Codec>, config: &StreamConfig, message: Option<&str>) {
    let text = status_text(state, streamed, codec, config, message);
    if let Some(w) = WINDOW.get() {
        return (w.send)(Event::Status { state, text });
    }
    let text = match state {
        StreamState::Streaming => red(&text),
        StreamState::Error => yellow(&text),
        StreamState::Restarting | StreamState::Stopped | StreamState::Replay => text,
    };
    let t = unsafe { GetLocalTime() };
    println!("  {}  {text}", dim(&format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)));
}

/// `ui_text::summary` with the GPU vendor whose encoder the inventory found.
pub fn summary(inv: &Inventory) -> String {
    let engine = inv.encoders.iter().find_map(|e| match e.encoder.rsplit('_').next() {
        Some("nvenc") => Some("NVENC"),
        Some("amf") => Some("AMF"),
        Some("qsv") => Some("Quick Sync"),
        _ => None,
    });
    crate::ui_text::summary(inv, engine.unwrap_or("x264 (CPU)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Encoder;

    fn inventory() -> Inventory {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn summary_names_the_gpu_vendor_or_software() {
        assert_eq!(summary(&inventory()), "1 monitor · 1 window · AV1, H.265, H.264 via NVENC");
        let mut inv = inventory();
        inv.monitors.push(inv.monitors[0].clone());
        inv.windows.clear();
        inv.encoders = vec![Encoder { codec: Codec::H264, encoder: "libx264".into(), reconfigures: false }];
        assert_eq!(summary(&inv), "2 monitors · 0 windows · H.264 via x264 (CPU)");
    }
}
