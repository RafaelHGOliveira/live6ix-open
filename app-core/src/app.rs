//! Session loop (spec 4): commands from the window, the headless stdin or a host page
//! (spec 2026-10-10-app-host-window 4.3), the state to live-control, reconnects.
//! Generic over the OS: everything OS-side comes through `P: Platform` (shared-core spec 4).
use crate::config;
use crate::control::{self, Command, Control};
use crate::games::{self, Catalog};
use crate::hotkey;
use crate::direct::{self, Direct};
use crate::on_air::{Action, OnAir};
use crate::platform::{Platform, Slot, Thumbnails, Transmitter};
use crate::preview::{self, Still};
use crate::replay::{self, ClipSource, FfmpegRemux, Folder, Replay};
use crate::protocol::{Game, Incoming, Inventory, Outgoing, Source, State, StreamConfig, StreamState, Transport};
use crate::session::{self, ConnectError, Created, Event};
use crate::stream::{self, Configure, Step, Stream};
use crate::transmitter::policy::Stats;
use crate::transmitter::{Outputs, Publish, ReplayOutput, Settings, Status};
use crate::chime::Tone;
use crate::ui_text::{codec_label, status_text};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tokio_rustls::rustls::pki_types::CertificateDer;

pub struct Env {
    pub base: String,
    pub ffmpeg: PathBuf,
    pub rtsps_host: String,
    pub rtsps_port: u16,
    pub pinned: CertificateDer<'static>,
    pub config_path: PathBuf,
    /// Direct mode's MediaMTX, when this app has one (spec 2026-10-08-direct-mode 3.1).
    pub mediamtx: Option<PathBuf>,
    /// SCREEN_SHARE_DIRECT_LOOPBACK: UDP on 127.0.0.1 and no STUN (P1, the e2e).
    pub direct_loopback: bool,
    /// Where Clips go by default, created on the first save: each OS's `Videos/Live6ix` or
    /// `Movies/Live6ix`. `clips_dir` in `config.json` replaces it (issue #51).
    pub clips_dir: PathBuf,
    /// Where Discord's game list is kept between runs (issue #94); none: this app doesn't detect games.
    pub games_cache: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Quit,
    NewSession,
    Revoked,
    Replaced,
}

/// A game source on air (issue #35): how often the app looks at the windows (`stream::GAME_WAIT`
/// says how long it waits for one).
const GAME_POLL: Duration = Duration::from_secs(2);
/// How often the running programs are looked at for a Game (issue #94) while a Host page is open and
/// nothing is on air.
const PROGRAM_POLL: Duration = Duration::from_secs(5);
/// Spec 2026-10-08-direct-mode 3.1: an isolated app stops Direct after this long without control,
/// the same window after which live-control ends the session (`graceMs`).
pub const CONTROL_LOST_STOP: Duration = Duration::from_secs(120);
pub const NO_MEDIAMTX: &str = "This app version can't stream directly.";
const NOT_SENT: &str = "Not connected to the server: that Discord change wasn't sent.";

fn control_lost(direct_up: bool, since_control: Duration) -> bool {
    direct_up && since_control >= CONTROL_LOST_STOP
}

/// MediaMTX exits within `DIRECT_EXIT_WINDOW` that end a Direct stream in an error instead of
/// starting it over (each restart makes a new transmitter, so its own restart limit never trips).
const DIRECT_EXITS: usize = 3;
const DIRECT_EXIT_WINDOW: Duration = Duration::from_secs(60);

/// Records a MediaMTX exit at `now`; true when it is the `DIRECT_EXITS`th within the window.
fn too_many_exits(exits: &mut Vec<Instant>, now: Instant) -> bool {
    exits.retain(|t| now.duration_since(*t) < DIRECT_EXIT_WINDOW);
    exits.push(now);
    exits.len() >= DIRECT_EXITS
}

/// MediaMTX's exit with its last output; never, without one.
async fn direct_exit(direct: &mut Option<Direct>) -> String {
    match direct {
        Some(d) => d.exited().await,
        None => std::future::pending().await,
    }
}

/// What the app does after the server ends the session (spec 5).
fn outcome(reason: &str) -> Outcome {
    match reason {
        "invite_revoked" => Outcome::Revoked,
        "replaced" => Outcome::Replaced,
        "app_closed" => Outcome::Quit,
        _ => Outcome::NewSession,
    }
}

/// live-control's answer to `POST /api/discord/login`, when it is a `/discord/start` link with the
/// server's own origin (scheme, host and port): nothing else opens in the browser.
async fn login_link(base: &str, id: &str, key: &str) -> Option<String> {
    let body = serde_json::json!({ "id": id, "key": key });
    let response = reqwest::Client::new().post(format!("{base}/api/discord/login")).json(&body).timeout(Duration::from_secs(10)).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let answer: serde_json::Value = response.json().await.ok()?;
    let url = reqwest::Url::parse(answer["url"].as_str()?).ok()?;
    let server = reqwest::Url::parse(base).ok()?;
    (url.origin() == server.origin() && url.path() == "/discord/start").then(|| url.to_string())
}

/// A folder as the headless stdout prints it; `None` past `replay::MAX_FOLDER`, the app's own guard.
fn folder_text(dir: &Path) -> Option<String> {
    let text = dir.to_string_lossy().into_owned();
    (!text.is_empty() && text.encode_utf16().count() <= replay::MAX_FOLDER).then_some(text)
}

fn tell_replay_result<P: Platform>(events: &mpsc::UnboundedSender<control::Event>, side: &mpsc::UnboundedSender<Outgoing>, ok: bool, message: String) {
    P::play_tone(if ok { Tone::Saved } else { Tone::Failed });
    P::ui().warn(&message);
    let _ = events.send(control::Event::ReplayResult { ok, message: message.clone() });
    let _ = side.send(Outgoing::ReplayResult { ok, message });
}

/// The picker's answer, in `config.json`: the path for the headless stdout, or the line saying why it wasn't kept.
fn keep_clips_folder(config_path: &Path, picked: &Path) -> Result<String, String> {
    let path = folder_text(picked).ok_or("Failed: that folder's path is too long")?;
    config::update(config_path, |c| c.clips_dir = Some(picked.to_path_buf())).map_err(|_| "Failed: couldn't keep that folder")?;
    Ok(path)
}

struct App<'a, P: Platform> {
    env: &'a Env,
    job: Arc<P::Job>,
    created: Created,
    inventory: Inventory,
    /// The config and what goes on air with it: the decisions this loop carries out.
    on_air: OnAir,
    /// The state everyone sees, its message, and what a game Source captures (`stream`).
    stream: Stream,
    /// The status line `ui` showed last; `report` sends a new one only when it differs.
    shown: String,
    warnings: Vec<String>,
    transmitter: Option<P::Transmitter>,
    status_tx: mpsc::UnboundedSender<Status>,
    status_rx: mpsc::UnboundedReceiver<Status>,
    /// Direct mode's MediaMTX while the transport is Direct (spec 2026-10-08-direct-mode 3.1).
    direct: Option<Direct>,
    /// From side tasks (WHEP answers, readers) to the control socket.
    side_tx: mpsc::UnboundedSender<Outgoing>,
    side_rx: mpsc::UnboundedReceiver<Outgoing>,
    /// The last sign of life from control.
    control_seen: Instant,
    /// Recent MediaMTX exits while streaming (`too_many_exits`).
    direct_exits: Vec<Instant>,
    /// The `readers` poll in flight, if any (`poll_readers`).
    readers_poll: Option<tokio::task::JoinHandle<()>>,
    /// The host thumbnail's capture (spec 2026-10-09-host-thumbnail 5) and the slot it fills.
    thumbnails: P::Thumbnails,
    thumbs_rx: Slot,
    /// Some host page is connected and visible, from the server's `hosts`; false while offline.
    hosts_open: bool,
    /// The window shows (spec 2026-10-10-app-host-window 5.4): its preview runs, on air too.
    visible: bool,
    /// The control socket is up; `publish` tells the window when it changes.
    online: bool,
    published_online: Option<bool>,
    /// To the window or the headless stdout (spec 2026-10-10-app-host-window 4.3).
    events: mpsc::UnboundedSender<control::Event>,
    /// What `publish` last told `events`.
    published_inventory: Option<Inventory>,
    published_state: Option<State>,
    /// The inventory this connection got last; `None` on a new connection.
    sent_inventory: Option<Inventory>,
    /// The Replay buffer. Holds nothing unless the config's `replay` is on; a Restart keeps it.
    replay: Replay,
    /// The native picker is open.
    picking: Arc<AtomicBool>,
    /// The combination this loop asked the OS for (`follow_hotkey`), what it got, and its presses.
    hotkey_wanted: Option<String>,
    hotkey: Option<P::Hotkey>,
    hotkey_tx: mpsc::UnboundedSender<()>,
    hotkey_rx: mpsc::UnboundedReceiver<()>,
    /// Discord's game list, loaded in the background (empty until it is: the first inventory never waits).
    catalog: watch::Receiver<Arc<Catalog>>,
    /// The file names (lowercase) of the running programs, the newest first: never a full path.
    programs: Vec<String>,
    /// The games found among the running programs at the last `poll_programs`.
    detected: Vec<Game>,
}

/// What a stretch's Clip is named after: the owning app of a window, the game of a game Source.
fn clip_source(source: &Source, inventory: &Inventory) -> ClipSource {
    match source {
        Source::Monitor { .. } => ClipSource::Monitor,
        Source::Game { id } => ClipSource::App(inventory.games.iter().find(|g| &g.id == id).map_or_else(|| id.clone(), |g| g.name.clone())),
        Source::Window { id } => {
            let exe = inventory.windows.iter().find(|w| &w.id == id).map(|w| w.exe.as_str()).unwrap_or_default();
            let listed = inventory.apps.iter().find(|a| a.exe.eq_ignore_ascii_case(exe)).map(|a| a.name.clone());
            ClipSource::App(listed.unwrap_or_else(|| exe.strip_suffix(".exe").unwrap_or(exe).to_string()))
        }
    }
}

fn replay_window(config: &StreamConfig) -> Duration {
    Duration::from_secs(u64::from(config.replay_minutes) * 60)
}

/// Never resolves without a deadline: a `select!` branch that fires only when one is set.
async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

impl<P: Platform> App<'_, P> {
    /// The state as everyone else hears it (`Stream::reported`, issue #49).
    fn reported_state(&self) -> StreamState {
        self.stream.reported(self.on_air.config().transmit)
    }

    fn snapshot(&self) -> State {
        State {
            hotkey_taken: self.hotkey_wanted.is_some() && self.hotkey.is_none(),
            state: self.reported_state(),
            codec: self.stream.codec(),
            message: self.stream.message().map(String::from),
            // The server drops a state beyond 20 warnings of 300 characters.
            warnings: self.warnings.iter().take(20).map(|w| w.chars().take(300).collect()).collect(),
            config: self.on_air.config().clone(),
        }
    }

    fn state_message(&self) -> Outgoing {
        Outgoing::State(self.snapshot())
    }

    /// Tells the window or the headless stdout what changed since the last call (spec
    /// 2026-10-10-app-host-window 4.3, 6). Nobody listening is fine: the send just fails.
    fn publish(&mut self) {
        if self.published_inventory.as_ref() != Some(&self.inventory) {
            self.published_inventory = Some(self.inventory.clone());
            let _ = self.events.send(control::Event::Inventory(self.inventory.clone()));
        }
        let state = self.snapshot();
        if self.published_state.as_ref() != Some(&state) {
            self.published_state = Some(state.clone());
            let _ = self.events.send(control::Event::State(state));
        }
        if self.published_online != Some(self.online) {
            self.published_online = Some(self.online);
            let _ = self.events.send(control::Event::Online { online: self.online });
        }
    }

    /// The inventory for live-control when this connection hasn't had this one yet (spec 4.3): the
    /// server reads only its encoders and `direct`, and a refresh every 2 s would resend ~0.5 MB.
    fn inventory_to_send(&mut self) -> Option<Outgoing> {
        if self.sent_inventory.as_ref() == Some(&self.inventory) {
            return None;
        }
        self.sent_inventory = Some(self.inventory.clone());
        // This app takes the page's `quit`: every platform announces it here, not in its own inventory.
        Some(Outgoing::Inventory(Inventory { quit: Some(true), ..self.inventory.clone() }))
    }

    /// The reply to a command or a host page's message: the inventory if it changed, then the state.
    async fn send_changes(&mut self, conn: &mut session::Connection) -> Result<(), String> {
        if let Some(m) = self.inventory_to_send() {
            conn.send(&m).await?;
        }
        conn.send(&self.state_message()).await
    }

    /// Stops the current transmitter and drops what it queued on its way out (its final
    /// `Stopped` would otherwise land after the next transmitter's `Restarting`).
    async fn stop_transmitter(&mut self) {
        if let Some(t) = self.transmitter.take() {
            t.stop().await;
            while self.status_rx.try_recv().is_ok() {}
        }
    }

    /// The local MediaMTX's RTSP port, starting it when needed.
    async fn ensure_direct(&mut self) -> Result<u16, String> {
        if let Some(d) = &self.direct {
            return Ok(d.rtsp_port());
        }
        let Some(binary) = self.env.mediamtx.clone() else { return Err(NO_MEDIAMTX.into()) };
        let dir = self.env.config_path.parent().map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
        let d = Direct::start::<P>(&binary, &dir, &self.created.publish_token, self.env.direct_loopback, &self.job).await?;
        let port = d.rtsp_port();
        self.direct = Some(d);
        Ok(port)
    }

    async fn stop_direct(&mut self) {
        if let Some(d) = self.direct.take() {
            d.stop().await;
        }
    }

    /// MediaMTX ended by itself: a stream that was on starts over on a new one (spec 6); viewers
    /// reconnect by themselves.
    async fn on_direct_exit(&mut self, lines: String) {
        self.direct = None;
        let last = lines.lines().last().unwrap_or("no output").to_string();
        P::ui().warn(&format!("The local MediaMTX stopped: {last}"));
        if self.transmitter.is_none() || self.stream.off_air() {
            return;
        }
        if too_many_exits(&mut self.direct_exits, Instant::now()) {
            self.direct_exits.clear();
            self.stop_transmitter().await;
            self.stream.failed(direct::failed(&last));
            self.report();
            return;
        }
        self.start_stream().await;
    }

    /// `readers` go to control only while Direct runs (spec 3.1).
    fn polls_readers(&self) -> bool {
        self.direct.is_some() && self.on_air.config().transport == Transport::Direct
    }

    /// Asks MediaMTX for the readers on a side task, unless the last ask is still out (its two 2 s
    /// timeouts outlast the tick): overlapping polls could answer out of order.
    fn poll_readers(&mut self) {
        if self.readers_poll.as_ref().is_some_and(|p| !p.is_finished()) {
            return;
        }
        let Some(d) = &self.direct else { return };
        let (endpoint, path, tx) = (d.endpoint(), self.created.id.clone(), self.side_tx.clone());
        self.readers_poll = Some(tokio::spawn(async move {
            if let Some(r) = endpoint.poll(&path).await {
                let _ = tx.send(Outgoing::Readers { ready: r.ready, ids: r.ids, bytes_received: r.bytes_received });
            }
        }));
    }

    fn running(&self) -> bool {
        self.transmitter.is_some() && !self.stream.off_air()
    }

    /// `Stream::off_air`: `self.transmitter` stays `Some` until the next Start.
    fn off_air(&self) -> bool {
        self.stream.off_air()
    }

    /// What the still capture follows now (spec 2026-10-10-app-host-window 5.4): the config's source
    /// while the window shows, on and off air; or, for a host page, while one is open and the stream
    /// is off air (spec 2026-10-09-host-thumbnail 5.2). Not while a Configure for a gone source is
    /// refused: the config still names the previous source, which the form no longer shows.
    fn thumbnail_source(&self) -> Option<Source> {
        let refused = self.stream.refused();
        let wanted = self.visible || (self.hosts_open && self.off_air());
        if !wanted || refused {
            return None;
        }
        self.capture()
    }

    /// What the transmitter captures for the config's source now (`Stream::capture`, issue #35).
    fn capture(&self) -> Option<Source> {
        self.stream.capture(&self.on_air.config().source, &self.inventory)
    }

    async fn follow_thumbnails(&mut self) {
        let wanted = self.thumbnail_source();
        self.thumbnails.want(wanted).await;
    }

    /// The control socket is down: no host page to show a still to until the server says so again;
    /// the window's preview carries on.
    async fn control_dropped(&mut self) {
        self.hosts_open = false;
        self.follow_thumbnails().await;
    }

    /// A host page's `thumbnail` for this still: while a page is open and the stream is off air.
    fn page_thumbnail(&self, still: &Still) -> Option<Outgoing> {
        if self.hosts_open && self.off_air() { preview::to_page(still) } else { None }
    }

    /// The capture's latest still: to the window always, and returned for an open host page.
    fn forward_still(&mut self) -> Option<Outgoing> {
        let mut still = self.thumbs_rx.borrow_and_update().clone()?;
        // A game's window goes out as the game, the source the page and the window show (issue #35).
        let source = &self.on_air.config().source;
        if matches!(source, Source::Game { .. }) && self.capture().as_ref() == Some(&still.source) {
            still.source = self.on_air.config().source.clone();
        }
        let page = self.page_thumbnail(&still);
        let _ = self.events.send(control::Event::Thumbnail(still));
        page
    }

    /// Carries out what `on_air` decided; true when it started the stream over (a Direct mode that
    /// can't start ends it in an error instead).
    async fn act(&mut self, action: Action) -> bool {
        match action {
            Action::Keep => return false,
            Action::SetAudio => {
                let sound = self.on_air.sound(&self.inventory);
                if self.transmitter.as_ref().is_some_and(|t| t.set_audio(&sound)) {
                    return false;
                }
            }
            Action::Restart => {}
            Action::Switch(codec) => P::ui().ok(&format!("Viewers changed: switching to {}", codec_label(codec))),
            // The sound first (when it changed too), then the bitrate: either one the transmitter
            // can't take restarts the stream.
            Action::Reconfigure { kbps, audio } => {
                if let Some(t) = self.transmitter.as_ref()
                    && (!audio || t.set_audio(&self.on_air.sound(&self.inventory)))
                    && t.set_bitrate(kbps)
                {
                    return false;
                }
            }
        }
        self.start_stream().await;
        true
    }

    /// UPGRADE_WAIT is over (`OnAir::upgrade`).
    async fn upgrade(&mut self) {
        let running = self.running();
        let action = self.on_air.upgrade(&self.inventory, running);
        self.act(action).await;
    }

    /// The platform's lists again, with the games their windows make (issue #35).
    async fn refresh_inventory(&mut self) {
        self.inventory = with_games_from(P::refresh_inventory(&self.inventory).await, &self.programs, &self.detected);
        // A detected game on air stays listed through the wait for its next window (it keeps its
        // exes, so configure and App sound still know it); `detected` is the last off-air poll's.
        if self.follows_game()
            && let Source::Game { id } = &self.on_air.config().source
            && !self.inventory.games.iter().any(|g| &g.id == id)
            && let Some(game) = self.detected.iter().find(|g| &g.id == id)
        {
            self.inventory.games.push(game.clone());
        }
    }

    /// Every `PROGRAM_POLL` while a Host page is open and nothing is on air: the games among the
    /// running programs (issue #94); the windows are the ones the page's own refresh keeps. True when
    /// the games the inventory lists changed, the only thing that is worth a send.
    async fn poll_programs(&mut self) -> bool {
        let paths = P::running_programs().await;
        let catalog = self.catalog.borrow().clone();
        self.detected = games::detect(&catalog, &paths);
        self.programs = paths.iter().map(|p| games::file_name(p)).collect();
        let games = games::available(&self.inventory.windows, &self.programs, &self.detected);
        let changed = games != self.inventory.games;
        self.inventory.games = games;
        changed
    }

    /// A game source on air, or waiting for its next window (issue #35).
    fn follows_game(&self) -> bool {
        matches!(self.on_air.config().source, Source::Game { .. }) && (self.running() || self.stream.game_lost().is_some())
    }

    /// Every `GAME_POLL` while `follows_game`: the windows again, then `game_step`.
    async fn follow_game(&mut self) {
        if !self.follows_game() {
            return;
        }
        self.refresh_inventory().await;
        self.game_step(Instant::now()).await;
    }

    /// `Stream::game_step` carried out: another window Restarts on it, the end stops the transmitter.
    async fn game_step(&mut self, now: Instant) {
        if !self.follows_game() {
            return;
        }
        match self.stream.game_step(&self.on_air.config().source, &self.inventory, now) {
            Step::Keep => {}
            Step::Follow(window) => {
                let exe = match &window {
                    Source::Window { id } => self.inventory.windows.iter().find(|w| &w.id == id).map(|w| w.exe.clone()),
                    _ => None,
                };
                P::ui().ok(&format!("Following the game: now capturing {}", exe.unwrap_or_default()));
                self.start_stream().await;
            }
            Step::End => {
                self.stop_transmitter().await;
                self.report();
            }
        }
    }

    /// The control socket connected again: a pending switch up is dropped (`OnAir::reconnected`).
    /// The new connection gets the inventory again.
    fn reconnected(&mut self) {
        self.on_air.reconnected();
        self.sent_inventory = None;
    }

    async fn start_stream(&mut self) {
        let following = self.follows_game();
        self.stop_transmitter().await;
        // A game goes on air as the window of it open now, or waits for one (`Stream::begin`).
        let mut config = self.on_air.config().clone();
        let Some(source) = self.stream.begin(&config.source, &self.inventory, following, Instant::now()) else {
            self.report();
            return;
        };
        config.source = source;
        // Direct: MediaMTX first, FFmpeg publishes to it. Server: the old FFmpeg is gone, so is Direct;
        // and Replay only publishes nowhere.
        let outputs = Outputs::of(self.on_air.config());
        let publish = if outputs.stream == Some(Transport::Direct) {
            match self.ensure_direct().await {
                Ok(port) => Some(Publish::Direct { rtsp: port }),
                Err(m) => {
                    self.stream.failed(m);
                    self.report();
                    return;
                }
            }
        } else {
            self.stop_direct().await;
            outputs.stream.map(|_| Publish::Relay)
        };
        let encoder = self.on_air.start(&self.inventory);
        // `start` follows the table for the codec it picked (an Auto switch): FFmpeg gets that bitrate.
        config.bitrate_kbps = self.on_air.config().bitrate_kbps;
        let settings = Arc::new(Settings {
            ffmpeg: self.env.ffmpeg.clone(),
            rtsps_host: self.env.rtsps_host.clone(),
            rtsps_port: self.env.rtsps_port,
            stream: publish,
            pinned: self.env.pinned.clone(),
            id: self.created.id.clone(),
            token: self.created.publish_token.clone(),
            process_loopback: self.inventory.process_loopback,
            replay: outputs.replay.then(|| ReplayOutput { buffer: self.replay.clone(), source: clip_source(&self.on_air.config().source, &self.inventory) }),
        });
        let sound = self.on_air.sound(&self.inventory);
        self.transmitter = Some(<P::Transmitter as Transmitter<P>>::start(settings, self.job.clone(), config, sound, encoder, self.status_tx.clone()));
        self.stream.spawned();
        self.report();
    }

    async fn stop_stream(&mut self) {
        self.stop_transmitter().await;
        self.stop_direct().await;
        self.direct_exits.clear(); // a new stream starts with a clean count
        self.stream.stop();
        self.on_air.stop();
        self.replay.clear();
        self.report();
    }

    /// Where a save writes: the folder the Broadcaster chose (the picker, or `config.json` by hand),
    /// or the default.
    fn clips_folder(&self) -> Folder {
        match config::load(&self.env.config_path).clips_dir.filter(|dir| !dir.as_os_str().is_empty()) {
            Some(dir) => Folder::Chosen(dir),
            None => Folder::Default(self.env.clips_dir.clone()),
        }
    }

    /// The headless stdout's line about the folder, for each connection. A path past the guard (only by
    /// hand in `config.json`) prints none.
    fn clips_folder_text(&self) -> Option<String> {
        folder_text(self.clips_folder().path())
    }

    /// The native picker, on a thread of its own: it waits for the Broadcaster for as long as they
    /// like, and a runtime shutting down would wait for a blocking task. A second click while one is
    /// open opens no other. A cancel changes nothing and says nothing.
    fn choose_clips_folder(&self) {
        if self.picking.swap(true, Ordering::SeqCst) {
            return;
        }
        let (picking, start, config_path) = (self.picking.clone(), self.clips_folder().path().to_path_buf(), self.env.config_path.clone());
        let (events, side) = (self.events.clone(), self.side_tx.clone());
        std::thread::spawn(move || {
            let kept = P::pick_folder(&start).map(|picked| keep_clips_folder(&config_path, &picked));
            picking.store(false, Ordering::SeqCst);
            match kept {
                None => {}
                Some(Ok(path)) => {
                    let _ = events.send(control::Event::ClipsFolder { path });
                }
                Some(Err(message)) => tell_replay_result::<P>(&events, &side, false, message),
            }
        });
    }

    /// Off the session loop: the remux can take seconds and the stream goes on meanwhile. The result
    /// reaches the Card, the host page and the headless stdout from the task itself.
    fn save_replay(&self) {
        let (replay, folder, ffmpeg, job) = (self.replay.clone(), self.clips_folder(), self.env.ffmpeg.clone(), self.job.clone());
        let (events, side) = (self.events.clone(), self.side_tx.clone());
        tokio::task::spawn_blocking(move || {
            let mut remux = FfmpegRemux::<P>::new(ffmpeg, job);
            let saved = replay.save(&folder, P::local_time(), &mut remux);
            let Some((ok, message)) = replay::result_line(&saved, folder.path()) else { return };
            tell_replay_result::<P>(&events, &side, ok, message);
        });
    }

    /// Holds the config's combination while Replay is on and the buffer can have something (off
    /// after Stop, as the host page's button): the old one goes first, so the new one can be the
    /// same keys. A refused one isn't asked again until the combination, Replay or Start changes.
    fn follow_hotkey(&mut self) {
        let config = self.on_air.config();
        let wanted = (config.replay && self.stream.state() != StreamState::Stopped).then(|| config.replay_hotkey.clone());
        if wanted == self.hotkey_wanted {
            return;
        }
        self.hotkey = None;
        self.hotkey = wanted.as_deref().and_then(hotkey::parse).and_then(|combo| P::register_hotkey(combo, self.hotkey_tx.clone()));
        self.hotkey_wanted = wanted;
    }

    /// Tells `ui` the status line when it changed. The window shows the current state, so every
    /// change must reach it, not only the transmitter's (spec 2026-10-06-app-window-design.md, 3).
    fn report(&mut self) -> bool {
        self.follow_hotkey(); // every change of state comes through here
        let state = self.reported_state();
        self.stream.heard(state);
        let streamed = self.stream.streamed();
        let text = status_text(state, streamed, self.stream.codec(), self.on_air.config(), self.stream.message());
        if text == self.shown {
            return false;
        }
        P::ui().status(state, streamed, self.stream.codec(), self.on_air.config(), self.stream.message());
        self.shown = text;
        true
    }

    /// The form's settings: saved as `last`; the stream restarts only for what needs a new FFmpeg.
    async fn configure(&mut self, config: StreamConfig) {
        let running = self.running();
        match self.stream.configure(&config, &self.inventory, running) {
            Configure::Refused => {
                self.report();
                return;
            }
            Configure::Cleared => {
                self.report();
            }
            Configure::Take => {}
        }
        let config = config::reconcile(config, &self.inventory);
        config::save_last(&self.env.config_path, &config, &self.inventory);
        let action = self.on_air.configure(config, &self.inventory, running);
        self.replay.set_window(replay_window(self.on_air.config()));
        if !self.on_air.config().replay {
            self.replay.clear();
        }
        if !self.act(action).await && self.on_air.config().transport == Transport::Server {
            // Direct owns MediaMTX only while the transport is Direct (spec 3.1), e.g. after an error.
            self.stop_direct().await;
        }
        self.follow_hotkey();
    }

    /// A command from the window or the headless stdin, or a host page's message (spec
    /// 2026-10-10-app-host-window 4.3): the same handlers, connected or not. `announce`,
    /// `discord_channel` and Unlink are live-control's own: returned for the socket.
    async fn command(&mut self, command: Command) -> Option<Outgoing> {
        match command {
            Command::Configure(config) => self.configure(config).await,
            Command::Start => {
                if !self.stream.startable(self.on_air.config()) {
                    self.report();
                } else if self.transmitter.is_none() || self.stream.off_air() {
                    // The list may be seconds old (the page asks every 2 s, only while it shows):
                    // `Stream::listed` refuses a window closed since then.
                    self.refresh_inventory().await;
                    if !self.stream.listed(&self.on_air.config().source, &self.inventory) {
                        self.report();
                        return None;
                    }
                    // Without the window, the two captures never overlap (T1): killed and waited
                    // first. With it, the preview runs on air (spec 5.4; H3 measures both).
                    if !self.visible {
                        self.thumbnails.want(None).await;
                    }
                    self.start_stream().await;
                }
            }
            Command::Stop => self.stop_stream().await,
            Command::RefreshInventory => self.refresh_inventory().await,
            Command::Announce { mode, remembered } => {
                // The host's own choice comes back on the next connection (spec 5.6); a remembered
                // one is that choice coming back.
                if !remembered {
                    let _ = config::update(&self.env.config_path, |c| c.announce = Some(mode));
                }
                return Some(Outgoing::Announce { mode, remembered });
            }
            Command::DiscordChannel { guild, channel } => return Some(Outgoing::DiscordChannel { guild, channel }),
            Command::DiscordUnlink => return Some(Outgoing::DiscordLink { username: None }),
            Command::DiscordLogin => self.discord_login(),
            Command::Visible(visible) => self.visible = visible,
            Command::SaveReplay => self.save_replay(),
            Command::ChooseClipsFolder => self.choose_clips_folder(),
        }
        None
    }

    /// Log in with Discord (spec 3.5): live-control's one-use `/discord/start` link, opened in the
    /// browser from a task of its own; the window hears whether it opened.
    fn discord_login(&self) {
        let (base, id, key, events) = (self.env.base.clone(), self.created.id.clone(), self.created.publish_token.clone(), self.events.clone());
        tokio::spawn(async move {
            let link = login_link(&base, &id, &key).await;
            if let Some(url) = &link {
                P::open_url(url);
            }
            let _ = events.send(control::Event::DiscordLogin { ok: link.is_some() });
        });
    }

    /// The announce the host chose last, for live-control on each connection (spec 5.6): it
    /// ignores it once the session has a choice, as it did the page's.
    fn remembered_announce(&self) -> Option<Outgoing> {
        config::load(&self.env.config_path).announce.map(|mode| Outgoing::Announce { mode, remembered: true })
    }

    async fn handle(&mut self, message: Incoming) -> Result<(), Outcome> {
        match message {
            // The host page's controls, until it goes (app-host-window spec 3.1): the window's handlers.
            Incoming::Configure { config } => {
                self.command(Command::Configure(config)).await;
            }
            Incoming::Start => {
                self.command(Command::Start).await;
            }
            Incoming::Stop => {
                self.command(Command::Stop).await;
            }
            // The caller sends `end` first, as for the shutdown channel.
            Incoming::Quit => return Err(Outcome::Quit),
            Incoming::RefreshInventory => {
                self.command(Command::RefreshInventory).await;
            }
            Incoming::Audience { codecs } => {
                let running = self.running();
                let action = self.on_air.audience(codecs, &self.inventory, running, Instant::now());
                self.act(action).await;
            }
            // Direct mode (spec 3.1): each offer on its own task; the answer goes out on the side channel.
            Incoming::WhepOffer { rid, sdp } => {
                let tx = self.side_tx.clone();
                match (&self.direct, self.on_air.config().transport) {
                    (Some(d), Transport::Direct) => {
                        let (endpoint, path) = (d.endpoint(), self.created.id.clone());
                        tokio::spawn(async move {
                            let a = endpoint.offer(&path, sdp).await;
                            let _ = tx.send(Outgoing::WhepAnswer { rid, status: a.status, sdp: a.sdp, session: a.session, id: a.id });
                        });
                    }
                    _ => {
                        let _ = tx.send(Outgoing::WhepAnswer { rid, status: 404, sdp: None, session: None, id: None });
                    }
                }
            }
            Incoming::WhepDelete { session } => {
                // It goes into the DELETE URL: nothing but a MediaMTX session secret.
                if let Some(d) = self.direct.as_ref().filter(|_| direct::valid_session(&session)) {
                    let (endpoint, path) = (d.endpoint(), self.created.id.clone());
                    tokio::spawn(async move { endpoint.delete(&path, &session).await });
                }
            }
            // The host feeds: for the window and the headless stdout (spec 2026-10-10-app-host-window 4.3).
            Incoming::Count(count) => {
                let _ = self.events.send(control::Event::Count(count));
            }
            Incoming::Viewers { viewers } => {
                let _ = self.events.send(control::Event::Viewers { viewers });
            }
            Incoming::AnnounceState(announce) => {
                let _ = self.events.send(control::Event::AnnounceState(announce));
            }
            Incoming::Ended { reason } => {
                let _ = self.events.send(control::Event::Ended { reason: reason.clone() });
                return Err(outcome(&reason));
            }
            Incoming::Hosts { open } => self.hosts_open = open,
            Incoming::SaveReplay => {
                self.command(Command::SaveReplay).await;
            }
            Incoming::ChooseClipsFolder => {
                self.command(Command::ChooseClipsFolder).await;
            }
            Incoming::HelloOk | Incoming::Other => {}
        }
        Ok(())
    }

    /// Runs `fut` (a reconnect delay, a connect attempt) while the control socket is down, still
    /// following the transmitter and taking commands (spec 2026-10-10-app-host-window 4.3). `fut` is
    /// polled by reference: nothing here cancels it. On Ctrl+C it tries once to tell the server the
    /// stream ended, so viewers don't wait out the grace period, and gives the Outcome back instead.
    async fn offline_until<F: Future>(&mut self, mut fut: Pin<&mut F>, shutdown: &mut mpsc::UnboundedReceiver<()>, commands: &mut mpsc::UnboundedReceiver<Command>) -> Result<F::Output, Outcome> {
        let mut game_tick = tokio::time::interval(GAME_POLL);
        game_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                out = fut.as_mut() => return Ok(out),
                _ = game_tick.tick(), if self.follows_game() => self.follow_game().await,
                Some(st) = self.status_rx.recv() => {
                    self.transmitter_status(st).await;
                }
                Ok(()) = self.thumbs_rx.changed() => {
                    let _ = self.forward_still(); // the page's copy has no socket to go to
                }
                Some(c) = commands.recv() => self.offline(c).await,
                Some(()) = self.hotkey_rx.recv() => self.save_replay(),
                lines = direct_exit(&mut self.direct) => self.on_direct_exit(lines).await,
                _ = tokio::time::sleep_until(self.control_seen + CONTROL_LOST_STOP), if self.direct.is_some() => {
                    P::ui().warn("No contact with the server for 2 minutes: stopping the Direct stream.");
                    self.stop_stream().await;
                }
                _ = shutdown.recv() => {
                    let (base, id, token) = (self.env.base.clone(), self.created.id.clone(), self.created.publish_token.clone());
                    let _ = tokio::time::timeout(Duration::from_secs(2), async move {
                        if let Ok(mut c) = session::connect(&base, &id, &token).await {
                            let _ = c.send(&Outgoing::End).await;
                        }
                    })
                    .await;
                    commands.close();
                    self.stop_stream().await;
                    return Err(Outcome::Quit);
                }
            }
            self.follow_thumbnails().await;
            self.publish();
        }
    }

    /// The reconnect delay, offline (`offline_until`); the Outcome when the app was told to quit.
    async fn wait_offline(&mut self, wait: Duration, shutdown: &mut mpsc::UnboundedReceiver<()>, commands: &mut mpsc::UnboundedReceiver<Command>) -> Option<Outcome> {
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        self.offline_until(sleep, shutdown, commands).await.err()
    }

    /// A command while the control socket is down (spec 2026-10-10-app-host-window 4.3): handled now;
    /// the server learns the outcome from the state sent on reconnection. live-control's own messages
    /// have nowhere to go.
    async fn offline(&mut self, command: Command) {
        if self.command(command).await.is_some() {
            P::ui().warn(NOT_SENT);
        }
    }

    /// `session::connect`, offline meanwhile (`offline_until`, spec 4.3): a command is handled while
    /// the attempt runs and doesn't cancel it; the Outcome when the app was told to quit.
    async fn connect_offline(&mut self, shutdown: &mut mpsc::UnboundedReceiver<()>, commands: &mut mpsc::UnboundedReceiver<Command>) -> Result<Result<session::Connection, ConnectError>, Outcome> {
        let env = self.env;
        let (id, token) = (self.created.id.clone(), self.created.publish_token.clone());
        let attempt = session::connect(&env.base, &id, &token);
        tokio::pin!(attempt);
        self.offline_until(attempt, shutdown, commands).await
    }

    fn on_status(&mut self, status: Status) {
        match status {
            // The window's encoder line, connected or not (spec 2026-10-10-app-host-window 4.3); the
            // server only hears them from the connected loop (`outgoing_for`).
            Status::Stats { encoder, stats } => {
                let _ = self.events.send(stats_event(encoder, &stats, self.on_air.bitrate_on_air()));
                return;
            }
            Status::Warnings(w) => self.warnings = w,
            Status::Bitrate(kbps) => {
                self.on_air.bitrate_applied(kbps);
                return;
            }
            // `transmitter_status` Restarts for it before anything reaches here.
            Status::BitrateFailed(_) => return,
            other => self.stream.status(other),
        }
        self.report();
    }

    /// A status from the transmitter, in either loop: a failed Reconfigure Restarts (which
    /// `on_status` can't, it doesn't wait), a stats step may move Auto-lower's bitrate, anything
    /// else as `outgoing_for`. What the connected loop sends.
    async fn transmitter_status(&mut self, status: Status) -> Outgoing {
        // The game's window closed (the match ended): the game's next window goes on air (issue
        // #35), now if it is open already (`Stream::window_closed`).
        if stream::game_window_closed(&self.on_air.config().source, &status) {
            self.stop_transmitter().await;
            self.stream.window_closed(Instant::now());
            self.report();
            self.follow_game().await;
            return self.state_message();
        }
        match &status {
            Status::BitrateFailed(e) => {
                P::ui().warn(&format!("The bitrate didn't change on the air ({e}): restarting the stream"));
                let action = self.on_air.reconfigure_failed();
                self.act(action).await;
                return self.state_message();
            }
            Status::Stats { stats, .. } => {
                let action = self.on_air.stats(stats.send_wait, self.stream.state() == StreamState::Streaming, Instant::now());
                if self.act(action).await {
                    return self.state_message();
                }
            }
            _ => {}
        }
        self.outgoing_for(status)
    }

    /// What a transmitter status sends to the page: `stats` as it is, with the bitrate on air,
    /// anything else updates the state and sends it (spec 2026-10-07-host-stats-presence 3.2).
    fn outgoing_for(&mut self, status: Status) -> Outgoing {
        match status {
            Status::Stats { encoder, stats } => {
                let bitrate_kbps = self.on_air.bitrate_on_air();
                let _ = self.events.send(stats_event(encoder.clone(), &stats, bitrate_kbps));
                Outgoing::Stats { encoder, fps: stats.fps, dropped: stats.dropped, speed: stats.speed, sent_kbps: stats.sent_kbps, send_wait: stats.send_wait, encoder_use: stats.encoder_use, encoder_others: stats.encoder_others, bitrate_kbps }
            }
            other => {
                self.on_status(other);
                self.state_message()
            }
        }
    }
}

/// `inventory` with the games its windows make (issue #35): the platforms list windows, the core games.
fn with_games(inventory: Inventory) -> Inventory {
    with_games_from(inventory, &[], &[])
}

/// `with_games` with the Games detected among the running programs (issue #94).
fn with_games_from(inventory: Inventory, programs: &[String], detected: &[Game]) -> Inventory {
    Inventory { games: games::available(&inventory.windows, programs, detected), ..inventory }
}

/// A transmitter sample as the window's event: every field of `stats`, and the bitrate on air.
fn stats_event(encoder: String, stats: &Stats, bitrate_kbps: Option<u32>) -> control::Event {
    control::Event::Stats {
        bitrate_kbps,
        encoder,
        fps: stats.fps,
        dropped: stats.dropped,
        speed: stats.speed,
        sent_kbps: stats.sent_kbps,
        send_wait: stats.send_wait,
        encoder_use: stats.encoder_use,
        encoder_others: stats.encoder_others,
    }
}

/// Messages that get no `state` reply: WHEP relays answer on the side channel, `hosts` changes no
/// state (spec 2026-10-09-host-thumbnail 5.2), and the host feeds come every count tick, so a reply to
/// each would be a `state` every 2 s (spec 2026-10-10-app-host-window 3.3).
fn is_quiet(m: &Incoming) -> bool {
    matches!(
        m,
        Incoming::WhepOffer { .. } | Incoming::WhepDelete { .. } | Incoming::Hosts { .. } | Incoming::Count(_) | Incoming::Viewers { .. } | Incoming::AnnounceState(_) | Incoming::SaveReplay | Incoming::ChooseClipsFolder
    )
}

pub async fn run_session<P: Platform>(
    env: &Env,
    job: Arc<P::Job>,
    created: Created,
    inventory: Inventory,
    config: StreamConfig,
    shutdown: &mut mpsc::UnboundedReceiver<()>,
    control: Control,
) -> Outcome {
    let Control { mut commands, events } = control;
    let (status_tx, status_rx) = mpsc::unbounded_channel();
    let (side_tx, side_rx) = mpsc::unbounded_channel();
    let (thumbnails, thumbs_rx) = <P::Thumbnails as Thumbnails<P>>::new(env.ffmpeg.clone(), job.clone());
    let replay = Replay::new(replay_window(&config));
    let (hotkey_tx, hotkey_rx) = mpsc::unbounded_channel();
    let (catalog_tx, catalog) = watch::channel(Arc::new(Catalog::default()));
    if let Some(path) = env.games_cache.clone() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        tokio::spawn(async move {
            let _ = catalog_tx.send(Arc::new(games::load::<P>(&path, games::DETECTABLE, now).await));
        });
    }
    let mut s: App<'_, P> = App {
        env,
        job,
        created,
        inventory: with_games(inventory),
        on_air: OnAir::new(config),
        stream: Stream::default(),
        shown: String::new(),
        warnings: Vec::new(),
        transmitter: None,
        status_tx,
        status_rx,
        direct: None,
        side_tx,
        side_rx,
        control_seen: Instant::now(),
        direct_exits: Vec::new(),
        readers_poll: None,
        thumbnails,
        thumbs_rx,
        hosts_open: false,
        visible: false,
        online: false,
        published_online: None,
        events,
        published_inventory: None,
        published_state: None,
        sent_inventory: None,
        replay,
        picking: Arc::new(AtomicBool::new(false)),
        hotkey_wanted: None,
        hotkey: None,
        hotkey_tx,
        hotkey_rx,
        catalog,
        programs: Vec::new(),
        detected: Vec::new(),
    };
    s.publish();
    let mut attempt = 0u32;
    let mut connected_at: Option<std::time::Instant> = None;
    let mut lost = false;
    'connect: loop {
        s.online = false;
        // Every way back here is a dropped socket: no host page to send a still to (spec
        // 2026-10-09-host-thumbnail 5.2); the window's preview goes on.
        s.control_dropped().await;
        if control_lost(s.direct.is_some(), s.control_seen.elapsed()) {
            P::ui().warn("No contact with the server for 2 minutes: stopping the Direct stream.");
            s.stop_stream().await;
        }
        // Whatever changed on the way here (a command whose send failed, the stop above) reaches the
        // window and stdin before the outage's wait, not only after the next reconnection.
        s.publish();
        // A connection that drops right after hello (server restarting, a proxy cutting it) waits
        // like a failed one; only a connection that held for a while resets the backoff.
        if let Some(t) = connected_at.take() {
            if t.elapsed() >= Duration::from_secs(10) {
                attempt = 0;
            } else {
                let wait = session::backoff(attempt);
                attempt += 1;
                P::ui().warn(&format!("Lost the server; trying again in {} s", wait.as_secs()));
                lost = true;
                if let Some(outcome) = s.wait_offline(wait, shutdown, &mut commands).await {
                    return outcome;
                }
            }
        }
        let result = match s.connect_offline(shutdown, &mut commands).await {
            Ok(result) => result,
            Err(outcome) => return outcome,
        };
        let mut conn = match result {
            Ok(c) => {
                connected_at = Some(std::time::Instant::now());
                s.control_seen = Instant::now();
                c
            }
            Err(ConnectError::Closed(Some(4404 | 4401))) => {
                // Closed first: lines pushed while the stream stops wait for the next prompt.
                commands.close();
                s.stop_stream().await;
                return Outcome::NewSession;
            }
            Err(_) => {
                let wait = session::backoff(attempt);
                attempt += 1;
                P::ui().warn(&format!("Lost the server; trying again in {} s", wait.as_secs()));
                lost = true;
                if let Some(outcome) = s.wait_offline(wait, shutdown, &mut commands).await {
                    return outcome;
                }
                continue 'connect;
            }
        };
        while s.side_rx.try_recv().is_ok() {} // answers for offers live-control already gave up on
        s.thumbs_rx.mark_unchanged(); // an image from before the drop never goes out
        s.reconnected();
        // The connected loop publishes only after its first event, which can be 20 s away; the drop
        // is published by the `s.publish()` before the backoff.
        s.online = true;
        s.publish();
        // Issue #51: the folder reaches the headless stdout only, never live-control.
        if let Some(path) = s.clips_folder_text() {
            let _ = s.events.send(control::Event::ClipsFolder { path });
        }
        // The session survived the outage: resend what the page needs (spec 5).
        if s.send_changes(&mut conn).await.is_err() {
            continue 'connect;
        }
        // Spec 5.6: the host's last announce choice, on every connection. `session::connect` already
        // took this connection's hello_ok, so it goes here, after the inventory and the state.
        if let Some(a) = s.remembered_announce()
            && conn.send(&a).await.is_err()
        {
            continue 'connect;
        }
        s.report();
        if lost {
            P::ui().ok("Back online");
            lost = false;
        }
        // A NAT that drops idle connections would otherwise lose host commands silently.
        let mut keepalive = tokio::time::interval(Duration::from_secs(20));
        let mut readers_tick = tokio::time::interval(Duration::from_secs(2));
        readers_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut game_tick = tokio::time::interval(GAME_POLL);
        game_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut program_tick = tokio::time::interval(PROGRAM_POLL);
        program_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = keepalive.tick() => {
                    s.control_seen = Instant::now() - conn.idle_for();
                    if conn.idle_for() > Duration::from_secs(45) || conn.ping().await.is_err() {
                        continue 'connect;
                    }
                }
                event = conn.next() => match event {
                    Event::Message(m) => {
                        s.control_seen = Instant::now();
                        let quiet = is_quiet(&m);
                        let quit = m == Incoming::Quit;
                        if let Err(outcome) = s.handle(m).await {
                            if quit {
                                // Viewers should see "ended", not a drop (as for the shutdown channel).
                                let _ = tokio::time::timeout(Duration::from_secs(2), conn.send(&Outgoing::End)).await;
                            }
                            commands.close();
                            s.stop_stream().await;
                            return outcome;
                        }
                        if !quiet && s.send_changes(&mut conn).await.is_err() {
                            continue 'connect;
                        }
                    }
                    Event::Closed(Some(4404 | 4401)) => {
                        commands.close();
                        s.stop_stream().await;
                        return Outcome::NewSession;
                    }
                    // Another app took this session with the same token.
                    Event::Closed(Some(4409)) => {
                        commands.close();
                        s.stop_stream().await;
                        return Outcome::Replaced;
                    }
                    Event::Closed(_) => continue 'connect,
                },
                // The window's or stdin's commands (spec 2026-10-10-app-host-window 4.3).
                Some(c) = commands.recv() => {
                    let quiet = matches!(c, Command::DiscordLogin | Command::Visible(_) | Command::SaveReplay | Command::ChooseClipsFolder);
                    let sent = match s.command(c).await {
                        Some(m) => conn.send(&m).await,
                        None if quiet => Ok(()),
                        None => s.send_changes(&mut conn).await,
                    };
                    if sent.is_err() {
                        continue 'connect;
                    }
                }
                Some(()) = s.hotkey_rx.recv() => s.save_replay(),
                Some(st) = s.status_rx.recv() => {
                    let m = s.transmitter_status(st).await;
                    if conn.send(&m).await.is_err() {
                        continue 'connect;
                    }
                }
                Some(m) = s.side_rx.recv() => {
                    if conn.send(&m).await.is_err() {
                        continue 'connect;
                    }
                }
                // One image at a time from the slot: a slow upload skips images, never queues them.
                Ok(()) = s.thumbs_rx.changed() => {
                    if let Some(m) = s.forward_still()
                        && conn.send(&m).await.is_err()
                    {
                        continue 'connect;
                    }
                }
                _ = readers_tick.tick(), if s.polls_readers() => s.poll_readers(),
                // A game source follows its windows (issue #35): the state when that changed it.
                _ = game_tick.tick(), if s.follows_game() => {
                    let before = s.snapshot();
                    s.follow_game().await;
                    if s.snapshot() != before && s.send_changes(&mut conn).await.is_err() {
                        continue 'connect;
                    }
                }
                // A Game starts while the page is open (issue #94): the inventory when its games changed.
                _ = program_tick.tick(), if s.hosts_open && s.off_air() => {
                    if s.poll_programs().await && s.send_changes(&mut conn).await.is_err() {
                        continue 'connect;
                    }
                }
                lines = direct_exit(&mut s.direct) => {
                    s.on_direct_exit(lines).await;
                    if conn.send(&s.state_message()).await.is_err() {
                        continue 'connect;
                    }
                }
                _ = until(s.on_air.upgrade_at()) => {
                    s.upgrade().await;
                    if conn.send(&s.state_message()).await.is_err() {
                        continue 'connect;
                    }
                }
                _ = shutdown.recv() => {
                    // `end` first: the console close gives ~5 s, and viewers should see "ended", not a drop.
                    let _ = tokio::time::timeout(Duration::from_secs(2), conn.send(&Outgoing::End)).await;
                    commands.close();
                    s.stop_stream().await;
                    return Outcome::Quit;
                }
            }
            s.follow_thumbnails().await;
            s.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AnnounceMode, Codec, Transport};
    use crate::on_air::{Heard, Sound, UPGRADE_WAIT};
    use crate::platform::testing::{TEST_UI, TestJob, TestPlatform, TestThumbnails};
    use crate::stream::{BOTH_OFF, GAME_WAIT, SOURCE_GONE};
    use crate::transmitter::CAPTURE_GONE;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn inventory() -> Inventory {
        serde_json::from_str(&fixture("inventory")).unwrap()
    }

    fn env(name: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("ss-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Env {
            base: "http://127.0.0.1:1".into(),
            ffmpeg: PathBuf::from("missing-ffmpeg.exe"),
            rtsps_host: "127.0.0.1".into(),
            rtsps_port: 1,
            pinned: crate::tls_relay::embedded(),
            config_path: dir.join("config.json"),
            mediamtx: None,
            direct_loopback: true,
            clips_dir: dir.join("clips"),
            games_cache: None,
        }
    }

    #[tokio::test]
    async fn replay_at_start_reaches_the_transmitter_and_off_gives_todays_chain() {
        let env = env("replay-start");
        let mut s = session(&env);
        s.command(Command::Start).await;
        assert!(!s.transmitter.as_ref().unwrap().replay, "off by default");
        s.command(Command::Stop).await;
        let on = StreamConfig { replay: true, ..s.on_air.config().clone() };
        s.command(Command::Configure(on)).await;
        s.command(Command::Start).await;
        assert!(s.transmitter.as_ref().unwrap().replay);
    }

    #[tokio::test]
    async fn turning_replay_on_or_off_on_the_air_restarts_and_the_duration_doesnt() {
        let env = env("replay-restart");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        let on = StreamConfig { replay: true, ..s.on_air.config().clone() };
        s.command(Command::Configure(on.clone())).await;
        assert!(s.transmitter.as_ref().unwrap().replay, "a new FFmpeg, with tee");
        assert_eq!(s.stream.state(), StreamState::Restarting);
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { replay_minutes: 2, ..on.clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming, "more or less to hold: no Restart");
        let mut feed = s.replay.start_stretch(ClipSource::Monitor);
        feed.push(&crate::replay::test_stream(7000));
        assert!(s.replay.held() >= Duration::from_secs(5), "{:?}", s.replay.held());
        s.command(Command::Configure(StreamConfig { replay: false, ..on })).await;
        assert!(!s.transmitter.as_ref().unwrap().replay, "a new FFmpeg, without tee");
        assert_eq!(s.replay.held(), Duration::ZERO, "Replay off on the air discards the buffer");
    }

    #[tokio::test]
    async fn both_off_cant_be_started_nor_reached_on_the_air() {
        let env = env("replay-both-off");
        let mut s = session(&env);
        let off = StreamConfig { transmit: false, replay: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(off.clone())).await;
        s.command(Command::Start).await;
        assert!(s.transmitter.is_none(), "no FFmpeg");
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Stopped, Some(BOTH_OFF)));
        let only = StreamConfig { replay: true, ..off.clone() };
        s.command(Command::Configure(only.clone())).await;
        assert_eq!(s.stream.message(), None, "the refusal is over");
        s.command(Command::Start).await;
        assert!(s.transmitter.is_some());
        s.command(Command::Configure(off)).await;
        assert_eq!(s.stream.message(), Some(BOTH_OFF));
        assert_eq!(s.job.stops.load(Ordering::Relaxed), 0, "what runs keeps running");
        assert_eq!(*s.on_air.config(), only, "and the page hears the config it has");
    }

    #[tokio::test]
    async fn replay_only_reports_replay_and_publishes_nothing_in_either_transport() {
        let env = env("replay-only");
        let mut s = session(&env);
        // Direct with no MediaMTX in this env: a Stream would end in an error.
        let only = StreamConfig { replay: true, transmit: false, transport: Transport::Direct, ..s.on_air.config().clone() };
        s.inventory.direct = Some(true);
        s.command(Command::Configure(only.clone())).await;
        s.command(Command::Start).await;
        assert_eq!(s.stream.message(), None);
        assert!(s.transmitter.as_ref().unwrap().replay, "the buffer's pipe");
        assert_eq!(s.transmitter.as_ref().unwrap().stream, None, "no relay, no MediaMTX");
        assert_eq!(s.snapshot().state, StreamState::Replay, "not `restarting` for the Viewers while it starts");
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.snapshot().state, StreamState::Replay, "nor `streaming`");
        assert!(!s.off_air(), "for the loop FFmpeg runs");
        s.on_status(Status::Restarting);
        assert_eq!(s.snapshot().state, StreamState::Replay, "a retry of FFmpeg's stays out of sight");
        s.on_status(Status::Error("FFmpeg failed: x".into()));
        assert_eq!(s.snapshot().state, StreamState::Error);
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l == "status: ◆ Replay active"), "the Card says it too");
    }

    #[tokio::test]
    async fn transmit_on_from_replay_only_restarts_and_the_viewers_see_it_coming() {
        let env = env("replay-transmit");
        let mut s = session(&env);
        let only = StreamConfig { replay: true, transmit: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(only.clone())).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { transmit: true, ..only })).await;
        assert_eq!(s.job.stops.load(Ordering::Relaxed), 1, "a new FFmpeg, with the RTSP destination");
        assert_eq!(s.transmitter.as_ref().unwrap().stream, Some(Publish::Relay));
        assert!(s.transmitter.as_ref().unwrap().replay, "and the buffer's pipe still");
        assert_eq!(s.snapshot().state, StreamState::Restarting);
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.snapshot().state, StreamState::Streaming);
    }

    #[tokio::test]
    async fn stop_discards_the_buffer_and_a_save_with_nothing_says_so() {
        let env = env("replay-stop");
        let (mut s, mut seen) = session_with_events(&env);
        let mut feed = s.replay.start_stretch(ClipSource::Monitor);
        feed.push(&crate::replay::test_stream(7000));
        assert!(s.replay.held() >= Duration::from_secs(5), "{:?}", s.replay.held());
        s.command(Command::Stop).await;
        assert_eq!(s.replay.held(), Duration::ZERO);
        s.command(Command::SaveReplay).await;
        let (ok, message) = loop {
            if let control::Event::ReplayResult { ok, message } = seen.recv().await.unwrap() {
                break (ok, message);
            }
        };
        assert_eq!((ok, message.as_str()), (false, "Nothing new to save"));
        assert_eq!(s.side_rx.recv().await, Some(Outgoing::ReplayResult { ok: false, message: "Nothing new to save".into() }));
        assert!(crate::platform::testing::TEST_UI.lines.lock().unwrap().iter().any(|l| l == "tone: Failed"));
    }

    #[tokio::test]
    async fn a_save_that_cant_remux_fails_and_keeps_the_buffer() {
        let env = env("replay-fail");
        let (s, mut seen) = session_with_events(&env);
        let mut feed = s.replay.start_stretch(ClipSource::Monitor);
        feed.push(&crate::replay::test_stream(7000));
        s.save_replay();
        let ok = loop {
            if let control::Event::ReplayResult { ok, .. } = seen.recv().await.unwrap() {
                break ok;
            }
        };
        assert!(!ok, "no FFmpeg at missing-ffmpeg.exe");
        assert!(s.replay.held() >= Duration::from_secs(5), "a retry still has it");
    }

    /// What the test platform's picker answers for this `env`'s default folder.
    fn answer_picks(env: &Env, answer: Option<&Path>) -> crate::platform::testing::PickAnswer {
        let answer = Arc::new(std::sync::Mutex::new(answer.map(Path::to_path_buf)));
        crate::platform::testing::TEST_PICKS.lock().unwrap().insert(env.clips_dir.clone(), answer.clone());
        answer
    }

    fn picks_opened(env: &Env) -> usize {
        let line = format!("pick: {}", env.clips_dir.display());
        crate::platform::testing::TEST_UI.lines.lock().unwrap().iter().filter(|l| **l == line).count()
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{what}");
    }

    #[tokio::test]
    async fn a_picked_folder_goes_to_the_config_the_stdout_and_the_next_save() {
        let env = env("pick-kept");
        config::save(&env.config_path, &config::AppConfig { invite: Some("devinvite".into()), ..Default::default() }).unwrap();
        let picked = env.config_path.with_file_name("picked");
        answer_picks(&env, Some(&picked));
        let (mut s, mut seen) = session_with_events(&env);
        assert_eq!(s.clips_folder(), Folder::Default(env.clips_dir.clone()), "the default until one is picked");
        s.handle(serde_json::from_str(r#"{"type":"choose_clips_folder"}"#).unwrap()).await.unwrap();
        let text = picked.to_string_lossy().into_owned();
        loop {
            if let control::Event::ClipsFolder { path } = seen.recv().await.unwrap() {
                assert_eq!(path, text);
                break;
            }
        }
        let saved = config::load(&env.config_path);
        assert_eq!(saved.clips_dir.as_deref(), Some(&*picked));
        assert_eq!(saved.invite.as_deref(), Some("devinvite"), "through config::update: the rest stays");
        assert_eq!(s.clips_folder(), Folder::Chosen(picked));
        assert_eq!(s.clips_folder_text(), Some(text));
        assert!(s.side_rx.try_recv().is_err(), "nothing about the folder goes to live-control");
    }

    #[tokio::test]
    async fn cancelling_the_picker_changes_nothing_and_says_nothing() {
        let env = env("pick-cancel");
        answer_picks(&env, None);
        let (mut s, mut seen) = session_with_events(&env);
        s.command(Command::ChooseClipsFolder).await;
        until("the picker closes", || picks_opened(&env) == 1 && !s.picking.load(Ordering::SeqCst)).await;
        assert!(!env.config_path.exists(), "nothing written");
        assert!(s.side_rx.try_recv().is_err());
        assert!(seen.try_recv().is_err());
        assert_eq!(s.clips_folder(), Folder::Default(env.clips_dir.clone()));
    }

    // The guard is the open picker: only its thread waits on it, never this task.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn a_second_click_while_the_picker_is_open_opens_no_other() {
        let env = env("pick-twice");
        let picked = env.config_path.with_file_name("picked");
        let answer = answer_picks(&env, Some(&picked));
        let open = answer.lock().unwrap();
        let (mut s, _seen) = session_with_events(&env);
        s.command(Command::ChooseClipsFolder).await;
        until("the picker opens", || picks_opened(&env) == 1).await;
        s.command(Command::ChooseClipsFolder).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(picks_opened(&env), 1);
        drop(open);
        until("the picker closes", || !s.picking.load(Ordering::SeqCst)).await;
        s.command(Command::ChooseClipsFolder).await;
        let again = format!("pick: {}", picked.display());
        until("it opens again, at the folder now chosen", || crate::platform::testing::TEST_UI.lines.lock().unwrap().contains(&again)).await;
    }

    #[tokio::test]
    async fn a_path_the_page_cant_be_told_is_refused_and_the_folder_stays() {
        let env = env("pick-long");
        answer_picks(&env, Some(Path::new(&"x".repeat(1025))));
        let mut s = session(&env);
        s.command(Command::ChooseClipsFolder).await;
        assert_eq!(s.side_rx.recv().await, Some(Outgoing::ReplayResult { ok: false, message: "Failed: that folder's path is too long".into() }));
        assert_eq!(s.clips_folder(), Folder::Default(env.clips_dir.clone()));
    }

    #[tokio::test]
    async fn a_chosen_folder_thats_gone_fails_the_save_and_the_default_is_made() {
        let env = env("save-gone");
        let gone = env.config_path.with_file_name("gone");
        config::save(&env.config_path, &config::AppConfig { clips_dir: Some(gone.clone()), ..Default::default() }).unwrap();
        let (s, mut seen) = session_with_events(&env);
        let mut feed = s.replay.start_stretch(ClipSource::Monitor);
        feed.push(&crate::replay::test_stream(7000));
        s.save_replay();
        let message = loop {
            if let control::Event::ReplayResult { message, .. } = seen.recv().await.unwrap() {
                break message;
            }
        };
        assert_eq!(message, "Failed: the Clips folder is gone");
        assert!(!gone.exists());
        assert!(s.replay.held() >= Duration::from_secs(5), "a retry still has it");
        assert!(crate::platform::testing::TEST_UI.lines.lock().unwrap().iter().any(|l| l == "tone: Failed"));
        // No chosen folder any more: the default is made, whatever the remux then does.
        config::save(&env.config_path, &config::AppConfig::default()).unwrap();
        s.save_replay();
        loop {
            if let control::Event::ReplayResult { .. } = seen.recv().await.unwrap() {
                break;
            }
        }
        assert!(env.clips_dir.is_dir());
    }

    fn held(s: &App<'_, TestPlatform>) -> Option<crate::hotkey::Combo> {
        s.hotkey.as_ref().map(|h| h.combo)
    }

    #[tokio::test]
    async fn the_hotkey_is_held_only_while_replay_is_on_and_stop_or_off_gives_it_back() {
        let env = env("hotkey-held");
        let mut s = session(&env);
        s.command(Command::Start).await;
        assert_eq!(held(&s), None, "Replay off");
        let on = StreamConfig { replay: true, ..s.on_air.config().clone() };
        s.command(Command::Configure(on.clone())).await;
        assert_eq!(held(&s), crate::hotkey::parse("Ctrl+Alt+R"), "turned on during the live, the default");
        s.command(Command::Stop).await;
        assert_eq!(held(&s), None, "Stop");
        assert!(!s.snapshot().hotkey_taken, "nothing wanted");
        s.command(Command::Start).await;
        assert!(held(&s).is_some(), "Start with Replay on");
        s.command(Command::Configure(StreamConfig { replay: false, ..on })).await;
        assert_eq!(held(&s), None, "turned off");
    }

    #[tokio::test]
    async fn a_new_hotkey_needs_no_restart_and_is_kept_in_the_config_file() {
        let env = env("hotkey-change");
        let mut s = session(&env);
        let on = StreamConfig { replay: true, ..s.on_air.config().clone() };
        s.command(Command::Configure(on.clone())).await;
        assert_eq!(held(&s), None, "not started");
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { replay_hotkey: "Alt+F7".into(), ..on })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming, "no Restart");
        assert_eq!(held(&s), crate::hotkey::parse("Alt+F7"));
        assert_eq!(config::load(&env.config_path).last.unwrap().replay_hotkey, "Alt+F7");
    }

    #[tokio::test]
    async fn a_taken_hotkey_shows_in_the_state_and_the_replay_goes_on() {
        use crate::platform::testing::TAKEN_HOTKEY;
        let env = env("hotkey-taken");
        let (mut s, mut seen) = session_with_events(&env);
        let on = StreamConfig { replay: true, replay_hotkey: TAKEN_HOTKEY.into(), ..s.on_air.config().clone() };
        s.command(Command::Configure(on.clone())).await;
        s.command(Command::Start).await;
        assert!(s.transmitter.as_ref().unwrap().replay, "the Replay runs");
        assert!(s.snapshot().hotkey_taken);
        s.command(Command::SaveReplay).await;
        loop {
            if let control::Event::ReplayResult { message, .. } = seen.recv().await.unwrap() {
                assert_eq!(message, "Nothing new to save", "the button still reaches the buffer");
                break;
            }
        }
        s.command(Command::Configure(StreamConfig { replay_hotkey: "Alt+F8".into(), ..on })).await;
        assert!(!s.snapshot().hotkey_taken, "another one is free");
    }

    /// A press saves, the same as the page's button, and the end of the session gives the combination back.
    #[tokio::test]
    async fn a_press_saves_and_closing_the_session_releases_it() {
        use crate::platform::testing::HOTKEYS;
        let (listener, env) = fake_server("hotkey-press").await;
        let combo = crate::hotkey::parse("Ctrl+Alt+F11").unwrap();
        let press = || HOTKEYS.lock().unwrap().iter().find(|(c, _)| *c == combo).map(|(_, fired)| fired.clone());
        let (control, commands, _events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            let config = welcome(&mut ws).await["config"].clone();
            let mut on: StreamConfig = serde_json::from_value(config).unwrap();
            on.replay = true;
            on.replay_hotkey = "Ctrl+Alt+F11".into();
            commands.send(Command::Configure(on)).unwrap();
            commands.send(Command::Start).unwrap();
            loop {
                if next_json(&mut ws).await["state"] == "restarting" {
                    break;
                }
            }
            press().expect("held").send(()).unwrap();
            loop {
                let m = next_json(&mut ws).await;
                if m["type"] == "replay_result" {
                    assert_eq!(m["message"], "Nothing new to save");
                    break;
                }
            }
            shutdown_tx.send(()).unwrap();
            assert_eq!(next_json(&mut ws).await["type"], "end");
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
        assert!(press().is_none(), "closed");
    }

    #[test]
    fn a_clip_is_named_after_the_sources_app() {
        let mut inv = inventory();
        inv.windows = vec![crate::protocol::Window { id: "0x1".into(), title: "t".into(), exe: "League of Legends.exe".into() }, crate::protocol::Window { id: "0x2".into(), title: "t".into(), exe: "Spotify.exe".into() }];
        inv.games = vec![crate::protocol::Game { id: "lol".into(), name: "League of Legends".into(), exes: Vec::new() }];
        let name = |source: Source| clip_source(&source, &inv).name();
        assert_eq!(name(Source::Monitor { index: 0 }), "Monitor");
        assert_eq!(name(Source::Window { id: "0x1".into() }), "League of Legends", "not in the apps with sound: the exe's name");
        assert_eq!(name(Source::Window { id: "0x2".into() }), "Spotify");
        assert_eq!(name(Source::Game { id: "lol".into() }), "League of Legends");
    }

    fn session(env: &Env) -> App<'_, TestPlatform> {
        session_with_events(env).0
    }

    /// `session`, with the receiving end of what it tells the window.
    fn session_with_events(env: &Env) -> (App<'_, TestPlatform>, mpsc::UnboundedReceiver<control::Event>) {
        // The fixture's `games` as the session makes them from its windows (none: Notepad only).
        let inventory = with_games(inventory());
        let config = config::default_config(&config::approved(&inventory), TestPlatform::DEFAULT_EXCLUSIONS);
        let (status_tx, status_rx) = mpsc::unbounded_channel();
        let (side_tx, side_rx) = mpsc::unbounded_channel();
        let (events, seen) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let (thumbnails, thumbs_rx) = TestThumbnails::new(env.ffmpeg.clone(), job.clone());
        let (hotkey_tx, hotkey_rx) = mpsc::unbounded_channel();
        let s = App {
            env,
            job,
            created: Created { id: "abcdefghij".into(), host_key: "k".into(), publish_token: "t".into() },
            inventory,
            on_air: OnAir::new(config),
            stream: Stream::default(),
            shown: String::new(),
            warnings: Vec::new(),
            transmitter: None,
            status_tx,
            status_rx,
            direct: None,
            side_tx,
            side_rx,
            control_seen: Instant::now(),
            direct_exits: Vec::new(),
            readers_poll: None,
            thumbnails,
            thumbs_rx,
            hosts_open: false,
            visible: false,
            online: false,
            published_online: None,
            events,
            published_inventory: None,
            published_state: None,
            sent_inventory: None,
            replay: Replay::new(Duration::from_secs(300)),
            picking: Arc::new(AtomicBool::new(false)),
            hotkey_wanted: None,
            hotkey: None,
            hotkey_tx,
            hotkey_rx,
            catalog: watch::channel(Arc::new(Catalog::default())).1,
            programs: Vec::new(),
            detected: Vec::new(),
        };
        (s, seen)
    }

    type Ws = WebSocketStream<TcpStream>;

    /// A live-control stand-in on loopback: the test accepts and answers each connection itself.
    async fn fake_server(name: &str) -> (TcpListener, Env) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut e = env(name);
        e.base = format!("http://{}", listener.local_addr().unwrap());
        (listener, e)
    }

    /// The next connection, upgraded, with its `hello` read and checked.
    async fn accept(listener: &TcpListener) -> Ws {
        let (tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("a connection in time").unwrap();
        upgrade(tcp).await
    }

    async fn upgrade(tcp: TcpStream) -> Ws {
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let hello = next_json(&mut ws).await;
        assert_eq!((hello["type"].as_str(), hello["role"].as_str(), hello["host"].as_bool()), (Some("hello"), Some("app"), Some(true)));
        ws
    }

    async fn say(ws: &mut Ws, text: &str) {
        ws.send(Message::text(text.to_string())).await.unwrap();
    }

    async fn next_json(ws: &mut Ws) -> serde_json::Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("a message in time") {
                Some(Ok(Message::Text(t))) => return serde_json::from_str(t.as_str()).unwrap(),
                Some(Ok(_)) => continue,
                other => panic!("the socket ended: {other:?}"),
            }
        }
    }

    /// `hello_ok`, then what a new connection gets: the inventory, then the state (returned).
    async fn welcome(ws: &mut Ws) -> serde_json::Value {
        say(ws, r#"{"type":"hello_ok"}"#).await;
        assert_eq!(next_json(ws).await["type"], "inventory");
        let state = next_json(ws).await;
        assert_eq!(state["type"], "state");
        state
    }

    fn fresh_control() -> (Control, mpsc::UnboundedSender<Command>, mpsc::UnboundedReceiver<control::Event>) {
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (events, seen) = mpsc::unbounded_channel();
        (Control { commands, events }, commands_tx, seen)
    }

    /// The next `State` event in `state`, within 2 s.
    async fn state_event(events: &mut mpsc::UnboundedReceiver<control::Event>, state: StreamState) -> State {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), events.recv()).await.expect("the state event in time") {
                Some(control::Event::State(s)) if s.state == state => return s,
                Some(_) => continue,
                None => panic!("the events channel closed"),
            }
        }
    }

    #[tokio::test]
    async fn stop_during_the_backoff() {
        let env = env("stop-backoff");
        let (mut s, mut events) = session_with_events(&env);
        s.command(Command::Start).await;
        assert!(s.transmitter.is_some());
        let (commands_tx, mut commands) = mpsc::unbounded_channel();
        commands_tx.send(Command::Stop).unwrap();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        assert_eq!(s.wait_offline(Duration::from_millis(300), &mut shutdown, &mut commands).await, None);
        assert!(s.transmitter.is_none(), "the transmitter stopped while offline");
        state_event(&mut events, StreamState::Stopped).await;
        assert!(matches!(s.state_message(), Outgoing::State(State { state: StreamState::Stopped, .. })), "what the next connection sends after the inventory");
    }

    #[tokio::test]
    async fn stop_during_a_connect_the_server_never_answers() {
        let (listener, env) = fake_server("stop-unanswered").await;
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            commands.send(Command::Start).unwrap();
            assert_eq!(next_json(&mut ws).await["state"], "restarting");
            state_event(&mut events, StreamState::Restarting).await;
            drop(ws); // the socket drops: 1 s of backoff, then a new attempt
            let (held, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("a new attempt").unwrap();
            // Nobody answers its upgrade: the attempt would wait 10 s before giving up.
            commands.send(Command::Stop).unwrap();
            // TestTransmitter sends no status: Stopped comes only from the Stop, which took the transmitter.
            state_event(&mut events, StreamState::Stopped).await;
            let mut ws = upgrade(held).await; // the same attempt goes on: the command didn't cancel it
            assert_eq!(welcome(&mut ws).await["state"], "stopped", "the next connection says stopped");
            shutdown_tx.send(()).unwrap();
            assert_eq!(next_json(&mut ws).await["type"], "end");
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn quit_from_the_host_page_ends_the_live_and_the_session() {
        let (listener, env) = fake_server("quit-from-page").await;
        let (control, _commands, _events) = fresh_control();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            say(&mut ws, &fixture("quit")).await;
            assert_eq!(next_json(&mut ws).await["type"], "end", "viewers see the live end, not a drop");
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn stop_during_a_connect_that_never_gets_hello_ok() {
        let (listener, env) = fake_server("stop-no-hello-ok").await;
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            commands.send(Command::Start).unwrap();
            assert_eq!(next_json(&mut ws).await["state"], "restarting");
            state_event(&mut events, StreamState::Restarting).await;
            drop(ws);
            // Upgraded and its hello read, but no hello_ok: the attempt would wait 10 s for it.
            let mut ws = accept(&listener).await;
            commands.send(Command::Stop).unwrap();
            state_event(&mut events, StreamState::Stopped).await;
            assert_eq!(welcome(&mut ws).await["state"], "stopped", "the same attempt goes on and says stopped");
            shutdown_tx.send(()).unwrap();
            assert_eq!(next_json(&mut ws).await["type"], "end");
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn shutdown_during_a_connect_the_server_never_answers_returns_promptly() {
        let (listener, env) = fake_server("shutdown-unanswered").await;
        let (control, _commands, _events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let script = async {
            // The TCP connection is accepted and the upgrade never answered: the attempt would wait 10 s.
            let (held, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("an attempt").unwrap();
            shutdown_tx.send(()).unwrap();
            let _ = done_rx.await;
            drop(held);
        };
        let run = async {
            let outcome = tokio::time::timeout(Duration::from_secs(5), session_loop(&env, control, &mut shutdown)).await;
            let _ = done_tx.send(());
            outcome
        };
        let (outcome, ()) = tokio::join!(run, script);
        assert_eq!(outcome.expect("the shutdown didn't wait for the connect attempt"), Outcome::Quit);
    }

    #[tokio::test]
    async fn live_controls_own_commands_offline_are_taken_and_dropped() {
        let env = env("offline-announce");
        let mut s = session(&env);
        let (commands_tx, mut commands) = mpsc::unbounded_channel();
        commands_tx.send(Command::Announce { mode: AnnounceMode::Off, remembered: false }).unwrap();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        assert_eq!(s.wait_offline(Duration::from_millis(200), &mut shutdown, &mut commands).await, None);
        assert!(commands.try_recv().is_err(), "taken now, not left for the next connection");
        assert_eq!(s.stream.state(), StreamState::Stopped);
        let shown = format!("warn: {NOT_SENT}");
        assert!(TEST_UI.lines.lock().unwrap().contains(&shown), "the user is told it wasn't sent");
    }

    /// `run_session` on the test platform, with the fixture's inventory and its default config.
    async fn session_loop(env: &Env, control: Control, shutdown: &mut mpsc::UnboundedReceiver<()>) -> Outcome {
        session_loop_with(env, Arc::new(TestJob::default()), control, shutdown).await
    }

    /// `session_loop` with the job the test reads back.
    async fn session_loop_with(env: &Env, job: Arc<TestJob>, control: Control, shutdown: &mut mpsc::UnboundedReceiver<()>) -> Outcome {
        let inventory = inventory();
        let config = config::default_config(&config::approved(&inventory), TestPlatform::DEFAULT_EXCLUSIONS);
        let created = Created { id: "abcdefghij".into(), host_key: "k".into(), publish_token: "t".into() };
        run_session::<TestPlatform>(env, job, created, inventory, config, shutdown, control).await
    }

    async fn close_with(ws: &mut Ws, code: u16) {
        let frame = CloseFrame { code: CloseCode::from(code), reason: "".into() };
        ws.close(Some(frame)).await.unwrap();
    }

    /// The server closes with `code` while a stream is starting.
    async fn closed_while_connected(name: &str, code: u16) -> Outcome {
        let (listener, env) = fake_server(name).await;
        let (control, commands, _events) = fresh_control();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            commands.send(Command::Start).unwrap();
            assert_eq!(next_json(&mut ws).await["state"], "restarting");
            close_with(&mut ws, code).await;
        };
        let job = Arc::new(TestJob::default());
        // In time: a close that isn't taken as final would reconnect forever.
        let (outcome, ()) = tokio::join!(tokio::time::timeout(Duration::from_secs(5), session_loop_with(&env, job.clone(), control, &mut shutdown)), script);
        let outcome = outcome.expect("the session ended");
        assert_eq!(job.stops.load(Ordering::Relaxed), 1, "the stream stopped");
        outcome
    }

    #[tokio::test]
    async fn a_session_the_server_no_longer_knows_asks_for_a_new_one() {
        assert_eq!(closed_while_connected("closed-4404", 4404).await, Outcome::NewSession);
        assert_eq!(closed_while_connected("closed-4401", 4401).await, Outcome::NewSession);
    }

    #[tokio::test]
    async fn another_app_taking_the_session_replaces_this_one() {
        assert_eq!(closed_while_connected("closed-4409", 4409).await, Outcome::Replaced);
    }

    #[tokio::test]
    async fn a_session_gone_before_hello_ok_asks_for_a_new_one() {
        for code in [4404, 4401] {
            let (listener, env) = fake_server(&format!("hello-{code}")).await;
            let (control, commands, mut events) = fresh_control();
            let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
            let script = async {
                let mut ws = accept(&listener).await;
                commands.send(Command::Start).unwrap();
                state_event(&mut events, StreamState::Restarting).await;
                close_with(&mut ws, code).await;
            };
            let job = Arc::new(TestJob::default());
            let (outcome, ()) = tokio::join!(tokio::time::timeout(Duration::from_secs(5), session_loop_with(&env, job.clone(), control, &mut shutdown)), script);
            assert_eq!(outcome.expect("the session ended"), Outcome::NewSession, "{code}");
            assert_eq!(job.stops.load(Ordering::Relaxed), 1, "the stream stopped");
        }
    }

    /// The session loop has handled everything sent so far and entered its connected loop: it reads
    /// in order, so the pong to a ping sent now comes after them. For the moment before a pause.
    async fn handled(ws: &mut Ws) {
        ws.send(Message::Ping(Vec::new().into())).await.unwrap();
        loop {
            match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("the pong in time") {
                Some(Ok(Message::Pong(_))) => return,
                Some(Ok(_)) => continue,
                other => panic!("the socket ended: {other:?}"),
            }
        }
    }

    /// With the clock paused, a task that is always runnable keeps tokio from jumping to the next
    /// timer on its own, while the socket and the session loop go on. True once `seen` holds,
    /// false if it never does: within `real` of real time and at least 1000 turns, so a starved
    /// thread can't pass a check that nothing happened.
    async fn spin(mut ws: Option<&mut Ws>, real: Duration, mut seen: impl FnMut(Option<Message>) -> bool) -> bool {
        let until = std::time::Instant::now() + real;
        let mut turns = 0;
        while turns < 1000 || std::time::Instant::now() < until {
            turns += 1;
            let frame = match ws.as_mut() {
                Some(ws) => tokio::select! {
                    biased;
                    Some(Ok(frame)) = ws.next() => Some(frame),
                    _ = tokio::task::yield_now() => None,
                },
                None => {
                    tokio::task::yield_now().await;
                    None
                }
            };
            if seen(frame) {
                return true;
            }
        }
        false
    }

    const NOTHING_HAPPENS: Duration = Duration::from_millis(100);
    const IT_HAPPENS: Duration = Duration::from_secs(5);

    fn is_ping(frame: Option<Message>) -> bool {
        matches!(frame, Some(Message::Ping(_)))
    }

    #[tokio::test]
    async fn a_connected_session_pings_every_20_s() {
        let (listener, env) = fake_server("keepalive-ping").await;
        let (control, _commands, _events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            handled(&mut ws).await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(15)).await;
            assert!(!spin(Some(&mut ws), NOTHING_HAPPENS, is_ping).await, "not before 20 s");
            tokio::time::advance(Duration::from_secs(6)).await;
            assert!(spin(Some(&mut ws), IT_HAPPENS, is_ping).await, "at 20 s");
            shutdown_tx.send(()).unwrap();
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn a_server_silent_for_over_45_s_counts_as_lost() {
        let (listener, env) = fake_server("keepalive-silent").await;
        let (control, _commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            handled(&mut ws).await;
            tokio::time::pause();
            let mut offline = |_: Option<Message>| std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(e, control::Event::Online { online: false }));
            offline(None); // the one from before the first connection
            // Nothing reads the socket, so no ping gets its pong. The ticks at 20 s and 40 s find
            // it idle for under 45 s, the one at 60 s for over.
            for at in [20, 40] {
                tokio::time::advance(Duration::from_secs(20)).await;
                assert!(!spin(None, NOTHING_HAPPENS, &mut offline).await, "still connected at {at} s");
            }
            tokio::time::advance(Duration::from_secs(20)).await;
            assert!(spin(None, IT_HAPPENS, &mut offline).await, "lost at 60 s");
            shutdown_tx.send(()).unwrap();
            drop(ws);
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn the_session_loop_switches_up_when_the_wait_ends() {
        let (listener, env) = fake_server("upgrade-in-loop").await;
        let (control, commands, _events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            commands.send(Command::Start).unwrap();
            assert_eq!(next_json(&mut ws).await["state"], "restarting");
            say(&mut ws, r#"{"type":"audience","codecs":["h264"]}"#).await;
            assert_eq!(next_json(&mut ws).await["config"]["bitrateKbps"], 10000, "down at once");
            say(&mut ws, r#"{"type":"audience","codecs":null}"#).await;
            handled(&mut ws).await;
            tokio::time::pause();
            let up = |frame: Option<Message>| {
                matches!(frame, Some(Message::Text(t)) if serde_json::from_str::<serde_json::Value>(t.as_str()).unwrap()["config"]["bitrateKbps"] == 7000)
            };
            // Past the keepalive's ticks one at a time: reading answers each ping.
            for by in [Duration::from_secs(20), Duration::from_secs(20), UPGRADE_WAIT - Duration::from_secs(45)] {
                tokio::time::advance(by).await;
                assert!(!spin(Some(&mut ws), NOTHING_HAPPENS, up).await, "up waits");
            }
            tokio::time::advance(Duration::from_secs(6)).await;
            assert!(spin(Some(&mut ws), IT_HAPPENS, up).await, "up when the wait ends");
            shutdown_tx.send(()).unwrap();
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    /// `env` with tools/mediamtx's binary (loopback mode); None, and the test is skipped, without it.
    fn mediamtx_env(name: &str) -> Option<Env> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut e = env(name);
        e.mediamtx = Some(crate::direct::test_binary()?);
        Some(e)
    }

    /// Streaming Direct to a real loopback MediaMTX. `TestTransmitter` runs nothing, so MediaMTX
    /// stays up, as after a Direct stream's FFmpeg error.
    async fn direct_session(e: &Env) -> App<'_, TestPlatform> {
        let mut s = session(e);
        s.command(Command::Configure(StreamConfig { transport: Transport::Direct, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        assert!(s.direct.is_some() && s.transmitter.is_some());
        s
    }

    #[test]
    fn three_mediamtx_exits_within_a_minute_are_too_many() {
        let t0 = Instant::now();
        let mut exits = Vec::new();
        assert!(!too_many_exits(&mut exits, t0));
        assert!(!too_many_exits(&mut exits, t0 + Duration::from_secs(61)), "the first one is out of the window");
        assert!(!too_many_exits(&mut exits, t0 + Duration::from_secs(70)));
        assert!(too_many_exits(&mut exits, t0 + Duration::from_secs(80)));
    }

    #[tokio::test]
    async fn a_mediamtx_that_keeps_dying_ends_the_stream_in_an_error() {
        let env = env("direct-dying");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_direct_exit("starting\nfirst".into()).await;
        s.on_direct_exit("starting\nsecond".into()).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "the first two start the stream over");
        assert!(s.transmitter.is_some());
        s.on_direct_exit("starting\nlast line".into()).await;
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some("MediaMTX failed: last line")));
        assert!(s.transmitter.is_none());
    }

    #[tokio::test]
    async fn a_stop_starts_the_mediamtx_exit_count_over() {
        let env = env("direct-exits-reset");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_direct_exit("first".into()).await;
        s.on_direct_exit("second".into()).await;
        s.command(Command::Stop).await;
        s.command(Command::Start).await;
        s.on_direct_exit("third".into()).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "the exits before the Stop don't count");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_readers_poll_still_out_skips_the_tick() {
        let Some(e) = mediamtx_env("direct-poll") else { return };
        let mut s = direct_session(&e).await;
        s.poll_readers();
        s.poll_readers(); // the first one is still out
        s.readers_poll.take().unwrap().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut readers = 0;
        while let Ok(m) = s.side_rx.try_recv() {
            readers += usize::from(matches!(m, Outgoing::Readers { .. }));
        }
        assert_eq!(readers, 1, "one poll at a time");
        s.poll_readers();
        s.readers_poll.take().unwrap().await.unwrap();
        assert!(matches!(s.side_rx.try_recv(), Ok(Outgoing::Readers { .. })), "the next tick polls again");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn direct_stops_after_120_s_without_control() {
        let Some(e) = mediamtx_env("direct-lost") else { return };
        let mut s = direct_session(&e).await;
        s.control_seen = Instant::now() - CONTROL_LOST_STOP;
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let (_commands_tx, mut commands) = mpsc::unbounded_channel();
        assert_eq!(s.wait_offline(Duration::from_millis(500), &mut shutdown, &mut commands).await, None);
        assert_eq!(s.stream.state(), StreamState::Stopped);
        assert!(s.direct.is_none() && s.transmitter.is_none());
    }

    #[tokio::test]
    async fn direct_keeps_running_with_control_seen_119_s_ago() {
        let Some(e) = mediamtx_env("direct-kept") else { return };
        let mut s = direct_session(&e).await;
        s.control_seen = Instant::now() - Duration::from_secs(119);
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let (_commands_tx, mut commands) = mpsc::unbounded_channel();
        assert_eq!(s.wait_offline(Duration::from_millis(300), &mut shutdown, &mut commands).await, None);
        assert!(s.direct.is_some() && s.transmitter.is_some());
        assert!(s.polls_readers());
        s.stop_stream().await;
        assert!(s.direct.is_none());
    }

    #[tokio::test]
    async fn server_chosen_while_not_streaming_stops_the_local_mediamtx() {
        let Some(e) = mediamtx_env("direct-error") else { return };
        let mut s = direct_session(&e).await;
        s.on_status(Status::Error("boom".into()));
        assert!(s.polls_readers());
        let server = StreamConfig { transport: Transport::Server, ..s.on_air.config().clone() };
        s.command(Command::Configure(server)).await;
        assert!(s.direct.is_none(), "MediaMTX runs only while the transport is Direct");
        assert!(!s.polls_readers());
        assert_eq!(s.stream.state(), StreamState::Error, "nothing restarted");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn an_offer_without_a_local_mediamtx_is_answered_404() {
        let env = env("offer");
        let mut s = session(&env);
        assert_eq!(s.handle(Incoming::WhepOffer { rid: "r1".into(), sdp: "v=0".into() }).await, Ok(()));
        assert_eq!(s.side_rx.recv().await, Some(Outgoing::WhepAnswer { rid: "r1".into(), status: 404, sdp: None, session: None, id: None }));
    }

    #[tokio::test]
    async fn direct_without_mediamtx_is_an_error_not_a_server_stream() {
        let env = env("direct-missing");
        let mut s = session(&env);
        s.command(Command::Configure(StreamConfig { transport: Transport::Direct, ..s.on_air.config().clone() })).await;
        assert_eq!(s.command(Command::Start).await, None);
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some(NO_MEDIAMTX)));
        assert!(s.transmitter.is_none());
    }

    #[test]
    fn direct_stops_after_two_minutes_without_control() {
        assert!(!control_lost(true, Duration::from_secs(119)));
        assert!(control_lost(true, Duration::from_secs(120)));
        assert!(!control_lost(false, Duration::from_secs(600)), "Server mode: the VPS ends the path by itself");
    }

    #[tokio::test]
    async fn switching_transport_starts_and_stops_the_local_mediamtx() {
        let Some(e) = mediamtx_env("direct-switch") else { return };
        let mut s = session(&e);
        let direct = StreamConfig { transport: Transport::Direct, ..s.on_air.config().clone() };
        s.command(Command::Configure(direct.clone())).await;
        s.command(Command::Start).await;
        assert!(s.direct.is_some(), "Direct starts MediaMTX before FFmpeg");
        assert!(s.polls_readers());
        s.command(Command::Configure(StreamConfig { transport: Transport::Server, ..direct })).await;
        assert!(s.direct.is_none(), "Server stops it once the old FFmpeg is gone");
        assert!(!s.polls_readers(), "no readers in Server mode");
        s.stop_stream().await;
    }

    #[test]
    fn stats_go_out_as_they_are_and_leave_the_state_alone() {
        let env = env("stats");
        let mut s = session(&env);
        s.on_status(Status::Streaming(Codec::Av1));
        let shown = s.shown.clone();
        let stats = Status::Stats { encoder: "av1_nvenc".into(), stats: Stats { fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps: Some(9800), send_wait: Some(0.0), encoder_use: Some(92.0), encoder_others: Some(35.0) } };
        assert_eq!(s.outgoing_for(stats.clone()), Outgoing::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps: Some(9800), send_wait: Some(0.0), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: None }, "no transmitter started in this test: no bitrate on air");
        s.on_status(stats); // while offline: ignored
        assert_eq!((s.stream.state(), s.stream.codec(), s.shown.clone()), (StreamState::Streaming, Some(Codec::Av1), shown));
        assert!(matches!(s.outgoing_for(Status::Stopped), Outgoing::State(State { state: StreamState::Stopped, .. })));
    }

    #[tokio::test]
    async fn every_state_change_reaches_the_status_line() {
        let env = env("report");
        let mut s = session(&env);
        assert!(s.report(), "the first state of a session is reported");
        assert_eq!(s.shown, "■ Stopped");
        assert!(!s.report(), "the same line twice is reported once");
        s.on_status(Status::Streaming(Codec::Av1));
        assert!(s.shown.starts_with("● Live  AV1"), "{}", s.shown);
        assert_eq!(s.command(Command::Stop).await, None);
        assert_eq!(s.shown, "⏸ Paused", "the page's Pause reaches the window");
        s.on_status(Status::Streaming(Codec::Av1));
        assert!(s.shown.starts_with("● Live  AV1"), "Resume: {}", s.shown);
    }

    #[tokio::test]
    async fn stopped_before_the_first_start_and_after_replay_only() {
        let env = env("report-replay");
        let mut s = session(&env);
        s.report();
        assert_eq!(s.shown, "■ Stopped", "a Live that never started");
        s.command(Command::Configure(StreamConfig { transmit: false, replay: true, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.shown, "◆ Replay active");
        s.command(Command::Stop).await;
        assert_eq!(s.shown, "■ Stopped", "Replay only never went on air (the page: Ready)");
        s.command(Command::Configure(StreamConfig { transmit: true, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Stop).await;
        assert_eq!(s.shown, "⏸ Paused");
        let mut next = session(&env);
        next.report();
        assert_eq!(next.shown, "■ Stopped", "a new Live starts again at Stopped");
    }

    #[tokio::test]
    async fn start_reports_restarting() {
        let env = env("report-start");
        let mut s = session(&env);
        assert_eq!(s.command(Command::Start).await, None);
        assert_eq!(s.shown, "↻ Restarting…");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_vanished_source_while_stopped_reports_the_error() {
        let env = env("report-gone");
        let mut s = session(&env);
        let gone = StreamConfig { source: Source::Window { id: "0xDEAD".into() }, ..s.on_air.config().clone() };
        assert_eq!(s.command(Command::Configure(gone)).await, None);
        assert_eq!(s.shown, format!("! Error: {SOURCE_GONE}"));
    }

    #[test]
    fn ended_reasons_map_to_outcomes() {
        assert_eq!(outcome("invite_revoked"), Outcome::Revoked);
        assert_eq!(outcome("replaced"), Outcome::Replaced);
        assert_eq!(outcome("app_closed"), Outcome::Quit);
        assert_eq!(outcome("grace_expired"), Outcome::NewSession);
        assert_eq!(outcome("server_stopped"), Outcome::NewSession);
    }

    #[tokio::test]
    async fn configure_while_stopped_saves_without_starting() {
        let env = env("configure");
        let mut s = session(&env);
        let wanted = StreamConfig { fps: 30, bitrate_kbps: 6500, ..s.on_air.config().clone() };
        assert_eq!(s.command(Command::Configure(wanted.clone())).await, None);
        assert_eq!(s.on_air.config(), &config::reconcile(wanted, &s.inventory));
        assert!(s.transmitter.is_none());
        assert_eq!(s.stream.state(), StreamState::Stopped);
        assert_eq!(config::load(&env.config_path).last.unwrap().fps, 30);
    }

    // The decisions behind these (sound only, video, the followed bitrate) are `on_air`'s tests;
    // here, that the session saves and carries them out.
    #[tokio::test]
    async fn sound_changes_on_the_air_and_video_restarts() {
        let env = env("sound");
        let mut s = session(&env);
        let page = s.on_air.config().clone();
        assert_eq!(s.command(Command::Start).await, None);
        s.on_status(Status::Streaming(Codec::H264));
        let pc = |exclusions: &[&str], microphone| Sound { heard: Heard::Pc, exclusions: exclusions.iter().map(|e| e.to_string()).collect(), microphone, microphone_device: None };
        assert_eq!(*s.transmitter.as_ref().unwrap().sounds.lock().unwrap(), [pc(&["Discord.exe", "Spotify.exe"], page.microphone)], "started with the config's sound");
        let sound = StreamConfig { microphone: !page.microphone, exclusions: vec!["Discord.exe".into()], ..page.clone() };
        assert_eq!(s.command(Command::Configure(sound.clone())).await, None);
        // TestTransmitter takes the sound on the air, as Windows's does; one that can't (the Mac's
        // microphone) is `sound_a_transmitter_cant_change_on_the_air_restarts_it`.
        assert_eq!(s.stream.state(), StreamState::Streaming, "microphone and excluded apps don't restart FFmpeg");
        assert_eq!(s.transmitter.as_ref().unwrap().sounds.lock().unwrap().last(), Some(&pc(&["Discord.exe"], !page.microphone)), "handed the new sound");
        assert_eq!(s.on_air.config(), &config::reconcile(sound, &s.inventory));
        assert_eq!(config::load(&env.config_path).last.unwrap().exclusions, vec!["Discord.exe".to_string()]);
        let fps = if s.on_air.config().fps == 60 { 30 } else { 60 };
        assert_eq!(s.command(Command::Configure(StreamConfig { fps, ..s.on_air.config().clone() })).await, None);
        assert_eq!(s.stream.state(), StreamState::Restarting, "a video change restarts");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_new_microphone_alone_stays_on_the_air() {
        let env = env("mic-device");
        let mut s = session(&env);
        assert_eq!(s.command(Command::Start).await, None);
        s.on_status(Status::Streaming(Codec::H264));
        let chosen = StreamConfig { microphone_device: Some("{0.0.1.00000000}.{usb}".into()), ..s.on_air.config().clone() };
        assert_eq!(s.command(Command::Configure(chosen.clone())).await, None);
        assert_eq!(s.stream.state(), StreamState::Streaming, "a microphone device doesn't restart FFmpeg");
        assert_eq!(s.on_air.config(), &config::reconcile(chosen, &s.inventory));
        assert_eq!(config::load(&env.config_path).last.unwrap().microphone_device.as_deref(), Some("{0.0.1.00000000}.{usb}"));
        assert_eq!(s.transmitter.as_ref().unwrap().sounds.lock().unwrap().last().unwrap().microphone_device.as_deref(), Some("{0.0.1.00000000}.{usb}"), "handed the new device");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_window_source_starts_with_its_app_s_sound_and_back_on_a_monitor_the_pc_s() {
        let env = env("app-sound");
        let mut s = session(&env);
        let page = s.on_air.config().clone();
        let window = Source::Window { id: s.inventory.windows[0].id.clone() };
        s.command(Command::Configure(StreamConfig { source: window.clone(), ..page.clone() })).await;
        assert_eq!(s.command(Command::Start).await, None);
        s.on_status(Status::Streaming(Codec::H264));
        let app = |exclusions: &[&str], microphone| Sound { heard: Heard::App { exes: vec!["notepad.exe".into()] }, exclusions: exclusions.iter().map(|e| e.to_string()).collect(), microphone, microphone_device: None };
        let saved: Vec<&str> = page.exclusions.iter().map(String::as_str).collect();
        let sounds = |s: &App<TestPlatform>| s.transmitter.as_ref().unwrap().sounds.lock().unwrap().clone();
        assert_eq!(sounds(&s), [app(&saved, page.microphone)], "started with the window's app (the Exclusions for the fallback)");

        s.command(Command::Configure(StreamConfig { exclusions: vec!["Discord.exe".into()], ..s.on_air.config().clone() })).await;
        assert_eq!(sounds(&s), [app(&saved, page.microphone)], "the Exclusions hand nothing over");
        assert_eq!(config::load(&env.config_path).last.unwrap().exclusions, vec!["Discord.exe".to_string()], "but are saved");
        s.command(Command::Configure(StreamConfig { microphone: !page.microphone, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming);
        assert_eq!(sounds(&s).last(), Some(&app(&["Discord.exe"], !page.microphone)), "the microphone on the air, the latest Exclusions with it");

        s.command(Command::Configure(StreamConfig { source: Source::Monitor { index: 0 }, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "a Source change Restarts");
        let pc = Sound { heard: Heard::Pc, exclusions: vec!["Discord.exe".into()], microphone: !page.microphone, microphone_device: None };
        assert_eq!(sounds(&s), [pc], "the new transmitter hears the PC minus the Exclusions");

        s.on_status(Status::Streaming(Codec::H264));
        s.command(Command::Configure(StreamConfig { source: window, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "back on the window Restarts too");
        assert_eq!(sounds(&s), [app(&["Discord.exe"], !page.microphone)], "and the new transmitter hears the window's app again");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_bitrate_change_goes_on_the_air_without_a_restart() {
        let env = env("reconfigure");
        let mut s = session(&env);
        s.command(Command::Start).await; // av1_nvenc, in the fixture's "reconfigures" set
        s.on_status(Status::Streaming(Codec::Av1));
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..s.on_air.config().clone() };
        assert_eq!(s.command(Command::Configure(typed)).await, None);
        assert_eq!(s.stream.state(), StreamState::Streaming, "no restart");
        assert_eq!(*s.transmitter.as_ref().unwrap().bitrates.lock().unwrap(), [9000]);
        assert!(matches!(s.state_message(), Outgoing::State(State { config: StreamConfig { bitrate_kbps: 9000, .. }, .. })), "the state carries the new config");
        let stats = || Status::Stats { encoder: "av1_nvenc".into(), stats: Stats { fps: 60.0, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None } };
        assert!(matches!(s.transmitter_status(stats()).await, Outgoing::Stats { bitrate_kbps: Some(7000), .. }), "the start's until FFmpeg took the new one");
        s.transmitter_status(Status::Bitrate(9000)).await;
        assert!(matches!(s.transmitter_status(stats()).await, Outgoing::Stats { bitrate_kbps: Some(9000), .. }));
        let both = StreamConfig { bitrate_kbps: 8000, microphone: !s.on_air.config().microphone, ..s.on_air.config().clone() };
        s.command(Command::Configure(both)).await;
        assert_eq!((s.stream.state(), s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().clone()), (StreamState::Streaming, vec![9000, 8000]), "sound and bitrate together: neither restarts");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_saturated_upload_lowers_the_bitrate_on_the_air_and_auto_lower_off_puts_it_back() {
        let env = env("auto-lower");
        let mut s = session(&env);
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 8000, bitrate_from_table: false, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        let stats = |send_wait| Status::Stats { encoder: "av1_nvenc".into(), stats: Stats { fps: 60.0, dropped: 0, speed: None, sent_kbps: Some(6000), send_wait: Some(send_wait), encoder_use: None, encoder_others: None } };
        s.transmitter_status(stats(0.9)).await;
        assert_eq!(*s.transmitter.as_ref().unwrap().bitrates.lock().unwrap(), [6000]);
        s.transmitter_status(Status::Bitrate(6000)).await;
        assert!(matches!(s.transmitter_status(stats(0.0)).await, Outgoing::Stats { bitrate_kbps: Some(6000), .. }));
        assert_eq!(s.stream.state(), StreamState::Streaming, "no restart");

        s.command(Command::Configure(StreamConfig { lower_bitrate: false, ..s.on_air.config().clone() })).await;
        assert_eq!((s.stream.state(), s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().clone()), (StreamState::Streaming, vec![6000, 8000]), "off: the Ceiling at once");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_bitrate_the_transmitter_cant_take_or_that_failed_restarts() {
        let env = env("reconfigure-refused");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        // As the Mac's transmitter answers.
        s.transmitter.as_ref().unwrap().bitrate_on_air.store(false, Ordering::Relaxed);
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting);

        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 8000, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming, "a new transmitter that can");
        let m = s.transmitter_status(Status::BitrateFailed("no answer in 5 s".into())).await;
        assert!(matches!(m, Outgoing::State(State { state: StreamState::Restarting, .. })), "{m:?}");
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l.contains("no answer in 5 s")), "one line says why");
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 7000, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "the encoder is off the set for the rest of the session");
        assert!(s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().is_empty(), "and never asked again");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn sound_a_transmitter_cant_change_on_the_air_restarts_it() {
        let env = env("sound-refused");
        let mut s = session(&env);
        let page = s.on_air.config().clone(); // 7000 from AV1's table, before the H.264 viewer
        s.handle(audience(&[Codec::H264])).await.unwrap();
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::H264));
        assert_eq!(s.on_air.config().bitrate_kbps, 10000);
        // As the Mac's transmitter answers a microphone change.
        s.transmitter.as_ref().unwrap().audio_on_air.store(false, Ordering::Relaxed);
        let sound = StreamConfig { microphone: !page.microphone, ..page };
        s.command(Command::Configure(sound)).await;
        assert_eq!((s.stream.state(), s.on_air.config().bitrate_kbps), (StreamState::Restarting, 10000), "a new transmitter takes the new sound, still H.264's bitrate");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn configure_with_a_gone_window_is_refused_not_turned_into_a_monitor() {
        let env = env("gone");
        let mut s = session(&env);
        let before = s.on_air.config().clone();
        let gone = StreamConfig { source: Source::Window { id: "0xDEAD".into() }, ..before.clone() };
        assert_eq!(s.command(Command::Configure(gone)).await, None);
        assert_eq!(s.on_air.config(), &before, "config unchanged");
        assert_eq!(s.stream.state(), StreamState::Error);
        assert_eq!(s.stream.message(), Some(SOURCE_GONE));
        assert!(!env.config_path.exists(), "nothing saved");
    }

    #[tokio::test]
    async fn start_on_a_window_closed_since_the_list_is_refused_without_ffmpeg() {
        let env = env("start-gone");
        let mut s = session(&env);
        let notepad = StreamConfig { source: Source::Window { id: "0x000A12F4".into() }, ..s.on_air.config().clone() };
        s.command(Command::Configure(notepad)).await;
        assert_eq!(s.stream.message(), None, "listed when configured");
        // Notepad closes before Start: the app's last list still has it.
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = Some(Inventory { windows: vec![], ..inventory() }));
        s.command(Command::Start).await;
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = None);
        assert!(s.transmitter.is_none(), "no FFmpeg for a window that is gone");
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some(SOURCE_GONE)));
        assert!(s.inventory.windows.is_empty(), "the page gets the new list");
        // Picking a listed source again ends the refusal; Start then goes.
        let monitor = StreamConfig { source: Source::Monitor { index: 0 }, ..s.on_air.config().clone() };
        s.command(Command::Configure(monitor)).await;
        s.command(Command::Start).await;
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Restarting, None));
        assert!(s.transmitter.is_some());
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn ended_message_ends_the_session_with_its_outcome() {
        let env = env("ended");
        let mut s = session(&env);
        assert_eq!(s.handle(Incoming::Ended { reason: "invite_revoked".into() }).await, Err(Outcome::Revoked));
    }

    fn audience(codecs: &[Codec]) -> Incoming {
        Incoming::Audience { codecs: Some(codecs.to_vec()) }
    }

    #[tokio::test]
    async fn an_audience_moves_the_bitrate_the_page_sees_without_saving_it() {
        let env = env("audience-start");
        let mut s = session(&env);
        assert_eq!(s.on_air.config().bitrate_kbps, 7000, "AV1 1080p60 from the table");
        s.handle(audience(&[Codec::H264])).await.unwrap();
        assert!(s.transmitter.is_none(), "stopped: only stored");
        s.command(Command::Start).await;
        assert!(matches!(s.state_message(), Outgoing::State(State { config: StreamConfig { bitrate_kbps: 10000, .. }, .. })), "the page sees H.264's");
        assert_eq!(config::load(&env.config_path).last, None, "not saved");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn an_audience_switch_and_the_wait_up_restart_the_transmitter() {
        let env = env("audience-switch");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        s.handle(audience(&[Codec::H264])).await.unwrap();
        assert_eq!((s.stream.state(), s.on_air.config().bitrate_kbps), (StreamState::Restarting, 10000), "down at once");
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l.ends_with("Viewers changed: switching to H.264")));

        s.on_status(Status::Streaming(Codec::H264));
        s.handle(Incoming::Audience { codecs: None }).await.unwrap();
        assert_eq!(s.stream.state(), StreamState::Streaming, "up waits");
        assert!(s.on_air.upgrade_at().is_some());
        s.upgrade().await;
        assert_eq!((s.stream.state(), s.on_air.upgrade_at(), s.on_air.config().bitrate_kbps), (StreamState::Restarting, None, 7000));
        s.stop_stream().await;
        assert_eq!(s.on_air.upgrade_at(), None);
    }

    #[tokio::test]
    async fn an_auto_codec_switch_starts_the_transmitter_at_the_new_codecs_table_bitrate() {
        let env = env("audience-switch-bitrate");
        let mut s = session(&env);
        assert_eq!((s.on_air.config().codec, s.on_air.config().bitrate_from_table, s.on_air.config().resolution, s.on_air.config().fps), (crate::protocol::CodecChoice::Auto, true, 1080, 60));
        let table = |codec| crate::bitrate::table(1080, 60, codec).unwrap();
        let stats = || Status::Stats { encoder: "test".into(), stats: Stats { fps: 60.0, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None } };
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.transmitter.as_ref().unwrap().bitrate_kbps, table(Codec::Av1));

        s.handle(audience(&[Codec::H264])).await.unwrap();
        // The transmitter reports the bitrate it started at, as the apps' do.
        let started = s.transmitter.as_ref().unwrap().bitrate_kbps;
        assert_eq!(started, table(Codec::H264), "down: FFmpeg starts at H.264's");
        s.transmitter_status(Status::Bitrate(started)).await;
        assert!(matches!(s.transmitter_status(stats()).await, Outgoing::Stats { bitrate_kbps: Some(b), .. } if b == table(Codec::H264)));

        s.on_status(Status::Streaming(Codec::H264));
        s.handle(Incoming::Audience { codecs: None }).await.unwrap();
        s.upgrade().await;
        let started = s.transmitter.as_ref().unwrap().bitrate_kbps;
        assert_eq!(started, table(Codec::Av1), "back up: FFmpeg starts at AV1's");
        s.transmitter_status(Status::Bitrate(started)).await;
        assert!(matches!(s.transmitter_status(stats()).await, Outgoing::Stats { bitrate_kbps: Some(b), .. } if b == table(Codec::Av1)));
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn an_auto_codec_switch_in_direct_keeps_the_same_mediamtx_and_restarts_the_transmitter() {
        let Some(e) = mediamtx_env("direct-audience") else { return };
        let mut s = direct_session(&e).await;
        assert_eq!(s.on_air.config().bitrate_kbps, 7000, "AV1's");
        let rtsp_port = s.direct.as_ref().unwrap().rtsp_port();
        s.on_status(Status::Streaming(Codec::Av1)); // as after the first frames; the switch must put it back
        s.handle(audience(&[Codec::H264])).await.unwrap();
        assert_eq!(s.on_air.config().bitrate_kbps, 10000, "down at once");
        assert_eq!(s.stream.state(), StreamState::Restarting, "the transmitter was started over");
        assert!(s.transmitter.is_some());
        assert_eq!(s.direct.as_ref().expect("Direct kept").rtsp_port(), rtsp_port, "the same MediaMTX, not a new one");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_reconnection_drops_the_pending_switch_up() {
        let env = env("audience-reconnect");
        let mut s = session(&env);
        s.handle(audience(&[Codec::H264])).await.unwrap();
        s.command(Command::Start).await;
        s.handle(Incoming::Audience { codecs: None }).await.unwrap();
        assert!(s.on_air.upgrade_at().is_some(), "armed before the outage");
        s.reconnected();
        assert_eq!(s.on_air.upgrade_at(), None, "an expired timer can't fire before the resent audience");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn errored_an_audience_restarts_nothing() {
        let env = env("audience-stopped");
        let mut s = session(&env);
        s.handle(audience(&[Codec::H264])).await.unwrap();
        s.command(Command::Start).await;
        s.on_status(Status::Error("boom".into()));
        s.handle(Incoming::Audience { codecs: None }).await.unwrap();
        assert_eq!((s.on_air.upgrade_at(), s.stream.state()), (None, StreamState::Error), "errored: nothing restarts");
        assert_eq!(s.on_air.config().bitrate_kbps, 7000, "the next Start's");
        s.stop_stream().await;
    }

    #[test]
    fn statuses_drive_the_state_shown_to_the_page() {
        let env = env("status");
        let mut s = session(&env);
        s.on_status(Status::Restarting);
        assert_eq!(s.stream.state(), StreamState::Restarting);
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!((s.stream.state(), s.stream.codec()), (StreamState::Streaming, Some(Codec::Av1)));
        s.on_status(Status::Warnings(vec!["w".into()]));
        assert_eq!(s.warnings, vec!["w".to_string()]);
        s.on_status(Status::Error("boom".into()));
        assert_eq!((s.stream.state(), s.stream.codec(), s.stream.message()), (StreamState::Error, None, Some("boom")));
        s.on_status(Status::Streaming(Codec::H264));
        assert_eq!(s.stream.message(), None, "streaming again clears the error");
        s.on_status(Status::Stopped);
        assert_eq!((s.stream.state(), s.stream.codec()), (StreamState::Stopped, None));
    }

    #[tokio::test]
    async fn thumbnails_follow_open_hosts_the_state_and_the_source() {
        let env = env("thumbs");
        let mut s = session(&env);
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "no host page open");
        assert_eq!(s.handle(Incoming::Hosts { open: true }).await, Ok(()));
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "stopped, a host page open: the config's source");

        s.command(Command::Start).await;
        assert_eq!(s.thumbnails.source(), None, "Start stops them");
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "restarting: none");
        s.on_status(Status::Streaming(Codec::H264));
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "live: the WHEP preview");

        s.on_status(Status::Error("The captured window or monitor is gone. Pick another source.".into()));
        assert!(s.transmitter.is_some(), "the failed transmitter stays until the next Start");
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "errored: back");
        let window = Source::Window { id: s.inventory.windows[0].id.clone() };
        s.command(Command::Configure(StreamConfig { source: window.clone(), ..s.on_air.config().clone() })).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&window), "errored, another source, no Stop: the new one");

        let windows = std::mem::take(&mut s.inventory.windows);
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "a source gone from the inventory");
        s.inventory.windows = windows;
        s.handle(Incoming::Hosts { open: false }).await.unwrap();
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "every host page hidden or gone");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_refused_configure_pauses_the_thumbnail_until_a_valid_one() {
        let env = env("thumbs-gone");
        let mut s = session(&env);
        s.handle(Incoming::Hosts { open: true }).await.unwrap();
        s.follow_thumbnails().await;
        let before = s.on_air.config().source.clone();
        assert_eq!(s.thumbnails.source(), Some(&before));
        let gone = StreamConfig { source: Source::Window { id: "0xDEAD".into() }, ..s.on_air.config().clone() };
        s.command(Command::Configure(gone)).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "the page filters the previous source out: no capture of it");
        let window = Source::Window { id: s.inventory.windows[0].id.clone() };
        s.command(Command::Configure(StreamConfig { source: window.clone(), ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.message(), None, "the refusal is over");
        assert_eq!(s.stream.state(), StreamState::Stopped);
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&window), "a valid source: the thumbnail is back");
    }

    fn lol_window(id: &str, exe: &str) -> crate::protocol::Window {
        crate::protocol::Window { id: id.into(), title: "League of Legends".into(), exe: exe.into() }
    }

    #[tokio::test]
    async fn a_game_that_starts_reaches_the_inventory_once_and_not_again() {
        use crate::platform::testing::PROGRAMS;
        let env = env("programs");
        let mut s = session(&env);
        s.catalog = watch::channel(Arc::new(Catalog::new(vec![games::Entry { id: "7".into(), name: "Wow".into(), exes: vec!["wow.exe".into()] }]))).1;
        s.hosts_open = true;
        assert!(s.inventory_to_send().is_some(), "the first send");
        s.inventory.windows = vec![lol_window("0x9", "Wow.exe")];
        PROGRAMS.with(|p| *p.borrow_mut() = vec![r"C:\Games\WoW\Wow.exe".into(), r"C:\Windows\notepad.exe".into()]);
        assert!(s.poll_programs().await, "the game is new");
        assert_eq!(s.inventory.games.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Wow"]);
        assert!(s.inventory_to_send().is_some());
        assert!(!s.poll_programs().await, "the same games");
        assert!(s.inventory_to_send().is_none());
        PROGRAMS.with(|p| p.borrow_mut().clear());
        assert!(s.poll_programs().await, "the game closed");
    }

    fn on_air(s: &App<'_, TestPlatform>) -> Option<Source> {
        s.transmitter.as_ref().map(|t| t.source.clone())
    }

    #[tokio::test]
    async fn a_detected_game_on_air_stays_listed_while_it_waits_for_its_window() {
        let env = env("detected-wait");
        let mut s = session(&env);
        let wow = Game { id: "7".into(), name: "Wow".into(), exes: vec!["wow.exe".into()] };
        s.detected = vec![wow.clone()];
        s.programs = vec!["wow.exe".into()];
        s.inventory = with_games_from(Inventory { windows: vec![lol_window("0x9", "Wow.exe")], ..s.inventory.clone() }, &s.programs, &s.detected);
        let source = Source::Game { id: "7".into() };
        s.command(Command::Configure(StreamConfig { source: source.clone(), ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert!(s.stream.game_lost().is_some(), "waiting for the next window");
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = Some(Inventory { windows: vec![], ..s.inventory.clone() }));
        s.refresh_inventory().await;
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = None);
        assert_eq!(s.inventory.games, vec![wow]);
        assert_eq!(games::exes("7", &s.inventory), Some(vec!["wow.exe".to_string()]));
        let again = StreamConfig { source, ..s.on_air.config().clone() };
        assert!(!matches!(s.stream.configure(&again, &s.inventory, true), stream::Configure::Refused));
    }

    #[tokio::test]
    async fn a_game_source_keeps_the_game_s_sound_as_it_follows_its_windows() {
        let env = env("game-sound");
        let mut s = session(&env);
        s.inventory = with_games(Inventory { windows: vec![lol_window("0x1", "LeagueClientUx.exe")], ..s.inventory.clone() });
        let page = StreamConfig { source: Source::Game { id: "lol".into() }, ..s.on_air.config().clone() };
        s.command(Command::Configure(page.clone())).await;
        s.command(Command::Start).await;
        let sound = Sound { heard: Heard::App { exes: vec!["League of Legends.exe".into(), "LeagueClientUx.exe".into(), "LeagueClient.exe".into()] }, exclusions: page.exclusions.clone(), microphone: page.microphone, microphone_device: page.microphone_device.clone() };
        assert_eq!(s.transmitter.as_ref().unwrap().sounds.lock().unwrap().as_slice(), std::slice::from_ref(&sound), "started on the client with the client's and the match's sound");
        s.inventory.windows.push(lol_window("0x2", "League of Legends.exe"));
        s.game_step(Instant::now()).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x2".into() }), "the match opened");
        assert_eq!(*s.transmitter.as_ref().unwrap().sounds.lock().unwrap(), [sound], "the new transmitter hears the same");
    }

    #[tokio::test]
    async fn a_game_source_follows_the_client_and_the_match() {
        let env = env("game-follow");
        let mut s = session(&env);
        let client = lol_window("0x1", "LeagueClientUx.exe");
        let game = lol_window("0x2", "League of Legends.exe");
        s.inventory = with_games(Inventory { windows: vec![client.clone()], ..s.inventory.clone() });
        assert_eq!(s.inventory.games.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["lol"]);
        let lol = Source::Game { id: "lol".into() };
        s.command(Command::Configure(StreamConfig { source: lol.clone(), ..s.on_air.config().clone() })).await;
        assert_eq!(s.on_air.config().source, lol);
        s.command(Command::Start).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }), "the client, before the match");
        let t0 = Instant::now();
        s.game_step(t0).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }), "nothing changed: no restart");
        s.inventory.windows.push(game.clone());
        s.game_step(t0).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x2".into() }), "the match opened");
        // The match ends: FFmpeg says its window is gone before the next look at the windows.
        s.inventory.windows.retain(|w| w.id != "0x2");
        s.on_status(Status::Streaming(Codec::H264));
        let reply = s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }), "back to the client");
        assert_eq!(s.stream.message(), None, "not an error");
        let Outgoing::State(state) = reply else { panic!("a state") };
        assert_eq!(state.config.source, lol, "the page keeps showing the game");
    }

    #[tokio::test]
    async fn a_game_with_no_window_waits_before_it_ends_the_stream() {
        let env = env("game-wait");
        let mut s = session(&env);
        s.inventory = with_games(Inventory { windows: vec![lol_window("0x2", "League of Legends.exe")], ..s.inventory.clone() });
        let lol = Source::Game { id: "lol".into() };
        s.command(Command::Configure(StreamConfig { source: lol.clone(), ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.inventory.windows.clear();
        s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "waiting for the client");
        let t0 = s.stream.game_lost().expect("waiting since the match closed");
        s.game_step(t0 + GAME_WAIT - Duration::from_secs(1)).await;
        assert_eq!(s.stream.state(), StreamState::Restarting);
        s.inventory.windows.push(lol_window("0x1", "LeagueClientUx.exe"));
        s.game_step(t0 + GAME_WAIT - Duration::from_millis(500)).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }), "the client came back in time");
        assert_eq!(s.stream.game_lost(), None);
        s.inventory.windows.clear();
        let t1 = Instant::now();
        s.game_step(t1).await;
        s.game_step(t1 + GAME_WAIT).await;
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some(CAPTURE_GONE)), "none for 30 s: the error of a closed window");
        assert!(!s.follows_game());
    }

    /// On air with the match open, then the match's capture ended with no window to go to.
    async fn waiting_for_the_client<'a>(env: &'a Env) -> App<'a, TestPlatform> {
        let mut s = session(env);
        s.inventory = with_games(Inventory { windows: vec![lol_window("0x2", "League of Legends.exe")], ..s.inventory.clone() });
        s.command(Command::Configure(StreamConfig { source: Source::Game { id: "lol".into() }, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.inventory.windows.clear();
        s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert_eq!((s.stream.state(), s.transmitter.is_none()), (StreamState::Restarting, true));
        s
    }

    #[tokio::test]
    async fn a_restart_while_waiting_for_the_game_keeps_waiting() {
        let env = env("game-wait-restart");
        let mut s = waiting_for_the_client(&env).await;
        let since = s.stream.game_lost();
        // A viewer joins between matches: on_air Restarts for the audience.
        s.act(Action::Restart).await;
        assert_eq!((s.stream.state(), s.stream.message(), s.stream.game_lost()), (StreamState::Restarting, None, since), "still waiting, same clock");
        // A bitrate edit on the page: the config is taken, though no window is open.
        let edit = StreamConfig { bitrate_kbps: 6000, bitrate_from_table: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(edit)).await;
        assert_eq!((s.on_air.config().bitrate_kbps, s.stream.message()), (6000, None));
        s.command(Command::Start).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "Start while waiting waits too");
        s.inventory.windows.push(lol_window("0x1", "LeagueClientUx.exe"));
        s.game_step(Instant::now()).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }));
    }

    #[tokio::test]
    async fn a_match_window_still_listed_after_its_capture_ended_is_skipped() {
        let env = env("game-ended");
        let mut s = session(&env);
        let game = lol_window("0x2", "League of Legends.exe");
        s.inventory = with_games(Inventory { windows: vec![game.clone()], ..s.inventory.clone() });
        s.command(Command::Configure(StreamConfig { source: Source::Game { id: "lol".into() }, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        // FFmpeg says the match is gone while the list still has it: no restart on it in a loop.
        s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert_eq!((s.stream.state(), s.transmitter.is_none()), (StreamState::Restarting, true), "waiting, not back on 0x2");
        s.inventory.windows.push(lol_window("0x1", "LeagueClientUx.exe"));
        s.game_step(Instant::now()).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x1".into() }), "the client, past the ended match");
        s.inventory.windows.retain(|w| w.id != "0x2");
        s.game_step(Instant::now()).await;
        assert_eq!(s.stream.ended(), None, "forgotten once it left the list");
        s.inventory.windows.push(lol_window("0x3", "League of Legends.exe"));
        s.game_step(Instant::now()).await;
        assert_eq!(on_air(&s), Some(Source::Window { id: "0x3".into() }), "the next match");
    }

    #[tokio::test]
    async fn a_start_with_the_game_closed_is_the_closed_window_error() {
        let env = env("game-closed-start");
        let mut s = session(&env);
        s.command(Command::Configure(StreamConfig { source: Source::Game { id: "lol".into() }, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.message(), None, "a known game is taken while closed");
        s.command(Command::Start).await;
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some(CAPTURE_GONE)));
    }

    #[tokio::test]
    async fn a_closed_window_is_still_an_error_for_other_sources() {
        let env = env("game-other");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.transmitter_status(Status::Error(CAPTURE_GONE.into())).await;
        assert_eq!(s.stream.state(), StreamState::Error);
    }

    #[tokio::test]
    async fn a_game_preview_captures_its_window_and_shows_as_the_game() {
        let env = env("game-thumbs");
        let mut s = session(&env);
        s.inventory = with_games(Inventory { windows: vec![lol_window("0x1", "LeagueClientUx.exe")], ..s.inventory.clone() });
        let lol = Source::Game { id: "lol".into() };
        s.command(Command::Configure(StreamConfig { source: lol.clone(), ..s.on_air.config().clone() })).await;
        s.handle(Incoming::Hosts { open: true }).await.unwrap();
        s.follow_thumbnails().await;
        let window = Source::Window { id: "0x1".into() };
        assert_eq!(s.thumbnails.source(), Some(&window));
        s.thumbnails.slot.send_replace(Some(Still { source: window, jpeg: Some(Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9])), at: 1 }));
        let Some(Outgoing::Thumbnail { source, .. }) = s.forward_still() else { panic!("a thumbnail for the page") };
        assert_eq!(source, lol);
    }

    #[test]
    fn a_saved_game_stays_chosen_while_it_is_closed() {
        let inv = inventory();
        let c = StreamConfig { source: Source::Game { id: "lol".into() }, ..config::default_config(&config::approved(&inv), &[]) };
        assert_eq!(config::reconcile(c.clone(), &inv).source, c.source);
        let unknown = StreamConfig { source: Source::Game { id: "other".into() }, ..c };
        assert_eq!(config::reconcile(unknown, &inv).source, Source::Monitor { index: 0 });
    }

    #[tokio::test]
    async fn a_dropped_connection_stops_the_thumbnails() {
        let env = env("thumbs-drop");
        let mut s = session(&env);
        s.handle(Incoming::Hosts { open: true }).await.unwrap();
        s.follow_thumbnails().await;
        assert!(s.thumbnails.source().is_some());
        s.control_dropped().await;
        assert!(!s.hosts_open, "no host to show one to until the server says so again");
        assert_eq!(s.thumbnails.source(), None, "nothing captures while offline");
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None);
    }

    #[tokio::test]
    async fn the_preview_follows_the_window_on_and_off_air() {
        let env = env("preview");
        let mut s = session(&env);
        s.command(Command::Visible(true)).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "off air, the window shown");
        s.command(Command::Start).await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "Start keeps it: the preview runs on air (spec 5.4)");
        s.on_status(Status::Streaming(Codec::H264));
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "live");
        s.command(Command::Visible(false)).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "minimized: no capture");
        s.command(Command::Visible(true)).await;
        s.control_dropped().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "a dropped socket doesn't stop the window's preview");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn every_still_reaches_the_window_and_an_open_page_gets_it_off_air() {
        let env = env("stills");
        let (mut s, mut events) = session_with_events(&env);
        let still = Still { source: s.on_air.config().source.clone(), jpeg: Some(Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9])), at: 0 };
        s.thumbnails.slot.send_replace(Some(still.clone()));
        assert_eq!(s.forward_still(), None, "no host page open");
        assert_eq!(events.try_recv(), Ok(control::Event::Thumbnail(still.clone())));
        s.hosts_open = true;
        s.thumbnails.slot.send_replace(Some(still.clone()));
        assert!(matches!(s.forward_still(), Some(Outgoing::Thumbnail { jpeg: Some(_), .. })), "an open page, off air");
        s.on_status(Status::Streaming(Codec::H264));
        s.thumbnails.slot.send_replace(Some(still.clone()));
        assert_eq!(s.forward_still(), None, "live: the page has its WHEP preview");
        assert!(matches!(events.try_recv(), Ok(control::Event::Thumbnail(_))));
        assert!(matches!(events.try_recv(), Ok(control::Event::Thumbnail(_))), "the window gets every one");
    }

    #[test]
    fn stats_reach_the_window_offline_and_online() {
        let env = env("stats-events");
        let (mut s, mut events) = session_with_events(&env);
        let sample = Stats { fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps: Some(9800), send_wait: Some(0.0), encoder_use: Some(92.0), encoder_others: Some(35.0) };
        let stats = Status::Stats { encoder: "av1_nvenc".into(), stats: sample };
        let event = control::Event::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps: Some(9800), send_wait: Some(0.0), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: None };
        s.on_status(stats.clone());
        assert_eq!(events.try_recv(), Ok(event.clone()), "offline, every field");
        assert!(matches!(s.outgoing_for(stats), Outgoing::Stats { speed: Some(_), .. }), "connected: still to the server, for the page and its journal");
        assert_eq!(events.try_recv(), Ok(event), "and to the window");
    }

    #[tokio::test]
    async fn ended_tells_the_window_its_reason() {
        let env = env("ended-event");
        let (mut s, mut events) = session_with_events(&env);
        assert_eq!(s.handle(Incoming::Ended { reason: "ended_by_admin".into() }).await, Err(Outcome::NewSession));
        assert_eq!(events.try_recv(), Ok(control::Event::Ended { reason: "ended_by_admin".into() }));
    }

    /// The next `Online` event's value, within 5 s (the backoff after a drop is 1 s).
    async fn next_online(events: &mut mpsc::UnboundedReceiver<control::Event>) -> bool {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("an online event in time") {
                Some(control::Event::Online { online }) => return online,
                Some(_) => continue,
                None => panic!("the events channel closed"),
            }
        }
    }

    #[tokio::test]
    async fn the_window_hears_the_socket_go_down_and_up() {
        let (listener, env) = fake_server("online").await;
        let (control, _commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            assert!(!next_online(&mut events).await, "not connected yet");
            // `accept` only reads the hello: the connect attempt ends with the hello_ok `welcome` sends.
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            assert!(next_online(&mut events).await, "connected");
            drop(ws);
            assert!(!next_online(&mut events).await, "the socket dropped");
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            assert!(next_online(&mut events).await, "back");
            shutdown_tx.send(()).unwrap();
            while next_json(&mut ws).await["type"] != "end" {}
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[test]
    fn hosts_whep_and_the_host_feeds_get_no_state_reply() {
        assert!(is_quiet(&Incoming::Hosts { open: true }));
        assert!(is_quiet(&Incoming::WhepDelete { session: "s".into() }));
        for name in ["count-host", "viewers", "announce_state"] {
            assert!(is_quiet(&serde_json::from_str(&fixture(name)).unwrap()), "{name}");
        }
        assert!(!is_quiet(&Incoming::Start));
        assert!(!is_quiet(&Incoming::RefreshInventory));
    }

    #[tokio::test]
    async fn the_host_pages_messages_reach_the_same_handlers() {
        let env = env("socket-commands");
        let mut s = session(&env);
        let fps = if s.on_air.config().fps == 60 { 30 } else { 60 };
        assert_eq!(s.handle(Incoming::Configure { config: StreamConfig { fps, ..s.on_air.config().clone() } }).await, Ok(()));
        assert_eq!(config::load(&env.config_path).last.unwrap().fps, fps, "saved, as the window's Configure is");
        s.handle(Incoming::Start).await.unwrap();
        assert_eq!((s.stream.state(), s.transmitter.is_some()), (StreamState::Restarting, true));
        let _ = s.inventory_to_send();
        let (inventory, state) = (s.inventory.clone(), s.stream.state());
        s.handle(Incoming::RefreshInventory).await.unwrap();
        assert_eq!((&s.inventory, s.stream.state()), (&inventory, state), "re-read through the platform, which finds the same windows");
        assert_eq!(s.inventory_to_send(), None, "an unchanged refresh isn't resent, as for the window's command");
        s.handle(Incoming::Stop).await.unwrap();
        assert_eq!((s.stream.state(), s.transmitter.is_none()), (StreamState::Stopped, true));
    }

    #[tokio::test]
    async fn announce_and_discord_channel_are_for_the_socket_only() {
        let env = env("relay");
        let mut s = session(&env);
        let before = s.state_message();
        assert_eq!(s.command(Command::Announce { mode: AnnounceMode::Off, remembered: false }).await, Some(Outgoing::Announce { mode: AnnounceMode::Off, remembered: false }));
        let channel = Command::DiscordChannel { guild: "345678901234567890".into(), channel: None };
        assert_eq!(s.command(channel).await, Some(Outgoing::DiscordChannel { guild: "345678901234567890".into(), channel: None }));
        assert_eq!(s.state_message(), before, "the session itself doesn't change");
        assert_eq!(s.command(Command::DiscordUnlink).await, Some(Outgoing::DiscordLink { username: None }));
        assert_eq!(config::load(&env.config_path).announce, Some(AnnounceMode::Off), "a host's own choice is remembered");
        s.command(Command::Announce { mode: AnnounceMode::Chat, remembered: true }).await;
        assert_eq!(config::load(&env.config_path).announce, Some(AnnounceMode::Off), "a remembered one coming back changes nothing");
    }

    /// One HTTP exchange on `listener`: answers `status` with a JSON `body`, returns the request's body.
    async fn answer_once(listener: TcpListener, status: &'static str, body: String) -> String {
        let (mut tcp, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("a request in time").unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        let body_at = loop {
            let n = tcp.read(&mut buf).await.unwrap();
            assert!(n > 0, "the request ended early");
            request.extend_from_slice(&buf[..n]);
            let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
            let length: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
            if request.len() >= end + 4 + length {
                break end + 4;
            }
        };
        let answer = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        tcp.write_all(answer.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request[body_at..]).into_owned()
    }

    #[tokio::test]
    async fn discord_login_opens_only_this_servers_start_link() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        // `{base}` and `{host}` are this test's server; each refused link differs from it in one part of its origin or in the path.
        let cases = [
            ("login-ok", "{base}/discord/start?t=abc", true),
            ("login-elsewhere", "https://elsewhere.example/discord/start?t=abc", false),
            ("login-wrong-path", "{base}/elsewhere?t=abc", false),
            ("login-other-port", "http://127.0.0.1:1/discord/start?t=abc", false),
            ("login-other-scheme", "https://{host}/discord/start?t=abc", false),
        ];
        for (name, link, opened) in cases {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap().to_string();
            let base = format!("http://{host}");
            let url = link.replace("{base}", &base).replace("{host}", &host);
            let server = tokio::spawn(answer_once(listener, "200 OK", serde_json::json!({ "url": url }).to_string()));
            let mut e = env(name);
            e.base = base;
            let (s, mut events) = session_with_events(&e);
            s.discord_login();
            let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("the login's event").unwrap();
            assert_eq!(event, control::Event::DiscordLogin { ok: opened }, "{name}");
            let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
            assert_eq!(body, serde_json::json!({ "id": "abcdefghij", "key": "t" }), "the publishToken is the key");
            let shown = TEST_UI.lines.lock().unwrap().iter().any(|l| *l == format!("open: {url}"));
            assert_eq!(shown, opened, "{name}: only this server's /discord/start opens");
        }
    }

    #[tokio::test]
    async fn a_refused_discord_login_opens_nothing() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut e = env("login-refused");
        e.base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(answer_once(listener, "404 Not Found", "{}".into()));
        let (s, mut events) = session_with_events(&e);
        s.discord_login();
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv()).await.expect("the login's event").unwrap();
        assert_eq!(event, control::Event::DiscordLogin { ok: false });
        server.await.unwrap();
    }

    #[tokio::test]
    async fn each_connection_sends_the_remembered_announce_and_a_choice_is_remembered() {
        let (listener, env) = fake_server("remembered").await;
        let (control, commands, _events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            commands.send(Command::Announce { mode: AnnounceMode::Off, remembered: false }).unwrap();
            let host_choice = serde_json::json!({ "type": "announce", "mode": "off", "remembered": false });
            assert_eq!(next_json(&mut ws).await, host_choice, "nothing saved yet: no remembered announce came before it");
            assert_eq!(config::load(&env.config_path).announce, Some(AnnounceMode::Off), "the host's choice is saved");
            // A real reconnection: session::connect takes its hello_ok, the connected loop never sees it.
            drop(ws);
            let mut ws = accept(&listener).await;
            welcome(&mut ws).await;
            assert_eq!(next_json(&mut ws).await, serde_json::json!({ "type": "announce", "mode": "off", "remembered": true }));
            shutdown_tx.send(()).unwrap();
            while next_json(&mut ws).await["type"] != "end" {}
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }

    #[tokio::test]
    async fn host_feeds_become_events_and_change_nothing_else() {
        let env = env("feeds");
        let (mut s, mut events) = session_with_events(&env);
        let shown = s.shown.clone();
        for name in ["count-host", "viewers", "announce_state"] {
            s.handle(serde_json::from_str(&fixture(name)).unwrap()).await.unwrap();
        }
        assert!(matches!(events.try_recv(), Ok(control::Event::Count(c)) if c.watching == 3));
        assert!(matches!(events.try_recv(), Ok(control::Event::Viewers { viewers }) if viewers.len() == 3));
        assert!(matches!(events.try_recv(), Ok(control::Event::AnnounceState(a)) if a.configured));
        assert_eq!((s.stream.state(), s.shown.clone()), (StreamState::Stopped, shown));
    }

    #[tokio::test]
    async fn publish_tells_only_what_changed() {
        let env = env("publish");
        let (mut s, mut events) = session_with_events(&env);
        s.publish();
        assert!(matches!(events.try_recv(), Ok(control::Event::Inventory(_))));
        assert!(matches!(events.try_recv(), Ok(control::Event::State(State { state: StreamState::Stopped, .. }))));
        assert_eq!(events.try_recv(), Ok(control::Event::Online { online: false }), "offline until a connection");
        s.publish();
        assert!(events.try_recv().is_err(), "nothing changed, nothing told");
        let fps = if s.on_air.config().fps == 60 { 30 } else { 60 };
        s.command(Command::Configure(StreamConfig { fps, ..s.on_air.config().clone() })).await;
        s.publish();
        assert!(matches!(events.try_recv(), Ok(control::Event::State(State { config: StreamConfig { fps: f, .. }, .. })) if f == fps), "a config change is a new state");
        assert!(events.try_recv().is_err(), "the inventory didn't change");
        s.inventory.windows.clear();
        s.publish();
        assert!(matches!(events.try_recv(), Ok(control::Event::Inventory(i)) if i.windows.is_empty()));
    }

    #[tokio::test]
    async fn the_inventory_goes_out_only_when_this_connection_hasnt_had_it() {
        let env = env("inventory-sent");
        let mut s = session(&env);
        assert!(matches!(s.inventory_to_send(), Some(Outgoing::Inventory(_))), "a new connection gets it");
        assert_eq!(s.inventory_to_send(), None);
        s.command(Command::RefreshInventory).await; // the test platform finds the same windows and apps
        assert_eq!(s.inventory_to_send(), None, "an unchanged refresh sends nothing (spec 4.3)");
        s.inventory.windows.clear();
        assert!(matches!(s.inventory_to_send(), Some(Outgoing::Inventory(i)) if i.windows.is_empty()));
        s.reconnected();
        assert!(s.inventory_to_send().is_some(), "always on a reconnection");
    }

    #[tokio::test]
    async fn a_configure_the_server_never_checked_is_reconciled() {
        // A stdin configure never passes live-control's configProblem: the session's reconcile keeps
        // FFmpeg's inputs valid, as for a saved config.
        let env = env("configure-unchecked");
        let mut s = session(&env);
        let odd = StreamConfig { resolution: 900, fps: 144, bitrate_kbps: 50_000, bitrate_from_table: false, ..s.on_air.config().clone() };
        assert_eq!(s.command(Command::Configure(odd)).await, None);
        assert_eq!((s.on_air.config().resolution, s.on_air.config().fps, s.on_air.config().bitrate_from_table), (1080, 60, true));
        assert_eq!(s.on_air.config().bitrate_kbps, crate::bitrate::table(1080, 60, Codec::Av1).unwrap(), "back to the table, of the codec Auto picks");
    }

    #[tokio::test]
    async fn the_connected_loop_takes_commands_and_host_feeds() {
        let (listener, env) = fake_server("loop").await;
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut ws = accept(&listener).await;
            assert_eq!(welcome(&mut ws).await["state"], "stopped");
            commands.send(Command::RefreshInventory).unwrap();
            assert_eq!(next_json(&mut ws).await["type"], "state", "the same inventory isn't sent again");
            commands.send(Command::Announce { mode: AnnounceMode::Chat, remembered: false }).unwrap();
            assert_eq!(next_json(&mut ws).await, serde_json::json!({ "type": "announce", "mode": "chat", "remembered": false }));
            commands.send(Command::DiscordChannel { guild: "345678901234567890".into(), channel: None }).unwrap();
            assert_eq!(next_json(&mut ws).await, serde_json::json!({ "type": "discord_channel", "guild": "345678901234567890", "channel": null }));
            for name in ["count-host", "viewers", "announce_state"] {
                say(&mut ws, &fixture(name)).await;
            }
            let mut feeds = Vec::new();
            while feeds.len() < 3 {
                match tokio::time::timeout(Duration::from_secs(2), events.recv()).await.expect("the feed events in time").unwrap() {
                    control::Event::Count(c) => feeds.push(format!("count {}", c.watching)),
                    control::Event::Viewers { viewers } => feeds.push(format!("viewers {}", viewers.len())),
                    control::Event::AnnounceState(a) => feeds.push(format!("announce_state {:?}", a.mode)),
                    _ => {}
                }
            }
            assert_eq!(feeds, ["count 3", "viewers 3", "announce_state Chat"]);
            assert!(tokio::time::timeout(Duration::from_millis(300), ws.next()).await.is_err(), "host feeds get no state reply");
            shutdown_tx.send(()).unwrap();
            assert_eq!(next_json(&mut ws).await["type"], "end");
        };
        let (outcome, ()) = tokio::join!(session_loop(&env, control, &mut shutdown), script);
        assert_eq!(outcome, Outcome::Quit);
    }
}
