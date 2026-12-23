#![windows_subsystem = "windows"]
use screen_share::app::{self, Env};
use screen_share::control::{self, Control, Event};
use screen_share::interfaces::Interfaces;
use screen_share::local::Local;
use screen_share::channel;
use screen_share::network::{self, Network};
use screen_share::reach::{self, Reach};
use screen_share::room::Room;
use screen_share::transmitter::Publish;
use screen_share::{bundled, config, console, headless, inventory, job::Job, media, net, paths, replay, restart, ui, ui_text, update, window};
use screen_share::platform::{Platform, Windows};
use std::io::Write;
use std::net::IpAddr;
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

/// Where the Update manifest and the Release zip are read (issues #37, #64): this repo's `updates`
/// branch and GitHub releases, or one server for both, SCREEN_SHARE_UPDATES, in development.
fn updates() -> (String, String) {
    match std::env::var("SCREEN_SHARE_UPDATES") {
        Ok(base) => (base.clone(), base),
        Err(_) => (update::MANIFESTS.into(), update::RELEASES.into()),
    }
}

/// Production defaults; SCREEN_SHARE_* point at a local stack during development. FFmpeg is
/// SCREEN_SHARE_FFMPEG, else the one a release build embeds, unpacked into
/// %LOCALAPPDATA%\Live6ix\bin (issue #77), else, in a build that embeds none, the sibling
/// `ffmpeg.exe` in the App's own folder (ADR 0007); a missing one is the error the Card shows. `ingest` is where the media hub reads what FFmpeg sends.
fn env(ingest: Publish) -> Result<Env, String> {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let ffmpeg = bundled::ffmpeg(&exe_dir, std::env::var_os("SCREEN_SHARE_FFMPEG").map(PathBuf::from), &paths::local_dir(), bundled::BUNDLE.as_ref())?;
    Ok(Env { ffmpeg, config_path: paths::config_path(), ingest, clips_dir: paths::clips_dir() })
}

/// The addresses the media hub offers Viewers: those of the PC's real adapters, else the one its
/// default route leaves from.
fn local_addresses() -> Vec<IpAddr> {
    Windows::lan_addresses().filter(|all| !all.is_empty()).unwrap_or_else(|| vec![IpAddr::V4(network::lan_ip())])
}

async fn run() -> ExitCode {
    ui::init();
    ui::header();
    // Auto-update spec 4.1: before the Job Object, so the reopened app starts clean. Release builds
    // only.
    let (manifests, releases) = updates();
    update::run::<Windows>(&manifests, &releases).await;
    let renamed = std::env::current_exe().ok().and_then(|exe| restart::rename_legacy(&exe));
    if let Some(renamed) = &renamed {
        ui::step(&format!("The app is now {}", renamed.display()));
    }
    // The media hub's ports FFmpeg sends the Stream to, bound before anything else needs them.
    let ingest = match media::Ingest::bind() {
        Ok(ingest) => ingest,
        Err(e) => {
            ui::fatal(&format!("{}: {e}", ui_text::MEDIA_FAILED));
            return ExitCode::FAILURE;
        }
    };
    let env = match env(ingest.ports()) {
        Ok(env) => env,
        Err(missing) => {
            ui::fatal(&missing.to_string());
            return ExitCode::FAILURE;
        }
    };
    let (mut shutdown, done) = console::install();
    let job = Arc::new(Job::new().expect("job object"));
    // Proof H3 (spec 2026-10-10-app-host-window 8.4): the Job's CPU, for h3-window.mjs.
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("SCREEN_SHARE_JOB_STATS") {
        job.clone().log_accounting(path.into());
    }
    // The first run asks nothing (issue #38): no desktop shortcut offer, the checks start by
    // themselves, and Start goes on air with the defaults of an empty config.
    let saved = config::load(&env.config_path);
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
    // Every event to the Host pages' listener and to the room (issues #27 and #28), which the Viewers of both
    // transports and the Host pages share.
    let (to_local, local_events) = tokio::sync::mpsc::unbounded_channel();
    let (to_room, room_events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(control::fan_out(page_events, vec![to_local, to_room]));
    let room = Room::start(room_events, commands_tx.clone());
    let local = match Local::start(0, local_events, commands_tx.clone(), room.clone()).await {
        Ok(local) => local,
        Err(e) => {
            ui::fatal(&format!("{}: {e}", ui_text::HOST_PAGE_FAILED));
            return ExitCode::FAILURE;
        }
    };
    // The Viewers' listener, on every interface (IPv6 too, issue #32), behind this Live's Link secret.
    let network = match Network::start(network::PORT, room.clone()).await {
        Ok(network) => network,
        Err(e) => {
            ui::fatal(&format!("{}: {e}", ui_text::LINK_FAILED));
            return ExitCode::FAILURE;
        }
    };
    let host = local.url();
    if ui::windowed() {
        // The Card's button opens the Host page again; its Viewer link comes with the Reach, once
        // the checks end (issue #63), never the LAN's beforehand.
        ui::links("", &host);
        console::open_browser(&host);
    } else {
        let _ = events.send(Event::HostPage { url: host });
    }
    // Who can watch (issues #30 to #33): the Card and the Host page show the Reach text and the
    // link to send (the internet's once the Mapped path, or else the IPv6 path, or else the
    // Punched path holds; else the LAN's), which follows a network change; headless prints both.
    // `reach.stop()` below removes the router's mappings and pinholes and leaves the relays. The
    // IPv6 path only when the listener serves on IPv6. SCREEN_SHARE_PUNCHED (the Windows e2e,
    // app/tests/rendezvous-e2e.mjs) leaves only the Punched path to hold. On loopback alone
    // (SCREEN_SHARE_DIRECT_LOOPBACK, every Windows e2e) nothing outside this PC is asked.
    let mut settings = reach::Settings::new(saved.stun_servers.as_deref(), saved.relays.as_deref(), saved.rendezvous.as_deref());
    settings.router = net::gateway;
    if std::env::var_os("SCREEN_SHARE_PUNCHED").is_some() {
        settings = settings.punched_only();
    }
    let loopback = Interfaces::here() == Interfaces::Loopback;
    if loopback {
        settings = settings.loopback_only();
    }
    // The media hub (issue #76): the one process that opens the App's UDP port, which every Path
    // and the Punched path's peers share. FFmpeg sends it the Stream (`ingest`); it answers the
    // Viewers' WHEP through the network listener and the Rendezvous's offers into the Viewers' room.
    let media = match media::Media::start(media::Settings::new(settings.stun.clone(), loopback, local_addresses), ingest, Some(room.clone()), commands_tx.clone()) {
        Ok(media) => media,
        Err(e) => {
            ui::fatal(&format!("{}: {e}", ui_text::MEDIA_FAILED));
            return ExitCode::FAILURE;
        }
    };
    room.set_media(media.handle());
    let (offers, asked) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(channel::serve(media.handle(), asked));
    settings.offers = Some(offers);
    let ports = reach::Ports { network: network.port(), udp: media.port(), ipv6: network.on_ipv6() };
    let reach = Reach::start(ports, network.secret().into(), settings);
    tokio::spawn(reach::forward(reach.state(), events.clone(), ui::reach));
    ui::step("Checking monitors, windows, audio and encoders…");
    let mut inventory = inventory::collect(&env.ffmpeg, &job).await;
    inventory.replay = Some(true);
    ui::ok(&ui::summary(&inventory));
    // The session reads `config.json` itself from here on (the window saves the chime meanwhile).
    let start = config::restore(&config::load(&env.config_path), &inventory, Windows::DEFAULT_EXCLUSIONS);
    app::run_session::<Windows>(&env, job.clone(), inventory, start, &mut shutdown, Control { commands, events }).await;
    // End stream, from the page, the Card or Ctrl+C: the pages and the Viewers hear the App closed.
    // The data channel's Viewers hear `ended` through the room, within `network.end()`'s wait. None of
    // them waits for a Clip still being saved, which has `replay::SAVE_WAIT` to finish.
    tokio::join!(local.end(), network.end(), reach.stop(), replay::finish_saves());
    drop(media);
    let _ = done.send(());
    ExitCode::SUCCESS
}

async fn print_inventory() -> ExitCode {
    let started = std::time::Instant::now();
    let env = match env(Publish { video: 0, audio: 0 }) {
        Ok(env) => env,
        Err(missing) => {
            eprintln!("{missing}");
            return ExitCode::FAILURE;
        }
    };
    let job = Job::new().expect("job object");
    let inventory = inventory::collect(&env.ffmpeg, &job).await;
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
