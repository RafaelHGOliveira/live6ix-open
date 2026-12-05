#![windows_subsystem = "windows"]
use screen_share::app::{self, Env};
use screen_share::control::{self, Control, Event};
use screen_share::local::Local;
use screen_share::channel::{self, Channel};
use screen_share::network::{self, Network};
use screen_share::reach::{self, Reach};
use screen_share::{bundled, config, direct, console, headless, inventory, job::Job, paths, restart, shortcut, ui, update, window};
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

/// Where the Update manifest and the new exe are read: SCREEN_SHARE_UPDATES, else a placeholder
/// that resolves nowhere (`.invalid`, RFC 2606).
fn updates() -> String {
    std::env::var("SCREEN_SHARE_UPDATES").unwrap_or_else(|_| "https://server.invalid".into())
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
    // The local MediaMTX: SCREEN_SHARE_MEDIAMTX, else the sibling mediamtx.exe (ADR 0002); none:
    // a Start with Transmit on ends in an error.
    let mediamtx = Some(std::env::var_os("SCREEN_SHARE_MEDIAMTX").map(PathBuf::from).unwrap_or_else(|| exe_dir.join("mediamtx.exe"))).filter(|p| p.exists());
    Env { ffmpeg, config_path: paths::config_path(), mediamtx, direct_loopback: std::env::var_os("SCREEN_SHARE_DIRECT_LOOPBACK").is_some(), clips_dir: paths::clips_dir() }
}

async fn run() -> ExitCode {
    ui::init();
    ui::header();
    // Auto-update spec 4.1: before env() writes ffmpeg.exe and before the Job Object, so the
    // reopened app starts clean. Release builds only.
    update::run::<Windows>(&updates()).await;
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
    let saved = config::load(&env.config_path);
    // The first windowed run of a release build offers a desktop shortcut, once (shortcut.rs).
    if ui::windowed() && !cfg!(debug_assertions) && !saved.desktop_shortcut_asked {
        // After the rename current_exe() may still name the old file: the shortcut points at the new one.
        if let Some(exe) = renamed.or_else(|| std::env::current_exe().ok()) {
            let _ = tokio::task::spawn_blocking(move || shortcut::offer(&exe)).await;
        }
        let _ = config::update(&env.config_path, |c| c.desktop_shortcut_asked = true);
    }
    // The Host page (issue #26): served on 127.0.0.1 and opened in the browser before the slow
    // inventory, which it waits for. Its control socket drives the session; headless, stdin does too
    // and every event is also a stdout line.
    let (events, session_events) = tokio::sync::mpsc::unbounded_channel();
    let (commands_tx, commands) = tokio::sync::mpsc::unbounded_channel();
    let page_events = if ui::windowed() {
        session_events
    } else {
        let (onward, page_events) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(headless::print_events(session_events, onward));
        let mut stdin = headless::stdin().commands();
        let to_session = commands_tx.clone();
        tokio::spawn(async move {
            while let Some(command) = stdin.recv().await {
                if to_session.send(command).is_err() {
                    break;
                }
            }
        });
        page_events
    };
    // Every event to both listeners, the Host pages' and the Viewers' (issue #27), and to the Reach
    // module, whose MediaMTX mapping follows MediaMTX (issue #31).
    let (to_local, local_events) = tokio::sync::mpsc::unbounded_channel();
    let (to_network, network_events) = tokio::sync::mpsc::unbounded_channel();
    let (to_reach, reach_events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(control::fan_out(page_events, vec![to_local, to_network, to_reach]));
    let local = match Local::start(0, local_events, commands_tx.clone()).await {
        Ok(local) => local,
        Err(e) => {
            ui::fatal(&format!("The Host page could not start on 127.0.0.1: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // The Viewers' listener, on every interface (IPv6 too, issue #32), behind this Live's Link secret.
    let network = match Network::start(network::PORT, network_events, commands_tx).await {
        Ok(network) => network,
        Err(e) => {
            ui::fatal(&format!("The viewer link could not start: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let host = local.url();
    let link = network.link();
    if ui::windowed() {
        // The Card shows the LAN link with Copy; its button opens the Host page again.
        ui::links(&link, &host);
        console::open_browser(&host);
    } else {
        let _ = events.send(Event::HostPage { url: host });
    }
    // Who can watch (issues #30 to #33): the Card and the Host page show the Reach text and the
    // link to send (the internet's once the Mapped path, or else the IPv6 path, or else the
    // Punched path holds; else the LAN's), which follows a network change; headless prints both.
    // `reach.stop()` below removes the router's mappings and pinholes and leaves the relays. The
    // IPv6 path only when the listener serves on IPv6. SCREEN_SHARE_PUNCHED (the Windows e2e,
    // app/tests/rendezvous-e2e.mjs) leaves only the Punched path to hold.
    let mut settings = reach::Settings::new(saved.stun_servers.as_deref(), saved.relays.as_deref(), saved.rendezvous.as_deref());
    if std::env::var_os("SCREEN_SHARE_PUNCHED").is_some() {
        settings = settings.punched_only();
    }
    // The Punched path's data channel (issue #33): the App's own peer next to MediaMTX, which
    // answers the Rendezvous's offers into the Viewers' room. Without its UDP port, no Punched path.
    let channel = Channel::start(channel::PORT, channel::Settings::new(settings.stun.clone()), network.room()).await.ok();
    if let Some(channel) = &channel {
        let (offers, asked) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(channel.serve(network.room(), asked));
        settings.offers = Some(offers);
    }
    let ports = reach::Ports { network: network.port(), media_udp: direct::WEBRTC_UDP, channel: channel.as_ref().map_or(0, Channel::port), ipv6: network.on_ipv6() };
    let reach = Reach::start(ports, network.secret().into(), settings);
    tokio::spawn(reach::forward(reach.state(), events.clone(), ui::reach));
    tokio::spawn(reach.follow(reach_events));
    ui::step("Checking monitors, windows, audio and encoders…");
    let mut inventory = inventory::collect(&env.ffmpeg, &job).await;
    inventory.replay = Some(true);
    ui::ok(&ui::summary(&inventory));
    // The session reads `config.json` itself from here on (the window saves the chime meanwhile).
    let start = config::restore(&config::load(&env.config_path), &inventory, Windows::DEFAULT_EXCLUSIONS);
    app::run_session::<Windows>(&env, job.clone(), inventory, start, &mut shutdown, Control { commands, events }).await;
    // End stream, from the page, the Card or Ctrl+C: the pages and the Viewers hear the App closed.
    // The data channel's Viewers hear `ended` through the room, within `network.end()`'s wait.
    tokio::join!(local.end(), network.end(), reach.stop());
    drop(channel);
    let _ = done.send(());
    ExitCode::SUCCESS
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
