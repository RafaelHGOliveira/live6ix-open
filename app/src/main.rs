#![windows_subsystem = "windows"]
use screen_share::app::{self, Env, Outcome};
use screen_share::control::Control;
use screen_share::session::{self, CreateError};
use screen_share::{bundled, config, console, headless, inventory, job::Job, paths, restart, shortcut, tls_relay, ui, update, window};
use screen_share::platform::{Platform, Windows};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

fn main() -> ExitCode {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let args: Vec<String> = std::env::args().collect();
    // The window by default; text for automation and the subcommands (spec app-window 3).
    if args.len() < 2 && std::env::var_os("SCREEN_SHARE_HEADLESS").is_none() {
        return window::run(|| runtime().block_on(run()));
    }
    console::attach();
    match args.get(1).map(String::as_str) {
        None => runtime().block_on(run()),
        Some("inventory") => runtime().block_on(print_inventory()),
        Some("audio-check") => {
            audio_check(&args[2..]);
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("unknown command {other}");
            ExitCode::from(2)
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime")
}

/// The server: SCREEN_SHARE_SERVER, else a placeholder that resolves nowhere (`.invalid`, RFC 2606).
fn base() -> String {
    std::env::var("SCREEN_SHARE_SERVER").unwrap_or_else(|_| "https://server.invalid".into())
}

/// Production defaults; SCREEN_SHARE_* point at a local stack during development.
fn env() -> Env {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("screen-share");
    let ffmpeg = match (std::env::var_os("SCREEN_SHARE_FFMPEG"), bundled::FFMPEG) {
        (Some(p), _) => PathBuf::from(p),
        (None, Some(bytes)) => bundled::extract(bytes, &data, "ffmpeg").unwrap_or_else(|e| {
            ui::warn(&format!("Could not write ffmpeg.exe to {}: {e}", data.display()));
            exe_dir.join("ffmpeg.exe")
        }),
        (None, None) => exe_dir.join("ffmpeg.exe"),
    };
    // Direct mode: SCREEN_SHARE_MEDIAMTX, else the embedded build; none = no Direct in the inventory.
    let mediamtx = match (std::env::var_os("SCREEN_SHARE_MEDIAMTX"), bundled::MEDIAMTX) {
        (Some(p), _) => Some(PathBuf::from(p)),
        (None, Some(bytes)) => bundled::extract(bytes, &data, "mediamtx")
            .map_err(|e| ui::warn(&format!("Could not write mediamtx.exe to {}: {e}; Direct mode is off", data.display())))
            .ok(),
        (None, None) => None,
    }
    .filter(|p| p.exists());
    let base = base();
    let rtsps = std::env::var("SCREEN_SHARE_RTSPS").unwrap_or_else(|_| "server.invalid:8322".into());
    let (host, port) = rtsps.rsplit_once(':').map(|(h, p)| (h.to_string(), p.parse().unwrap_or(8322))).unwrap_or((rtsps.clone(), 8322));
    Env { base, ffmpeg, rtsps_host: host, rtsps_port: port, pinned: tls_relay::embedded(), config_path: paths::config_path(), mediamtx, direct_loopback: std::env::var_os("SCREEN_SHARE_DIRECT_LOOPBACK").is_some(), clips_dir: paths::clips_dir(), games_cache: Some(data.join("games.json")) }
}

enum Created {
    Ok(session::Created),
    InvalidInvite,
    Refused(String),
    Quit,
}

/// VPS down at startup: retry with 1, 2, 4… 30 s, showing each attempt (spec 5).
async fn create(client: &reqwest::Client, base: &str, invite: &str, shutdown: &mut tokio::sync::mpsc::UnboundedReceiver<()>) -> Created {
    for attempt in 0u32.. {
        // The window's X can arrive mid-request ("creating a new link…"): never create a session,
        // or open its page, after the broadcaster closed the app.
        let result = tokio::select! {
            r = session::create(client, base, invite, env!("CARGO_PKG_VERSION")) => r,
            _ = shutdown.recv() => return Created::Quit,
        };
        match result {
            Ok(c) => return Created::Ok(c),
            Err(CreateError::InvalidInvite) => return Created::InvalidInvite,
            Err(CreateError::Refused(m)) => return Created::Refused(m),
            Err(CreateError::Network(e)) => {
                let wait = session::backoff(attempt);
                ui::warn(&format!("Server unreachable ({e}); trying again in {} s (attempt {})", wait.as_secs(), attempt + 1));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = shutdown.recv() => return Created::Quit,
                }
            }
        }
    }
    unreachable!()
}

async fn run() -> ExitCode {
    ui::init();
    ui::header();
    // Auto-update spec 4.1: before env() writes ffmpeg.exe and before the Job Object, so the
    // reopened app starts clean. Release builds only.
    update::run::<Windows>(&base()).await;
    let renamed = std::env::current_exe().ok().and_then(|exe| restart::rename_legacy(&exe));
    if let Some(renamed) = &renamed {
        ui::step(&format!("The app is now {}", renamed.display()));
    }
    let env = env();
    if !env.ffmpeg.exists() {
        ui::fatal(&format!("ffmpeg.exe not found: {}", env.ffmpeg.display()));
        return ExitCode::FAILURE;
    }
    let (mut shutdown, done) = console::install();
    let job = Arc::new(Job::new().expect("job object"));
    // Proof H3 (spec 2026-10-10-app-host-window 8.4): the Job's CPU, for h3-window.mjs.
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SCREEN_SHARE_JOB_STATS") {
        job.clone().log_accounting(path.into());
    }
    let mut saved = config::load(&env.config_path);
    // The first windowed run of a release build offers a desktop shortcut, once (shortcut.rs).
    if ui::windowed() && !cfg!(debug_assertions) && !saved.desktop_shortcut_asked {
        // After the rename current_exe() may still name the old file: the shortcut points at the new one.
        if let Some(exe) = renamed.or_else(|| std::env::current_exe().ok()) {
            let _ = tokio::task::spawn_blocking(move || shortcut::offer(&exe)).await;
        }
        saved.desktop_shortcut_asked = true;
        let _ = config::update(&env.config_path, |c| c.desktop_shortcut_asked = true);
    }
    ui::step("Checking monitors, windows, audio and encoders…");
    let mut inventory = inventory::collect(&env.ffmpeg, &job).await;
    inventory.direct = env.mediamtx.is_some().then_some(true);
    inventory.replay = Some(true);
    ui::ok(&ui::summary(&inventory));
    let client = reqwest::Client::new();
    // Spec 2026-10-10-app-host-window 6: headless, stdin drives the session and each event is a line
    // on stdout. The window reads no stdin and keeps no events: the host page in the browser drives
    // the session (ruling 2026-10-13: back to the web interface).
    let (events, printed) = tokio::sync::mpsc::unbounded_channel();
    if ui::windowed() {
        drop(printed);
    } else {
        tokio::spawn(headless::print_events(printed));
    }
    let mut invite_error: Option<&'static str> = None;
    let code = loop {
        let invite = match saved.invite.clone() {
            Some(i) => i,
            None => tokio::task::spawn_blocking(move || ui::ask_invite(invite_error)).await.expect("prompt"),
        };
        invite_error = None;
        let created = match create(&client, &env.base, &invite, &mut shutdown).await {
            Created::Ok(c) => c,
            Created::InvalidInvite => {
                invite_error = Some("That invite was not accepted. Paste it again.");
                saved.invite = None;
                let _ = config::update(&env.config_path, |c| c.invite = None);
                continue;
            }
            Created::Refused(message) => {
                ui::fatal(&message);
                break ExitCode::FAILURE;
            }
            Created::Quit => break ExitCode::SUCCESS,
        };
        // Through `update`: the window may have saved the chime since `saved` was read.
        let _ = config::update(&env.config_path, |c| c.invite = Some(invite.clone()));
        saved.invite = Some(invite);
        let (viewer, host) = session::links(&env.base, &created);
        ui::links(&viewer, &host);
        console::open_browser(&host);
        let start = config::restore(&saved, &inventory, Windows::DEFAULT_EXCLUSIONS);
        let (_window, commands) = tokio::sync::mpsc::unbounded_channel();
        let commands = if ui::windowed() { commands } else { headless::stdin().commands() };
        match app::run_session::<Windows>(&env, job.clone(), created, inventory.clone(), start, &mut shutdown, Control { commands, events: events.clone() }).await {
            Outcome::Quit => break ExitCode::SUCCESS,
            Outcome::NewSession => {
                ui::step("The session expired; creating a new link…");
                saved = config::load(&env.config_path);
                // Windows and apps changed since startup; encoders stay (probing competes with a stream for the GPU).
                inventory = inventory::refresh(&inventory).await;
            }
            Outcome::Revoked => {
                // Spec 5: say so and ask for another invite.
                invite_error = Some("Your invite was revoked. Paste a new one.");
                // The session saved every configure to disk: reload, or the stale `last` wins.
                let _ = config::update(&env.config_path, |c| c.invite = None);
                saved = config::load(&env.config_path);
                inventory = inventory::refresh(&inventory).await;
            }
            Outcome::Replaced => {
                ui::fatal("This invite started a stream somewhere else; this one ended.");
                break ExitCode::SUCCESS;
            }
        }
    };
    let _ = done.send(());
    code
}

async fn print_inventory() -> ExitCode {
    let started = std::time::Instant::now();
    let job = Job::new().expect("job object");
    let inventory = inventory::collect(&env().ffmpeg, &job).await;
    println!("{}", serde_json::to_string_pretty(&screen_share::protocol::Outgoing::Inventory(inventory)).unwrap());
    eprintln!("inventory in {:.1} s", started.elapsed().as_secs_f32());
    ExitCode::SUCCESS
}

/// `screen-share audio-check <seconds> [--mic] [excluded.exe...]`: mixed PCM on stdout (Task 8).
fn audio_check(args: &[String]) {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(10);
    let microphone = args.iter().any(|a| a == "--mic");
    let exclusions: Vec<String> = args.iter().skip(1).filter(|a| *a != "--mic").cloned().collect();
    let (out, mut blocks) = tokio::sync::mpsc::channel(50);
    let loopback = screen_share::audio::engine::process_loopback_available();
    eprintln!("process loopback: {loopback}");
    let sound = screen_share::on_air::Sound { heard: screen_share::on_air::Heard::Pc, exclusions, microphone, microphone_device: None };
    let (_choice, choice) = tokio::sync::watch::channel(sound);
    let (audio, warnings) = screen_share::audio::engine::start(choice, loopback, out, screen_share::audio::timeline::T0::now());
    for w in warnings.borrow().iter() {
        eprintln!("warning: {w}");
    }
    let mut stdout = std::io::stdout().lock();
    for _ in 0..seconds * 100 {
        let Some(block) = blocks.blocking_recv() else { break };
        if stdout.write_all(&block).is_err() {
            break;
        }
    }
    drop(audio);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_gives_up_when_the_window_ends_mid_request() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        // A server that accepts and never answers: only the shutdown can end create().
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok(c) = listener.accept().await {
                held.push(c);
            }
        });
        let (tx, mut shutdown) = tokio::sync::mpsc::unbounded_channel();
        tx.send(()).unwrap();
        let created = tokio::time::timeout(std::time::Duration::from_secs(2), create(&reqwest::Client::new(), &base, "devinvitedevinvitedevinvit", &mut shutdown)).await;
        assert!(matches!(created, Ok(Created::Quit)), "X while a new link is created must not create it");
    }
}
