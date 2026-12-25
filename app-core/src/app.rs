//! Session loop (spec 4): commands from the Host page's control socket (`local`) or the headless
//! stdin (spec 2026-10-10-app-host-window 4.3), the Stream they drive and the events they tell.
//! Generic over the OS: everything OS-side comes through `P: Platform` (shared-core spec 4).
use crate::config;
use crate::control::{self, Command, Control};
use crate::hotkey;
use crate::on_air::{Action, OnAir};
use crate::platform::{Platform, Slot, Thumbnails, Transmitter};
use crate::preview::Still;
use crate::replay::{self, ClipSource, FfmpegRemux, Folder, Replay};
use crate::protocol::{HostCount, Inventory, Source, State, StreamConfig, StreamState, Viewer};
use crate::causes::Causes;
use crate::reports::Reports;
use crate::room::{self, Declared};
use crate::stream::{Configure, Stream};
use crate::transmitter::policy::Stats;
use crate::transmitter::{Outputs, Publish, ReplayOutput, Settings, Status};
use crate::chime::Tone;
use crate::ui_text::{codec_label, status_text};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub struct Env {
    pub ffmpeg: PathBuf,
    pub config_path: PathBuf,
    /// The media hub's UDP ports on loopback (`media::Ingest::ports`): where a Stream's FFmpeg sends
    /// its RTP.
    pub ingest: Publish,
    /// Where Clips go by default, created on the first save: `Videos/Live6ix`. `clips_dir` in
    /// `config.json` replaces it (issue #51).
    pub clips_dir: PathBuf,
}

/// A folder as the headless stdout prints it; `None` past `replay::MAX_FOLDER`, the app's own guard.
fn folder_text(dir: &Path) -> Option<String> {
    let text = dir.to_string_lossy().into_owned();
    (!text.is_empty() && text.encode_utf16().count() <= replay::MAX_FOLDER).then_some(text)
}

fn tell_replay_result<P: Platform>(events: &mpsc::UnboundedSender<control::Event>, ok: bool, message: String) {
    P::play_tone(if ok { Tone::Saved } else { Tone::Failed });
    P::ui().warn(&message);
    let _ = events.send(control::Event::ReplayResult { ok, message });
}

/// A picked Clips folder whose path can't be shown.
pub const PATH_TOO_LONG: &str = "Failed: that folder's path is too long";
/// A picked Clips folder `config.json` couldn't keep.
pub const KEEP_FAILED: &str = "Failed: couldn't keep that folder";

/// The picker's answer, in `config.json`: the path for the headless stdout, or the line saying why it wasn't kept.
fn keep_clips_folder(config_path: &Path, picked: &Path) -> Result<String, String> {
    let path = folder_text(picked).ok_or(PATH_TOO_LONG)?;
    config::update(config_path, |c| c.clips_dir = Some(picked.to_path_buf())).map_err(|_| KEEP_FAILED)?;
    Ok(path)
}

/// Stops of the media hub within `MEDIA_EXIT_WINDOW` that end a Stream in an error instead of starting it
/// over (each restart makes a new transmitter, so its own restart limit never trips).
const MEDIA_EXITS: usize = 3;
const MEDIA_EXIT_WINDOW: Duration = Duration::from_secs(60);

/// Records a stop of the media hub at `now`; true when it is the `MEDIA_EXITS`th within the window.
fn too_many_stops(stops: &mut Vec<Instant>, now: Instant) -> bool {
    stops.retain(|t| now.duration_since(*t) < MEDIA_EXIT_WINDOW);
    stops.push(now);
    stops.len() >= MEDIA_EXITS
}

struct App<'a, P: Platform> {
    env: &'a Env,
    job: Arc<P::Job>,
    /// Recent stops of the media hub (`too_many_stops`).
    media_stops: Vec<Instant>,
    inventory: Inventory,
    /// The config and what goes on air with it: the decisions this loop carries out.
    on_air: OnAir,
    /// The state everyone sees and its message (`stream`).
    stream: Stream,
    /// The status line `ui` showed last; `report` sends a new one only when it differs.
    shown: String,
    warnings: Vec<String>,
    transmitter: Option<P::Transmitter>,
    status_tx: mpsc::UnboundedSender<Status>,
    status_rx: mpsc::UnboundedReceiver<Status>,
    /// The preview's capture (spec 2026-10-09-host-thumbnail 5) and the slot it fills.
    thumbnails: P::Thumbnails,
    thumbs_rx: Slot,
    /// The window shows (spec 2026-10-10-app-host-window 5.4): its preview runs, on air too.
    visible: bool,
    /// To the window or the headless stdout (spec 2026-10-10-app-host-window 4.3).
    events: mpsc::UnboundedSender<control::Event>,
    /// What `publish` last told `events`.
    published_inventory: Option<Inventory>,
    published_state: Option<State>,
    /// Every Viewer socket's last `capabilities` (`Command::Room`, issue #27).
    room: Vec<Declared>,
    published_room: Option<(HostCount, Vec<Viewer>)>,
    /// The watching Viewers' last stats reports (`Command::Report`, issue #29): Auto-lower's signal.
    reports: Reports,
    /// Their last minute, with the transmitter's samples: the Freeze cause (issue #28).
    causes: Causes,
    /// The Replay buffer. Holds nothing unless the config's `replay` is on; a Restart keeps it.
    replay: Replay,
    /// The native picker is open.
    picking: Arc<AtomicBool>,
    /// The combination this loop asked the OS for (`follow_hotkey`), what it got, and its presses.
    hotkey_wanted: Option<String>,
    hotkey: Option<P::Hotkey>,
    hotkey_tx: mpsc::UnboundedSender<()>,
    hotkey_rx: mpsc::UnboundedReceiver<()>,
}

/// What a stretch's Clip is named after: the owning app of a window.
fn clip_source(source: &Source, inventory: &Inventory) -> ClipSource {
    match source {
        Source::Monitor { .. } => ClipSource::Monitor,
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
            // The page takes at most 20 warnings of 300 characters.
            warnings: self.warnings.iter().take(20).map(|w| w.chars().take(300).collect()).collect(),
            config: self.on_air.config().clone(),
        }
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
        let on_air = self.stream.codec().filter(|_| self.reported_state() == StreamState::Streaming);
        let made = crate::bitrate::codecs_in_use(&self.inventory, self.on_air.config().encode_on);
        let mut count = room::host_count(&self.room, &config::approved(&self.inventory), &made, on_air);
        let mut viewers = room::viewers(&self.room);
        // The Freeze cause of each Viewer and the Broadcaster's side (issue #28).
        self.follow_air();
        let (fps, now) = (self.on_air.config().fps, Instant::now());
        for viewer in &mut viewers {
            if let Some(frozen) = self.causes.frozen(&viewer.id, fps, now) {
                (viewer.freezes, viewer.freeze_ms, viewer.cause) = (Some(frozen.freezes), Some(frozen.freeze_ms), frozen.cause);
            }
        }
        count.upstream = self.causes.upstream(fps, now);
        if self.published_room.as_ref() != Some(&(count.clone(), viewers.clone())) {
            self.published_room = Some((count.clone(), viewers.clone()));
            let _ = self.events.send(control::Event::Count(count));
            let _ = self.events.send(control::Event::Viewers { viewers });
        }
    }

    /// Tells the Freeze cause what is on air: the config and the codec (a change Restarts).
    fn follow_air(&mut self) {
        let key = serde_json::to_string(&(self.on_air.config(), self.stream.codec())).expect("the config serializes");
        self.causes.air(&key);
    }

    /// Stops the current transmitter and drops what it queued on its way out (its final
    /// `Stopped` would otherwise land after the next transmitter's `Restarting`).
    async fn stop_transmitter(&mut self) {
        if let Some(t) = self.transmitter.take() {
            t.stop().await;
            while self.status_rx.try_recv().is_ok() {}
        }
    }

    fn running(&self) -> bool {
        self.transmitter.is_some() && !self.stream.off_air()
    }

    /// What the still capture follows now (spec 2026-10-10-app-host-window 5.4): the config's source
    /// while the window shows, on and off air. Not while a Configure for a gone source is refused:
    /// the config still names the previous source, which the form no longer shows.
    fn thumbnail_source(&self) -> Option<Source> {
        if !self.visible || self.stream.refused() {
            return None;
        }
        self.stream.capture(&self.on_air.config().source, &self.inventory)
    }

    async fn follow_thumbnails(&mut self) {
        let wanted = self.thumbnail_source();
        self.thumbnails.want(wanted).await;
    }

    /// The capture's latest still, to the window.
    fn forward_still(&mut self) {
        let still: Option<Still> = self.thumbs_rx.borrow_and_update().clone();
        if let Some(still) = still {
            let _ = self.events.send(control::Event::Thumbnail(still));
        }
    }

    /// Carries out what `on_air` decided; true when it started the stream over.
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

    /// The platform's lists again; this App still takes the page's `quit`.
    async fn refresh_inventory(&mut self) {
        let quit = self.inventory.quit;
        self.inventory = Inventory { quit, ..P::refresh_inventory(&self.inventory).await };
    }

    async fn start_stream(&mut self) {
        self.stop_transmitter().await;
        let mut config = self.on_air.config().clone();
        // FFmpeg sends the Stream to the media hub's ports; Replay only sends it nowhere.
        let outputs = Outputs::of(&config);
        let publish = outputs.stream.then_some(self.env.ingest);
        let encoder = self.on_air.start(&self.inventory);
        // `start` follows the table for the codec it picked (an Auto switch): FFmpeg gets that bitrate.
        config.bitrate_kbps = self.on_air.config().bitrate_kbps;
        let settings = Arc::new(Settings {
            ffmpeg: self.env.ffmpeg.clone(),
            stream: publish,
            process_loopback: self.inventory.process_loopback,
            replay: outputs.replay.then(|| ReplayOutput { buffer: self.replay.clone(), source: clip_source(&config.source, &self.inventory) }),
        });
        let sound = self.on_air.sound(&self.inventory);
        self.transmitter = Some(<P::Transmitter as Transmitter<P>>::start(settings, self.job.clone(), config, sound, encoder, self.status_tx.clone()));
        self.stream.spawned();
        self.report();
    }

    /// The media hub stopped by itself and started again (`media::supervise`): warns, and starts a
    /// Stream that was on over, as the separate media server's exit did (ADR 0006). Too many stops in
    /// a row end it in an error. Off air, or with Replay only, FFmpeg sends the hub nothing: only the
    /// warning, and the Replay goes on.
    async fn on_media_stopped(&mut self, why: &str) {
        if !self.running() || !self.on_air.config().transmit {
            P::ui().warn(&crate::ui_text::media_restarted(why));
            return;
        }
        P::ui().warn(&crate::ui_text::media_stopped(why));
        if too_many_stops(&mut self.media_stops, Instant::now()) {
            self.media_stops.clear();
            self.stop_transmitter().await;
            self.stream.status(Status::Error(crate::ui_text::MEDIA_UNSTABLE.into()));
            self.report();
            return;
        }
        self.start_stream().await;
    }

    async fn stop_stream(&mut self) {
        self.stop_transmitter().await;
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

    /// The headless stdout's line about the folder, at the start. A path past the guard (only by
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
        let events = self.events.clone();
        std::thread::spawn(move || {
            let kept = P::pick_folder(&start).map(|picked| keep_clips_folder(&config_path, &picked));
            picking.store(false, Ordering::SeqCst);
            match kept {
                None => {}
                Some(Ok(path)) => {
                    let _ = events.send(control::Event::ClipsFolder { path });
                }
                Some(Err(message)) => tell_replay_result::<P>(&events, false, message),
            }
        });
    }

    /// Off the session loop: the remux can take seconds and the stream goes on meanwhile. The result
    /// reaches the Card and the headless stdout from the task itself.
    fn save_replay(&self) {
        let (replay, folder, ffmpeg, job) = (self.replay.clone(), self.clips_folder(), self.env.ffmpeg.clone(), self.job.clone());
        let events = self.events.clone();
        let in_flight = replay::InFlight::new(); // whatever closes the App waits for it
        tokio::task::spawn_blocking(move || {
            let _in_flight = in_flight;
            let mut remux = FfmpegRemux::<P>::new(ffmpeg, job);
            let saved = replay.save(&folder, P::local_time(), &mut remux);
            let Some((ok, message)) = replay::result_line(&saved, folder.path()) else { return };
            tell_replay_result::<P>(&events, ok, message);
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
        self.act(action).await;
        self.follow_hotkey();
    }

    /// A command from the window or the headless stdin (spec 2026-10-10-app-host-window 4.3).
    async fn command(&mut self, command: Command) {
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
                        return;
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
            Command::Visible(visible) => self.visible = visible,
            Command::SaveReplay => self.save_replay(),
            Command::ChooseClipsFolder => self.choose_clips_folder(),
            // Auto follows the Audience: down at once, back up after UPGRADE_WAIT (`OnAir::audience`).
            Command::Room(room) => {
                let running = self.running();
                let action = self.on_air.audience(room::audience(&room), &self.inventory, running, Instant::now());
                self.room = room;
                self.act(action).await;
            }
            Command::Report { socket, tab, report } => {
                let now = Instant::now();
                self.reports.take(socket, &report, now);
                self.follow_air();
                self.causes.report(&tab, &report, now);
            }
            // A Viewer joined or lost packets (the media hub, coalesced to one a second): the
            // running FFmpeg makes a keyframe, when it knows how.
            Command::Keyframe => {
                if let Some(transmitter) = &self.transmitter {
                    transmitter.request_keyframe();
                }
            }
            // The hub started again without what was on air: a Stream that was on starts over (its
            // FFmpeg and the on-air codec tell the new hub); the pages connect again by themselves.
            Command::MediaStopped(why) => self.on_media_stopped(&why).await,
            // `run_session` ends for it before it gets here.
            Command::Quit => {}
        }
    }

    fn on_status(&mut self, status: Status) {
        match status {
            // The window's encoder line (spec 2026-10-10-app-host-window 4.3), with the bitrate on air.
            Status::Stats { encoder, stats } => {
                self.follow_air();
                self.causes.stats(stats.fps, stats.send_wait, Instant::now());
                let _ = self.events.send(stats_event(encoder, &stats, self.on_air.bitrate_on_air()));
                return;
            }
            // For the media hub, not for the window: the Viewers' keyframes start after these.
            Status::ParameterSets(sets) => {
                let _ = self.events.send(control::Event::ParameterSets(sets));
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

    /// A status from the transmitter: a failed Reconfigure Restarts (which `on_status` can't, it
    /// doesn't wait), a stats step may move Auto-lower's bitrate, anything else is `on_status`'s.
    async fn transmitter_status(&mut self, status: Status) {
        match &status {
            Status::BitrateFailed(e) => {
                P::ui().warn(&crate::ui_text::bitrate_failed(e));
                let action = self.on_air.reconfigure_failed();
                self.act(action).await;
                return;
            }
            // Auto-lower steps with the transmitter's samples, from the Viewers' reports.
            Status::Stats { .. } => {
                let now = Instant::now();
                let action = self.on_air.stats(self.reports.saturated(now), self.stream.state() == StreamState::Streaming, now);
                if self.act(action).await {
                    return;
                }
            }
            _ => {}
        }
        self.on_status(status);
    }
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

/// The session, until `shutdown` (the window's End stream or X, Ctrl+C) or the Host page's End
/// stream (`Command::Quit`): the Stream stops and the call returns, which quits the App. A save asked
/// before that goes on: `replay::finish_saves` waits for it.
pub async fn run_session<P: Platform>(env: &Env, job: Arc<P::Job>, inventory: Inventory, config: StreamConfig, shutdown: &mut mpsc::UnboundedReceiver<()>, control: Control) {
    let Control { mut commands, events } = control;
    let (status_tx, status_rx) = mpsc::unbounded_channel();
    let (thumbnails, thumbs_rx) = <P::Thumbnails as Thumbnails<P>>::new(env.ffmpeg.clone(), job.clone());
    let replay = Replay::new(replay_window(&config));
    let (hotkey_tx, hotkey_rx) = mpsc::unbounded_channel();
    let mut s: App<'_, P> = App {
        env,
        job,
        media_stops: Vec::new(),
        // This App takes the page's `quit`.
        inventory: Inventory { quit: Some(true), ..inventory },
        on_air: OnAir::new(config),
        stream: Stream::default(),
        shown: String::new(),
        warnings: Vec::new(),
        transmitter: None,
        status_tx,
        status_rx,
        thumbnails,
        thumbs_rx,
        visible: false,
        events,
        published_inventory: None,
        published_state: None,
        room: Vec::new(),
        published_room: None,
        reports: Reports::default(),
        causes: Causes::default(),
        replay,
        picking: Arc::new(AtomicBool::new(false)),
        hotkey_wanted: None,
        hotkey: None,
        hotkey_tx,
        hotkey_rx,
    };
    s.publish();
    // Issue #51: where Clips go, for the headless stdout.
    if let Some(path) = s.clips_folder_text() {
        let _ = s.events.send(control::Event::ClipsFolder { path });
    }
    s.report();
    loop {
        tokio::select! {
            // The window's or stdin's commands (spec 2026-10-10-app-host-window 4.3).
            Some(c) = commands.recv() => {
                if c == Command::Quit {
                    commands.close();
                    s.stop_stream().await;
                    return;
                }
                s.command(c).await;
            }
            Some(()) = s.hotkey_rx.recv() => s.save_replay(),
            Some(st) = s.status_rx.recv() => s.transmitter_status(st).await,
            Ok(()) = s.thumbs_rx.changed() => s.forward_still(),
            _ = until(s.on_air.upgrade_at()) => s.upgrade().await,
            _ = shutdown.recv() => {
                // Closed first: lines pushed while the stream stops wait for the next prompt.
                commands.close();
                s.stop_stream().await;
                return;
            }
        }
        s.follow_thumbnails().await;
        s.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Codec;
    use crate::on_air::{Heard, Sound};
    use crate::platform::testing::{TEST_UI, TestJob, TestPlatform, TestThumbnails};
    use crate::stream::{BOTH_OFF, SOURCE_GONE};

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../docs/protocol/{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn inventory() -> Inventory {
        serde_json::from_str(&fixture("inventory")).unwrap()
    }

    /// An env whose ingest ports are made up: the test platform's transmitter sends nothing to them.
    fn env(name: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("ss-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Env { ffmpeg: PathBuf::from("missing-ffmpeg.exe"), config_path: dir.join("config.json"), ingest: INGEST, clips_dir: dir.join("clips") }
    }

    const INGEST: Publish = Publish { video: 40_001, audio: 40_002 };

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
    async fn replay_only_reports_replay_and_publishes_nothing() {
        let env = env("replay-only");
        let mut s = session(&env);
        let only = StreamConfig { replay: true, transmit: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(only.clone())).await;
        s.command(Command::Start).await;
        assert_eq!(s.stream.message(), None);
        assert!(s.transmitter.as_ref().unwrap().replay, "the buffer's pipe");
        assert_eq!(s.transmitter.as_ref().unwrap().stream, None, "nothing is sent to the media hub");
        assert_eq!(s.snapshot().state, StreamState::Replay, "not `restarting` for the Viewers while it starts");
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.snapshot().state, StreamState::Replay, "nor `streaming`");
        assert!(!s.stream.off_air(), "for the loop FFmpeg runs");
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
        assert_eq!(s.job.stops.load(Ordering::Relaxed), 1, "a new FFmpeg, with the hub's ports");
        assert_eq!(s.transmitter.as_ref().unwrap().stream, Some(INGEST));
        assert!(s.transmitter.as_ref().unwrap().replay, "and the buffer's pipe still");
        assert_eq!(s.snapshot().state, StreamState::Restarting);
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.snapshot().state, StreamState::Streaming);
    }

    /// The next `ReplayResult` event.
    async fn replay_result(seen: &mut mpsc::UnboundedReceiver<control::Event>) -> (bool, String) {
        loop {
            match tokio::time::timeout(Duration::from_secs(5), seen.recv()).await.expect("a result in time") {
                Some(control::Event::ReplayResult { ok, message }) => return (ok, message),
                Some(_) => continue,
                None => panic!("the events channel closed"),
            }
        }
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
        assert_eq!(replay_result(&mut seen).await, (false, "Nothing new to save".into()));
        assert!(crate::platform::testing::TEST_UI.lines.lock().unwrap().iter().any(|l| l == "tone: Failed"));
    }

    #[tokio::test]
    async fn a_save_that_cant_remux_fails_and_keeps_the_buffer() {
        let env = env("replay-fail");
        let (s, mut seen) = session_with_events(&env);
        let mut feed = s.replay.start_stretch(ClipSource::Monitor);
        feed.push(&crate::replay::test_stream(7000));
        s.save_replay();
        let (ok, _) = replay_result(&mut seen).await;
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
        config::save(&env.config_path, &config::AppConfig { desktop_shortcut_asked: true, ..Default::default() }).unwrap();
        let picked = env.config_path.with_file_name("picked");
        answer_picks(&env, Some(&picked));
        let (mut s, mut seen) = session_with_events(&env);
        assert_eq!(s.clips_folder(), Folder::Default(env.clips_dir.clone()), "the default until one is picked");
        s.command(Command::ChooseClipsFolder).await;
        let text = picked.to_string_lossy().into_owned();
        loop {
            if let control::Event::ClipsFolder { path } = seen.recv().await.unwrap() {
                assert_eq!(path, text);
                break;
            }
        }
        let saved = config::load(&env.config_path);
        assert_eq!(saved.clips_dir.as_deref(), Some(&*picked));
        assert!(saved.desktop_shortcut_asked, "through config::update: the rest stays");
        assert_eq!(s.clips_folder(), Folder::Chosen(picked));
        assert_eq!(s.clips_folder_text(), Some(text));
    }

    #[tokio::test]
    async fn cancelling_the_picker_changes_nothing_and_says_nothing() {
        let env = env("pick-cancel");
        answer_picks(&env, None);
        let (mut s, mut seen) = session_with_events(&env);
        s.command(Command::ChooseClipsFolder).await;
        until("the picker closes", || picks_opened(&env) == 1 && !s.picking.load(Ordering::SeqCst)).await;
        assert!(!env.config_path.exists(), "nothing written");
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
        let (mut s, mut seen) = session_with_events(&env);
        s.command(Command::ChooseClipsFolder).await;
        assert_eq!(replay_result(&mut seen).await, (false, "Failed: that folder's path is too long".into()));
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
        assert_eq!(replay_result(&mut seen).await.1, "Failed: the Clips folder is gone");
        assert!(!gone.exists());
        assert!(s.replay.held() >= Duration::from_secs(5), "a retry still has it");
        assert!(crate::platform::testing::TEST_UI.lines.lock().unwrap().iter().any(|l| l == "tone: Failed"));
        // No chosen folder any more: the default is made, whatever the remux then does.
        config::save(&env.config_path, &config::AppConfig::default()).unwrap();
        s.save_replay();
        replay_result(&mut seen).await;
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
        assert_eq!(replay_result(&mut seen).await.1, "Nothing new to save", "the button still reaches the buffer");
        s.command(Command::Configure(StreamConfig { replay_hotkey: "Alt+F8".into(), ..on })).await;
        assert!(!s.snapshot().hotkey_taken, "another one is free");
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

    /// `run_session` on the test platform, with the fixture's inventory and its default config.
    async fn session_loop(env: &Env, job: Arc<TestJob>, control: Control, shutdown: &mut mpsc::UnboundedReceiver<()>) {
        let inventory = inventory();
        let config = config::default_config(&config::approved(&inventory), TestPlatform::DEFAULT_EXCLUSIONS);
        run_session::<TestPlatform>(env, job, inventory, config, shutdown, control).await
    }

    /// A press saves, the same as the page's button, and the end of the session gives the combination back.
    #[tokio::test]
    async fn a_press_saves_and_closing_the_session_releases_it() {
        use crate::platform::testing::HOTKEYS;
        let env = env("hotkey-press");
        let combo = crate::hotkey::parse("Ctrl+Alt+F11").unwrap();
        let press = || HOTKEYS.lock().unwrap().iter().find(|(c, _)| *c == combo).map(|(_, fired)| fired.clone());
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let script = async {
            let mut on = config::default_config(&config::approved(&inventory()), TestPlatform::DEFAULT_EXCLUSIONS);
            on.replay = true;
            on.replay_hotkey = "Ctrl+Alt+F11".into();
            commands.send(Command::Configure(on)).unwrap();
            commands.send(Command::Start).unwrap();
            state_event(&mut events, StreamState::Restarting).await;
            press().expect("held").send(()).unwrap();
            assert_eq!(replay_result(&mut events).await.1, "Nothing new to save");
            shutdown_tx.send(()).unwrap();
        };
        let ((), ()) = tokio::join!(session_loop(&env, Arc::new(TestJob::default()), control, &mut shutdown), script);
        assert!(press().is_none(), "closed");
    }

    /// A stand-in for FFmpeg's remux: a second later, the file its last argument names.
    fn slow_remux(env: &Env) -> PathBuf {
        let dir = env.config_path.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        #[cfg(windows)]
        let (path, script) = (dir.join("remux.cmd"), "@echo off\r\nping -n 2 127.0.0.1 >nul\r\n:next\r\nif \"%~2\"==\"\" goto last\r\nshift\r\ngoto next\r\n:last\r\necho clip>\"%~1\"\r\n");
        #[cfg(unix)]
        let (path, script) = (dir.join("remux.sh"), "#!/bin/sh\nsleep 1\nfor last; do :; done\necho clip > \"$last\"\n");
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        path
    }

    /// The session ends while a Clip is being saved, by the Card's End stream and by the Host page's:
    /// it stops the Stream at once, and what closes the App (`finish_saves`) waits for the Clip.
    #[tokio::test]
    async fn closing_the_app_waits_for_the_save_in_flight() {
        for from_the_page in [false, true] {
            let mut env = env(if from_the_page { "page-quit-save" } else { "quit-save" });
            env.ffmpeg = slow_remux(&env);
            crate::platform::testing::REPLAY_FEED.set(crate::replay::test_stream(7000));
            let (control, commands, mut seen) = fresh_control();
            let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
            let script = async {
                let on = StreamConfig { replay: true, ..config::default_config(&config::approved(&inventory()), TestPlatform::DEFAULT_EXCLUSIONS) };
                commands.send(Command::Configure(on)).unwrap();
                commands.send(Command::Start).unwrap();
                commands.send(Command::SaveReplay).unwrap();
                until("the save never began", || env.clips_dir.exists()).await;
                if from_the_page {
                    commands.send(Command::Quit).unwrap();
                } else {
                    shutdown_tx.send(()).unwrap();
                }
            };
            tokio::join!(session_loop(&env, Arc::new(TestJob::default()), control, &mut shutdown), script);
            replay::finish_saves().await;
            // What was said by then, with no more waiting.
            let mut result = None;
            while let Ok(event) = seen.try_recv() {
                if let control::Event::ReplayResult { ok, message } = event {
                    result = Some((ok, message));
                }
            }
            assert_eq!(result, Some((true, "Clip saved: Monitor, 0:07".into())), "from the page: {from_the_page}");
            assert_eq!(std::fs::read_dir(&env.clips_dir).unwrap().count(), 1);
        }
    }

    /// Issue #38: a first launch, with no config.json yet, starts the Stream from Start alone, on what
    /// `main.rs` restores from an empty config: monitor 0 with Transmit on, nothing asked first.
    #[tokio::test]
    async fn a_first_launch_with_no_config_starts_the_stream_from_start_alone() {
        let env = env("first-run");
        assert!(!env.config_path.exists(), "no config.json");
        let inventory = inventory();
        let start = config::restore(&config::load(&env.config_path), &inventory, TestPlatform::DEFAULT_EXCLUSIONS);
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let script = async {
            commands.send(Command::Start).unwrap();
            let on = state_event(&mut events, StreamState::Restarting).await;
            assert_eq!((on.config.source, on.config.transmit), (Source::Monitor { index: 0 }, true));
            shutdown_tx.send(()).unwrap();
        };
        let ((), ()) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(run_session::<TestPlatform>(&env, job.clone(), inventory, start, &mut shutdown, control), script) }).await.expect("the session ended");
        assert_eq!(job.codecs.lock().unwrap().len(), 1, "one transmitter started");
    }

    /// Headless mode (spec 2026-10-10-app-host-window 6): the page's messages as stdin lines start a
    /// Stream and stop it, and every event is a line; Ctrl+C ends the session.
    #[tokio::test]
    async fn headless_stdin_starts_a_stream_and_stops_it() {
        let env = env("headless");
        let stdin = crate::headless::Stdin::new(|m| panic!("{m}"));
        stdin.push(fixture("configure").replace('\n', " "));
        stdin.push(fixture("start"));
        let (events, mut seen) = mpsc::unbounded_channel();
        let control = Control { commands: stdin.commands(), events };
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let script = async {
            let first = tokio::time::timeout(Duration::from_secs(2), seen.recv()).await.unwrap().unwrap();
            let control::Event::Inventory(listed) = &first else { panic!("the inventory first: {first:?}") };
            assert_eq!(listed.quit, Some(true), "this App takes the page's quit");
            let line = crate::headless::event_line(&first);
            assert!(line.starts_with(r#"event {"type":"inventory""#) && !line.contains("games") && !line.contains("direct"), "{line}");
            let on = state_event(&mut seen, StreamState::Restarting).await;
            assert_eq!((on.config.source, on.config.codec), (Source::Window { id: "0x000A12F4".into() }, crate::protocol::CodecChoice::H264), "the stdin configure");
            assert_eq!(job.stops.load(Ordering::Relaxed), 0);
            stdin.push(fixture("stop"));
            state_event(&mut seen, StreamState::Stopped).await;
            assert_eq!(job.stops.load(Ordering::Relaxed), 1, "the Stop stopped the transmitter");
            shutdown_tx.send(()).unwrap();
        };
        let ((), ()) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(session_loop(&env, job.clone(), control, &mut shutdown), script) }).await.expect("the session ended");
        assert_eq!(config::load(&env.config_path).last.unwrap().source, Source::Window { id: "0x000A12F4".into() }, "saved, as the window's Configure is");
    }

    /// The App headless, driven the way the Host page drives it (issue #26): over the local
    /// listener's control socket, Start, Pause, Resume and End stream, which ends the session.
    #[tokio::test]
    async fn the_host_page_starts_pauses_resumes_and_ends_the_live_over_the_control_socket() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        let env = env("control-socket");
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (events, page_events) = mpsc::unbounded_channel();
        let room = room::Room::start(mpsc::unbounded_channel().1, commands_tx.clone());
        let local = crate::local::Local::start(0, page_events, commands_tx, room).await.unwrap();
        let url = local.url();
        let (path, key) = url.strip_prefix("http://").unwrap().split_once('#').unwrap();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let script = async {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}", path.replacen('/', "/api/ws/", 1))).await.unwrap();
            let send = |m: String| Message::Text(m.into());
            ws.send(send(fixture("hello-host").replace("HOST_KEY", key))).await.unwrap();
            // Each state the page sees, until `want`.
            async fn state(ws: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin), want: &str) -> serde_json::Value {
                loop {
                    let Some(Ok(Message::Text(t))) = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.expect("in time") else { continue };
                    let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                    if m["type"] == "ended" || (m["type"] == "state" && m["state"] == want) {
                        return m;
                    }
                }
            }
            let stopped = state(&mut ws, "stopped").await;
            assert_eq!(stopped["connected"], true, "the page sees the App connected");
            ws.send(send(fixture("start"))).await.unwrap();
            state(&mut ws, "restarting").await;
            assert_eq!(job.stops.load(Ordering::Relaxed), 0);
            ws.send(send(fixture("stop"))).await.unwrap();
            state(&mut ws, "stopped").await;
            assert_eq!(job.stops.load(Ordering::Relaxed), 1, "Pause stopped the transmitter");
            ws.send(send(fixture("start"))).await.unwrap();
            state(&mut ws, "restarting").await;
            ws.send(send(fixture("quit"))).await.unwrap();
            ws
        };
        let ((), mut ws) = tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(session_loop(&env, job.clone(), Control { commands, events }, &mut shutdown), script) }).await.expect("End stream ended the session");
        assert_eq!(job.stops.load(Ordering::Relaxed), 2, "End stream stopped the stream");
        local.end().await;
        let ended = loop {
            let Some(Ok(Message::Text(t))) = ws.next().await else { panic!("the socket closed before ended") };
            let m: serde_json::Value = serde_json::from_str(&t).unwrap();
            if m["type"] == "ended" {
                break m;
            }
        };
        assert_eq!(ended, serde_json::from_str::<serde_json::Value>(&fixture("ended")).unwrap(), "the page hears the App closed");
    }

    /// Viewers on the LAN (issue #27), at the App's boundary: scripted Viewers over the network
    /// listener's socket and WHEP, the App headless on the test platform. The secret gates both;
    /// a Viewer declaring fewer codecs makes Auto switch down, and back up 60 s after it leaves
    /// (the clock faked); "N watching" and the End reach the Viewer that stays.
    #[tokio::test]
    async fn viewers_on_the_lan_watch_behind_the_link_secret_and_auto_follows_their_codecs() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let env = env("network");
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let (events, session_events) = mpsc::unbounded_channel();
        let ((to_local, local_events), (to_room, room_events), (to_test, mut seen)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel(), mpsc::unbounded_channel());
        tokio::spawn(control::fan_out(session_events, vec![to_local, to_room, to_test]));
        let room = room::Room::start(room_events, commands_tx.clone());
        let _local = crate::local::Local::start(0, local_events, commands_tx.clone(), room.clone()).await.unwrap();
        let network = crate::network::Network::start(0, room.clone()).await.unwrap();
        // The media hub, on loopback: the App answers a Viewer's WHEP with it once a Stream is on air.
        let media = crate::media::Media::start(crate::media::Settings::loopback(), crate::media::Ingest::bind().unwrap(), Some(room.clone()), commands_tx.clone()).unwrap();
        room.set_media(media.handle());
        let link = network.link_on(std::net::Ipv4Addr::LOCALHOST.into());
        let (base, secret) = link.rsplit_once('/').unwrap();
        let wrong: String = secret.chars().rev().collect();
        let ws_base = base.replace("http://", "ws://");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
        async fn viewer(url: String, codecs: &str, tab: &str) -> Ws {
            let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
            ws.send(Message::Text(fixture("hello-viewer").into())).await.unwrap();
            let capabilities = format!(r#"{{"type":"capabilities","codecs":{codecs},"whepFailed":false,"name":"{tab}","tab":"{tab}","watching":true}}"#);
            ws.send(Message::Text(capabilities.into())).await.unwrap();
            ws
        }
        /// The next message of `ws` that `want` takes, within 2 s.
        async fn until(ws: &mut Ws, want: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
            loop {
                match tokio::time::timeout(Duration::from_secs(2), ws.next()).await.expect("in time") {
                    Some(Ok(Message::Text(t))) => {
                        let m: serde_json::Value = serde_json::from_str(&t).unwrap();
                        if want(&m) {
                            return m;
                        }
                    }
                    Some(Ok(Message::Close(frame))) => return serde_json::json!({ "close": frame.map(|f| u16::from(f.code)) }),
                    Some(Ok(Message::Ping(_))) => {}
                    other => panic!("the socket ended: {other:?}"),
                }
            }
        }
        /// `time` more on the faked clock, `ws` giving a sign of life first, as a browser does.
        async fn advance(ws: &mut Ws, time: Duration) {
            ws.send(Message::Pong(Vec::new().into())).await.unwrap();
            for wait in [time, Duration::ZERO] {
                // The runtime looks at its sockets every 61 turns while it has work, and they aren't on
                // the faked clock.
                for turn in 0..500 {
                    tokio::task::yield_now().await;
                    if turn % 50 == 0 {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                tokio::time::advance(wait).await;
            }
        }
        async fn host_count(seen: &mut mpsc::UnboundedReceiver<control::Event>, watching: u32) -> HostCount {
            loop {
                match tokio::time::timeout(Duration::from_secs(2), seen.recv()).await.expect("the count in time") {
                    Some(control::Event::Count(count)) if count.watching == watching => return count,
                    Some(_) => continue,
                    None => panic!("the events closed"),
                }
            }
        }
        let offer = |path: String| http.post(format!("{base}{path}")).header("Content-Type", "application/sdp").body("v=0 app-boundary-offer").send();
        let script = async {
            for url in [format!("{ws_base}/api/ws/{wrong}"), format!("{ws_base}/api/ws/"), format!("{ws_base}/api/ws/{}", &secret[..20])] {
                assert!(tokio_tungstenite::connect_async(url.clone()).await.is_err(), "{url}: no socket");
            }
            assert_eq!(offer(format!("/{secret}/direct")).await.unwrap().status(), 403, "no Viewer's token");
            commands_tx.send(Command::Start).unwrap();
            state_event(&mut seen, StreamState::Restarting).await;
            assert_eq!(*job.codecs.lock().unwrap(), [Codec::Av1], "Auto, nobody watching: the best the GPU passed");
            for path in [format!("/{wrong}/direct"), "/direct".into(), "//direct".into()] {
                assert_eq!(offer(path.clone()).await.unwrap().status(), 404, "{path}");
            }
            assert_eq!(offer(format!("/{secret}/direct?token=")).await.unwrap().status(), 403, "the right secret, but no Viewer's token");

            let mut stays = viewer(format!("{ws_base}/api/ws/{secret}"), r#"["av1","h265","h264"]"#, "Bia").await;
            let token = until(&mut stays, |m| m["type"] == "hello_ok").await["token"].as_str().unwrap().to_string();
            until(&mut stays, |m| m["type"] == "count" && m["watching"] == 1).await;
            // Past the secret and the token the hub answers: with nothing on air yet (this FFmpeg
            // reports nothing), 404, the same as before the Start. The 201 is `media`'s own test.
            let answer = offer(format!("/{secret}/direct?token={token}")).await.unwrap();
            assert_eq!(answer.status(), 404, "the right secret and a Viewer's token: the hub's answer, no stream yet");
            assert_eq!(host_count(&mut seen, 1).await.advice.best_common, Some(Codec::Av1));
            assert_eq!(job.codecs.lock().unwrap().len(), 1, "a Viewer that decodes everything changes nothing");
            let mut leaves = viewer(format!("{ws_base}/api/ws/{secret}"), r#"["h264"]"#, "Ana").await;
            let count = until(&mut stays, |m| m["type"] == "count" && m["watching"] == 2).await;
            assert_eq!(count["viewers"], serde_json::json!([{ "name": "Bia", "you": true }, { "name": "Ana" }]), "N watching, and who");
            let count = host_count(&mut seen, 2).await;
            assert_eq!(*job.codecs.lock().unwrap(), [Codec::Av1, Codec::H264], "Ana's browser declares H.264 only: down at once");
            assert_eq!(count.advice.blocked.iter().map(|b| (b.codec, b.names.clone())).collect::<Vec<_>>(), [(Codec::Av1, vec!["Ana".to_string()]), (Codec::H265, vec!["Ana".to_string()])]);

            leaves.close(None).await.unwrap();
            until(&mut stays, |m| m["type"] == "count" && m["watching"] == 1).await;
            host_count(&mut seen, 1).await;
            tokio::time::pause();
            advance(&mut stays, crate::on_air::UPGRADE_WAIT / 2).await;
            advance(&mut stays, crate::on_air::UPGRADE_WAIT / 2 - Duration::from_secs(1)).await;
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            assert_eq!(job.codecs.lock().unwrap().len(), 2, "not before the 60 s");
            tokio::time::advance(Duration::from_secs(2)).await;
            for _ in 0..50 {
                if job.codecs.lock().unwrap().len() == 3 {
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert_eq!(*job.codecs.lock().unwrap(), [Codec::Av1, Codec::H264, Codec::Av1], "back up 60 s after Ana left");
            tokio::time::resume();
            commands_tx.send(Command::Quit).unwrap();
            stays
        };
        let ((), mut stays) = tokio::time::timeout(Duration::from_secs(120), async { tokio::join!(session_loop(&env, job.clone(), Control { commands, events }, &mut shutdown), script) }).await.expect("End stream ended the session");
        // Read while the Live ends, as a page does: answering an old ping after the App closed the socket
        // would reset it, and what it had sent last would be lost.
        let ((), ended) = tokio::join!(network.end(), until(&mut stays, |m| m["type"] == "ended"));
        assert_eq!(ended, serde_json::from_str::<serde_json::Value>(&fixture("ended")).unwrap(), "the End reaches the Viewer");
        assert_eq!(until(&mut stays, |_| false).await, serde_json::json!({ "close": 1000 }));
    }

    /// The App headless on the test platform with both listeners wired as main.rs wires them, a
    /// Host page on the local listener and scripted Viewers on the network listener (issue #28).
    mod room_boundary {
        use super::*;
        use futures_util::{SinkExt, StreamExt};
        use serde_json::{Value, json};
        use std::net::{IpAddr, Ipv4Addr, SocketAddr};
        use tokio_tungstenite::tungstenite::Message;

        pub type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
        pub const HERE: Ipv4Addr = Ipv4Addr::LOCALHOST;
        /// Another address of this machine: loopback too on Linux and Windows.
        pub const ELSEWHERE: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

        pub struct Wired {
            pub local: crate::local::Local,
            pub network: crate::network::Network,
            pub commands: mpsc::UnboundedSender<Command>,
            pub control: Control,
        }

        pub async fn wired() -> Wired {
            let (commands_tx, commands) = mpsc::unbounded_channel();
            let (events, session_events) = mpsc::unbounded_channel();
            let ((to_local, local_events), (to_room, room_events)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel());
            tokio::spawn(control::fan_out(session_events, vec![to_local, to_room]));
            let room = room::Room::start(room_events, commands_tx.clone());
            let local = crate::local::Local::start(0, local_events, commands_tx.clone(), room.clone()).await.unwrap();
            let network = crate::network::Network::start(0, room).await.unwrap();
            Wired { local, network, commands: commands_tx, control: Control { commands, events } }
        }

        /// The next text message as JSON within 2 s; a close comes back as `{"close": code}`.
        pub async fn next(ws: &mut Ws) -> Value {
            loop {
                match tokio::time::timeout(Duration::from_secs(2), ws.next()).await.expect("a message in time") {
                    Some(Ok(Message::Text(t))) => return serde_json::from_str(&t).unwrap(),
                    Some(Ok(Message::Close(frame))) => return json!({ "close": frame.map(|f| u16::from(f.code)) }),
                    Some(Ok(_)) => continue,
                    other => panic!("the socket ended: {other:?}"),
                }
            }
        }

        /// The next message `want` takes, or the close.
        pub async fn until(ws: &mut Ws, want: impl Fn(&Value) -> bool) -> Value {
            loop {
                let m = next(ws).await;
                if want(&m) || m.get("close").is_some() {
                    return m;
                }
            }
        }

        pub async fn send(ws: &mut Ws, text: &str) {
            ws.send(Message::Text(text.into())).await.unwrap();
        }

        pub async fn host_page(local: &crate::local::Local) -> Ws {
            let url = local.url();
            let (path, key) = url.strip_prefix("http://").unwrap().split_once('#').unwrap();
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}", path.replacen('/', "/api/ws/", 1))).await.unwrap();
            send(&mut ws, &fixture("hello-host").replace("HOST_KEY", key)).await;
            assert_eq!(next(&mut ws).await["type"], "hello_ok");
            ws
        }

        /// A Viewer's socket from `from`, its `hello` sent with the Browser mark `mark`.
        pub async fn viewer(network: &crate::network::Network, from: Ipv4Addr, mark: Option<&str>) -> Ws {
            let link = network.link_on(IpAddr::V4(Ipv4Addr::LOCALHOST));
            let secret = link.rsplit_once('/').unwrap().1;
            let tcp = tokio::net::TcpSocket::new_v4().unwrap();
            tcp.bind(SocketAddr::new(IpAddr::V4(from), 0)).unwrap();
            let stream = tcp.connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), network.port())).await.unwrap();
            let url = format!("ws://127.0.0.1:{}/api/ws/{secret}", network.port());
            let (mut ws, _) = tokio_tungstenite::client_async(url, tokio_tungstenite::MaybeTlsStream::Plain(stream)).await.unwrap();
            let hello = match mark {
                Some(mark) => json!({ "type": "hello", "role": "viewer", "browser": mark }),
                None => json!({ "type": "hello", "role": "viewer" }),
            };
            send(&mut ws, &hello.to_string()).await;
            ws
        }

        /// Past the Name gate: the name typed, the tab, watching.
        pub fn gate(name: &str, tab: &str) -> String {
            json!({ "type": "capabilities", "codecs": ["av1", "h265", "h264"], "whepFailed": false, "name": name, "tab": tab, "watching": true }).to_string()
        }

        pub fn chat(text: &str) -> String {
            json!({ "type": "chat_send", "text": text }).to_string()
        }

        /// The Host page's `viewers`, once it lists exactly these names.
        pub async fn listed(host: &mut Ws, names: &[&str]) -> Value {
            let names: Vec<Value> = names.iter().map(|n| json!(n)).collect();
            until(host, |m| m["type"] == "viewers" && m["viewers"].as_array().unwrap().iter().map(|v| v["name"].clone()).collect::<Vec<_>>() == names).await
        }

        /// Kicked (`false`) or banned (`true`): `removed`, then the close that keeps the page away.
        pub async fn removed(ws: &mut Ws, banned: bool) {
            assert_eq!(until(ws, |m| m["type"] == "removed").await, json!({ "type": "removed", "banned": banned }));
            assert_eq!(next(ws).await, json!({ "close": 4403 }));
        }

        pub async fn session(wired_control: Control, name: &str, script: impl std::future::Future<Output = ()>) {
            let env = env(name);
            let (_shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
            let job = Arc::new(TestJob::default());
            tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(session_loop(&env, job, wired_control, &mut shutdown), script) }).await.expect("End stream ended the session");
        }
    }

    /// The room with no server (issue #28): the Name gate, the Live chat reaching the Host page and
    /// every Viewer, Kick (and back on reload), Ban by IP and by Browser mark, and Unban.
    #[tokio::test]
    async fn the_room_runs_over_the_viewer_socket_name_gate_chat_kick_and_ban() {
        use room_boundary::*;
        use serde_json::{Value, json};
        let Wired { local, network, commands, control } = wired().await;
        let script = async {
            let mut host = host_page(&local).await;
            let mut ana = viewer(&network, HERE, Some("mark-ana")).await;
            send(&mut ana, &chat("before the gate")).await;
            send(&mut ana, &gate(" Ana\u{0007} ", "ana")).await;
            let list = listed(&mut host, &["Ana"]).await;
            assert_eq!(list["viewers"], json!([{ "id": "ana", "name": "Ana", "watching": true, "state": "watching" }]), "the name as typed, cleaned");
            let mut bia = viewer(&network, HERE, Some("mark-bia")).await;
            send(&mut bia, &gate("Bia", "bia")).await;
            listed(&mut host, &["Ana", "Bia"]).await;

            send(&mut ana, &chat("oi")).await;
            let said = until(&mut host, |m| m["type"] == "chat").await;
            assert_eq!((&said["name"], &said["text"], &said["tab"]), (&json!("Ana"), &json!("oi"), &json!("ana")), "nothing said before the gate; the Host page sees whose it is");
            for ws in [&mut ana, &mut bia] {
                let m = until(ws, |m| m["type"] == "chat").await;
                assert_eq!((&m["name"], &m["text"], m.get("tab")), (&json!("Ana"), &json!("oi"), None), "every Viewer, never the tab");
            }
            send(&mut host, &fixture("chat_send")).await;
            for ws in [&mut host, &mut ana, &mut bia] {
                let m = until(ws, |m| m["type"] == "chat").await;
                assert_eq!((&m["name"], &m["text"], &m["host"]), (&json!("Host"), &json!("que jogada"), &json!(true)));
            }
            let mut late = viewer(&network, ELSEWHERE, None).await;
            let history = until(&mut late, |m| m["type"] == "chat_history").await;
            let kept: Vec<(Value, Value, Option<&Value>)> = history["messages"].as_array().unwrap().iter().map(|m| (m["name"].clone(), m["text"].clone(), m.get("tab"))).collect();
            assert_eq!(kept, [(json!("Ana"), json!("oi"), None), (json!("Host"), json!("que jogada"), None)], "held in memory for whoever joins");
            let mut late_page = host_page(&local).await;
            let history = until(&mut late_page, |m| m["type"] == "chat_history").await;
            assert_eq!((&history["messages"][0]["tab"], &history["messages"][1]["host"]), (&json!("ana"), &json!(true)), "a Host page that joins later gets it too");

            send(&mut host, r#"{"type":"kick","id":"ana","ban":false}"#).await;
            removed(&mut ana, false).await;
            assert_eq!(until(&mut host, |m| m["type"] == "kicked").await, json!({ "type": "kicked", "ids": ["ana"], "name": "Ana", "ban": false }));
            listed(&mut host, &["Bia"]).await;
            let mut ana = viewer(&network, HERE, Some("mark-ana")).await;
            assert_eq!(next(&mut ana).await["type"], "hello_ok", "a reload brings a kicked Viewer back");
            send(&mut ana, &gate("Ana", "ana")).await;
            listed(&mut host, &["Bia", "Ana"]).await;

            let mut bia_phone = viewer(&network, ELSEWHERE, Some("mark-bia")).await;
            send(&mut bia_phone, &gate("Bia", "bia-2")).await;
            listed(&mut host, &["Bia", "Ana", "Bia"]).await;
            send(&mut host, r#"{"type":"kick","id":"bia","ban":true}"#).await;
            removed(&mut bia, true).await;
            removed(&mut bia_phone, true).await;
            let bans = until(&mut host, |m| m["type"] == "bans").await;
            assert_eq!((bans["bans"].as_array().unwrap().len(), &bans["bans"][0]["name"]), (1, &json!("Bia")));
            assert_eq!(bans["bans"][0].as_object().unwrap().keys().collect::<Vec<_>>(), ["at", "id", "name"], "never the IP or the Browser mark");
            assert_eq!(until(&mut host, |m| m["type"] == "kicked").await, json!({ "type": "kicked", "ids": ["bia", "bia-2"], "name": "Bia", "ban": true }), "the same browser's other tab too");
            listed(&mut host, &["Ana"]).await;
            for (from, mark) in [(HERE, None), (HERE, Some("new-browser")), (ELSEWHERE, Some("mark-bia"))] {
                let mut again = viewer(&network, from, mark).await;
                removed(&mut again, true).await;
            }
            send(&mut ana, &chat("still here")).await;
            assert_eq!(until(&mut host, |m| m["type"] == "chat").await["text"], "still here", "the IP alone takes nobody already in");
            let mut other = viewer(&network, ELSEWHERE, Some("another-browser")).await;
            assert_eq!(next(&mut other).await["type"], "hello_ok", "another network and another browser get past a Ban");

            send(&mut host, &json!({ "type": "unban", "id": bans["bans"][0]["id"] }).to_string()).await;
            assert_eq!(until(&mut host, |m| m["type"] == "bans").await, json!({ "type": "bans", "bans": [] }));
            let mut back = viewer(&network, HERE, Some("mark-bia")).await;
            assert_eq!(next(&mut back).await["type"], "hello_ok", "unbanned");
            commands.send(Command::Quit).unwrap();
        };
        session(control, "room", script).await;
    }

    /// Viewers who can't connect (issue #34), at the App's boundary: one joins and never connects
    /// (connecting, then "couldn't connect directly" once it reports `unreachable`, within 5 s), the
    /// other connects after its failure (then watching).
    #[tokio::test]
    async fn a_viewer_that_never_connects_is_named_and_one_that_connects_after_a_failure_watches() {
        use room_boundary::*;
        use serde_json::{Value, json};
        let Wired { local, network, commands, control } = wired().await;
        let capabilities = |name: &str, failure: Option<&str>, watching: bool| {
            let mut m = json!({ "type": "capabilities", "codecs": ["av1", "h265", "h264"], "whepFailed": failure.is_some(), "name": name, "tab": name.to_lowercase(), "watching": watching });
            if let Some(failure) = failure {
                m["whepFailure"] = json!(failure);
            }
            m.to_string()
        };
        let states = |m: &Value| m["viewers"].as_array().unwrap().iter().map(|v| (v["name"].as_str().unwrap().to_string(), v["state"].as_str().unwrap().to_string())).collect::<Vec<_>>();
        let pair = |name: &str, state: &str| (name.to_string(), state.to_string());
        let script = async {
            let mut host = host_page(&local).await;
            let mut ana = viewer(&network, HERE, Some("mark-ana")).await;
            let mut bia = viewer(&network, ELSEWHERE, Some("mark-bia")).await;
            send(&mut ana, &capabilities("Ana", None, false)).await;
            send(&mut bia, &capabilities("Bia", None, false)).await;
            let joined = listed(&mut host, &["Ana", "Bia"]).await;
            assert_eq!(states(&joined), [pair("Ana", "connecting"), pair("Bia", "connecting")], "joined, not yet playing");

            let reported = std::time::Instant::now();
            send(&mut ana, &capabilities("Ana", Some("network"), false)).await;
            send(&mut bia, &capabilities("Bia", Some("network"), false)).await;
            let want = [pair("Ana", "unreachable"), pair("Bia", "unreachable")];
            let marked = tokio::time::timeout(Duration::from_secs(5), until(&mut host, |m| m["type"] == "viewers" && states(m) == want)).await.expect("the mark within 5 s of the report");
            assert!(reported.elapsed() < Duration::from_secs(5));
            assert_eq!(marked["viewers"][0]["watching"], json!(false), "`watching` stays for the presence log");

            send(&mut bia, &capabilities("Bia", None, true)).await;
            let want = [pair("Ana", "unreachable"), pair("Bia", "watching")];
            let back = until(&mut host, |m| m["type"] == "viewers" && states(m) == want).await;
            assert_eq!(back["viewers"][1]["watching"], json!(true), "connected after the failure");
            commands.send(Command::Quit).unwrap();
        };
        session(control, "unreachable", script).await;
    }

    /// The limits (issue #28): 15 Viewers per Live, the 16th refused; chat rate-limited per address.
    /// And a frozen Viewer's cause reaches the Host page from its stats reports.
    #[tokio::test]
    async fn the_live_takes_15_viewers_limits_chat_per_address_and_names_a_freeze_cause() {
        use room_boundary::*;
        use serde_json::json;
        let Wired { local, network, commands, control } = wired().await;
        let script = async {
            let mut host = host_page(&local).await;
            let mut room = Vec::new();
            let mut names = Vec::new();
            for i in 0..room::MAX_VIEWERS {
                let mut ws = viewer(&network, if i % 2 == 0 { HERE } else { ELSEWHERE }, None).await;
                assert_eq!(next(&mut ws).await["type"], "hello_ok", "Viewer {}", i + 1);
                send(&mut ws, &gate(&format!("v{i}"), &format!("v{i}"))).await;
                room.push(ws);
                names.push(format!("v{i}"));
            }
            listed(&mut host, &names.iter().map(String::as_str).collect::<Vec<_>>()).await;
            let mut sixteenth = viewer(&network, ELSEWHERE, None).await;
            assert_eq!(next(&mut sixteenth).await, json!({ "close": 4429 }), "the 16th is refused");
            room.pop().unwrap().close(None).await.unwrap();
            names.pop();
            listed(&mut host, &names.iter().map(String::as_str).collect::<Vec<_>>()).await;
            let mut fifteenth = viewer(&network, ELSEWHERE, None).await;
            assert_eq!(next(&mut fifteenth).await["type"], "hello_ok", "a place freed");

            // a and b share an address, elsewhere has its own.
            let [a, elsewhere, b, ..] = &mut room[..] else { panic!("the room") };
            let chats = |m: &serde_json::Value| m["type"] == "chat";
            for text in ["a1", "a2", "a3"] {
                send(a, &chat(text)).await;
            }
            for _ in 0..3 {
                until(b, chats).await;
            }
            for text in ["b1", "b2", "b3"] {
                send(b, &chat(text)).await;
            }
            for text in ["b1", "b2"] {
                assert_eq!(until(b, chats).await["text"], text);
            }
            send(elsewhere, &chat("elsewhere")).await;
            assert_eq!(until(b, chats).await["text"], "elsewhere", "b3 was the address's sixth in 5 s; another address has its own");

            send(a, &json!({ "type": "playback", "freezes": 2, "freezeMs": 1400, "lost": 11, "packets": 1400, "decodeMs": 4.0, "dropped": 0, "frames": 120 }).to_string()).await;
            let frozen = until(&mut host, |m| m["type"] == "viewers" && m["viewers"][0].get("cause").is_some()).await;
            assert_eq!((&frozen["viewers"][0]["freezes"], &frozen["viewers"][0]["freezeMs"], &frozen["viewers"][0]["cause"]), (&json!(2), &json!(1400), &json!({ "kind": "network", "lost": 11 })), "their network");
            send(a, &json!({ "type": "playback", "freezes": 1, "freezeMs": 300, "lost": 0, "packets": 1400, "decodeMs": 74.1, "dropped": 30, "frames": 120 }).to_string()).await;
            let frozen = until(&mut host, |m| m["type"] == "viewers" && m["viewers"][0]["cause"]["kind"] == "pc").await;
            assert_eq!((&frozen["viewers"][0]["freezes"], &frozen["viewers"][0]["cause"]), (&json!(3), &json!({ "kind": "pc", "decodeMs": 74.1 })), "their PC, over the minute");
            commands.send(Command::Quit).unwrap();
        };
        session(control, "room-limits", script).await;
    }

    #[tokio::test]
    async fn shutdown_while_live_stops_the_stream_and_ends_the_session() {
        let env = env("shutdown-live");
        let (control, commands, mut events) = fresh_control();
        let (shutdown_tx, mut shutdown) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let script = async {
            commands.send(Command::Start).unwrap();
            state_event(&mut events, StreamState::Restarting).await;
            shutdown_tx.send(()).unwrap();
        };
        let ((), ()) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(session_loop(&env, job.clone(), control, &mut shutdown), script) }).await.expect("the session ended");
        assert_eq!(job.stops.load(Ordering::Relaxed), 1, "the stream stopped");
    }

    #[test]
    fn a_clip_is_named_after_the_sources_app() {
        let mut inv = inventory();
        inv.windows = vec![crate::protocol::Window { id: "0x1".into(), title: "t".into(), exe: "notepad.exe".into() }, crate::protocol::Window { id: "0x2".into(), title: "t".into(), exe: "Spotify.exe".into() }];
        let name = |source: Source| clip_source(&source, &inv).name();
        assert_eq!(name(Source::Monitor { index: 0 }), "Monitor");
        assert_eq!(name(Source::Window { id: "0x1".into() }), "notepad", "not in the apps with sound: the exe's name");
        assert_eq!(name(Source::Window { id: "0x2".into() }), "Spotify");
    }

    fn session(env: &Env) -> App<'_, TestPlatform> {
        session_with_events(env).0
    }

    /// `session`, with the receiving end of what it tells the window.
    fn session_with_events(env: &Env) -> (App<'_, TestPlatform>, mpsc::UnboundedReceiver<control::Event>) {
        let inventory = inventory();
        let config = config::default_config(&config::approved(&inventory), TestPlatform::DEFAULT_EXCLUSIONS);
        let (status_tx, status_rx) = mpsc::unbounded_channel();
        let (events, seen) = mpsc::unbounded_channel();
        let job = Arc::new(TestJob::default());
        let (thumbnails, thumbs_rx) = TestThumbnails::new(env.ffmpeg.clone(), job.clone());
        let (hotkey_tx, hotkey_rx) = mpsc::unbounded_channel();
        let s = App {
            env,
            job,
            media_stops: Vec::new(),
            inventory,
            on_air: OnAir::new(config),
            stream: Stream::default(),
            shown: String::new(),
            warnings: Vec::new(),
            transmitter: None,
            status_tx,
            status_rx,
            thumbnails,
            thumbs_rx,
            visible: false,
            events,
            published_inventory: None,
            published_state: None,
            room: Vec::new(),
            published_room: None,
            reports: Reports::default(),
            causes: Causes::default(),
            replay: Replay::new(Duration::from_secs(300)),
            picking: Arc::new(AtomicBool::new(false)),
            hotkey_wanted: None,
            hotkey: None,
            hotkey_tx,
            hotkey_rx,
        };
        (s, seen)
    }

    #[tokio::test]
    async fn a_start_sends_the_stream_to_the_media_hubs_ports() {
        let env = env("ingest-start");
        let mut s = session(&env);
        s.command(Command::Start).await;
        assert_eq!(s.transmitter.as_ref().unwrap().stream, Some(INGEST));
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_restart_goes_to_the_same_ports() {
        let env = env("ingest-restart");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        assert!(s.act(Action::Switch(Codec::H264)).await);
        assert_eq!(s.stream.state(), StreamState::Restarting, "the transmitter was started over");
        assert_eq!(s.transmitter.as_ref().unwrap().stream, Some(INGEST), "the hub's ports don't change");
        assert_eq!(s.transmitter.as_ref().unwrap().bitrate_kbps, s.on_air.config().bitrate_kbps, "at the bitrate on the page");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn the_hubs_keyframe_requests_reach_the_running_transmitter_and_only_it() {
        let env = env("keyframe");
        let mut s = session(&env);
        s.command(Command::Keyframe).await;
        s.command(Command::Start).await;
        assert_eq!(s.transmitter.as_ref().unwrap().keyframes.load(Ordering::Relaxed), 0, "none was running for the first one");
        s.command(Command::Keyframe).await;
        s.command(Command::Keyframe).await;
        assert_eq!(s.transmitter.as_ref().unwrap().keyframes.load(Ordering::Relaxed), 2);
        s.stop_stream().await;
    }

    fn stats(sent_kbps: Option<u32>, send_wait: Option<f64>) -> Stats {
        Stats { fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps, send_wait, encoder_use: Some(92.0), encoder_others: Some(35.0) }
    }

    /// The bitrate on air of the last `Stats` event told so far.
    fn stats_bitrate(seen: &mut mpsc::UnboundedReceiver<control::Event>) -> Option<u32> {
        let told = std::iter::from_fn(|| seen.try_recv().ok()).filter_map(|e| match e {
            control::Event::Stats { bitrate_kbps, .. } => Some(bitrate_kbps),
            _ => None,
        });
        told.last().expect("a stats event")
    }

    #[test]
    fn stats_reach_the_window_and_leave_the_state_alone() {
        let env = env("stats");
        let (mut s, mut events) = session_with_events(&env);
        s.on_status(Status::Streaming(Codec::Av1));
        let shown = s.shown.clone();
        s.on_status(Status::Stats { encoder: "av1_nvenc".into(), stats: stats(Some(9800), Some(0.0)) });
        let event = control::Event::Stats { encoder: "av1_nvenc".into(), fps: 59.8, dropped: 0, speed: Some(1.0), sent_kbps: Some(9800), send_wait: Some(0.0), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: None };
        assert_eq!(events.try_recv(), Ok(event), "every field; no transmitter started in this test: no bitrate on air");
        assert_eq!((s.stream.state(), s.stream.codec(), s.shown.clone()), (StreamState::Streaming, Some(Codec::Av1), shown));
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
        s.command(Command::Stop).await;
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
        s.command(Command::Start).await;
        assert_eq!(s.shown, "↻ Restarting…");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_vanished_source_while_stopped_reports_the_error() {
        let env = env("report-gone");
        let mut s = session(&env);
        let gone = StreamConfig { source: Source::Window { id: "0xDEAD".into() }, ..s.on_air.config().clone() };
        s.command(Command::Configure(gone)).await;
        assert_eq!(s.shown, format!("! Error: {SOURCE_GONE}"));
    }

    #[tokio::test]
    async fn configure_while_stopped_saves_without_starting() {
        let env = env("configure");
        let mut s = session(&env);
        let wanted = StreamConfig { fps: 30, bitrate_kbps: 6500, ..s.on_air.config().clone() };
        s.command(Command::Configure(wanted.clone())).await;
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
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::H264));
        let pc = |exclusions: &[&str], microphone| Sound { heard: Heard::Pc, exclusions: exclusions.iter().map(|e| e.to_string()).collect(), microphone, microphone_device: None };
        let defaults: Vec<&str> = TestPlatform::DEFAULT_EXCLUSIONS.to_vec();
        assert_eq!(*s.transmitter.as_ref().unwrap().sounds.lock().unwrap(), [pc(&defaults, page.microphone)], "started with the config's sound");
        let sound = StreamConfig { microphone: !page.microphone, exclusions: vec!["Spotify.exe".into()], ..page.clone() };
        s.command(Command::Configure(sound.clone())).await;
        // TestTransmitter takes the sound on the air, as Windows's does; one that can't is
        // `sound_a_transmitter_cant_change_on_the_air_restarts_it`.
        assert_eq!(s.stream.state(), StreamState::Streaming, "microphone and excluded apps don't restart FFmpeg");
        assert_eq!(s.transmitter.as_ref().unwrap().sounds.lock().unwrap().last(), Some(&pc(&["Spotify.exe"], !page.microphone)), "handed the new sound");
        assert_eq!(s.on_air.config(), &config::reconcile(sound, &s.inventory));
        assert_eq!(config::load(&env.config_path).last.unwrap().exclusions, vec!["Spotify.exe".to_string()]);
        let fps = if s.on_air.config().fps == 60 { 30 } else { 60 };
        s.command(Command::Configure(StreamConfig { fps, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "a video change restarts");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_new_microphone_alone_stays_on_the_air() {
        let env = env("mic-device");
        let mut s = session(&env);
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::H264));
        let chosen = StreamConfig { microphone_device: Some("{0.0.1.00000000}.{usb}".into()), ..s.on_air.config().clone() };
        s.command(Command::Configure(chosen.clone())).await;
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
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::H264));
        let app = |exclusions: &[&str], microphone| Sound { heard: Heard::App { exes: vec!["notepad.exe".into()] }, exclusions: exclusions.iter().map(|e| e.to_string()).collect(), microphone, microphone_device: None };
        let saved: Vec<&str> = page.exclusions.iter().map(String::as_str).collect();
        let sounds = |s: &App<TestPlatform>| s.transmitter.as_ref().unwrap().sounds.lock().unwrap().clone();
        assert_eq!(sounds(&s), [app(&saved, page.microphone)], "started with the window's app (the Exclusions for the fallback)");

        s.command(Command::Configure(StreamConfig { exclusions: vec!["Spotify.exe".into()], ..s.on_air.config().clone() })).await;
        assert_eq!(sounds(&s), [app(&saved, page.microphone)], "the Exclusions hand nothing over");
        assert_eq!(config::load(&env.config_path).last.unwrap().exclusions, vec!["Spotify.exe".to_string()], "but are saved");
        s.command(Command::Configure(StreamConfig { microphone: !page.microphone, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming);
        assert_eq!(sounds(&s).last(), Some(&app(&["Spotify.exe"], !page.microphone)), "the microphone on the air, the latest Exclusions with it");

        s.command(Command::Configure(StreamConfig { source: Source::Monitor { index: 0 }, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "a Source change Restarts");
        let pc = Sound { heard: Heard::Pc, exclusions: vec!["Spotify.exe".into()], microphone: !page.microphone, microphone_device: None };
        assert_eq!(sounds(&s), [pc], "the new transmitter hears the PC minus the Exclusions");

        s.on_status(Status::Streaming(Codec::H264));
        s.command(Command::Configure(StreamConfig { source: window, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "back on the window Restarts too");
        assert_eq!(sounds(&s), [app(&["Spotify.exe"], !page.microphone)], "and the new transmitter hears the window's app again");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_bitrate_change_goes_on_the_air_without_a_restart() {
        let env = env("reconfigure");
        let (mut s, mut seen) = session_with_events(&env);
        s.command(Command::Start).await; // av1_nvenc, in the fixture's "reconfigures" set
        s.on_status(Status::Streaming(Codec::Av1));
        let typed = StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(typed)).await;
        assert_eq!(s.stream.state(), StreamState::Streaming, "no restart");
        assert_eq!(*s.transmitter.as_ref().unwrap().bitrates.lock().unwrap(), [9000]);
        assert_eq!(s.snapshot().config.bitrate_kbps, 9000, "the state carries the new config");
        let sample = || Status::Stats { encoder: "av1_nvenc".into(), stats: stats(None, None) };
        s.transmitter_status(sample()).await;
        assert_eq!(stats_bitrate(&mut seen), Some(7000), "the start's until FFmpeg took the new one");
        s.transmitter_status(Status::Bitrate(9000)).await;
        s.transmitter_status(sample()).await;
        assert_eq!(stats_bitrate(&mut seen), Some(9000));
        let both = StreamConfig { bitrate_kbps: 8000, microphone: !s.on_air.config().microphone, ..s.on_air.config().clone() };
        s.command(Command::Configure(both)).await;
        assert_eq!((s.stream.state(), s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().clone()), (StreamState::Streaming, vec![9000, 8000]), "sound and bitrate together: neither restarts");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn most_viewers_degrading_lowers_the_bitrate_on_the_air_and_auto_lower_off_puts_it_back() {
        let env = env("auto-lower");
        let (mut s, mut seen) = session_with_events(&env);
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 8000, bitrate_from_table: false, ..s.on_air.config().clone() })).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        let sample = || Status::Stats { encoder: "av1_nvenc".into(), stats: stats(Some(6000), Some(0.0)) };
        s.transmitter_status(sample()).await;
        assert!(s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().is_empty(), "no Viewer reports: nothing moves");
        let lossy = crate::reports::Report { lost: Some(60), packets: Some(1500), ..Default::default() };
        s.command(Command::Report { socket: 1, tab: "a".into(), report: lossy.clone() }).await;
        s.command(Command::Report { socket: 2, tab: "b".into(), report: crate::reports::Report::default() }).await;
        s.transmitter_status(sample()).await;
        assert!(s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().is_empty(), "one of two degrades: hold");
        s.command(Command::Report { socket: 2, tab: "b".into(), report: lossy }).await;
        s.transmitter_status(sample()).await;
        assert_eq!(*s.transmitter.as_ref().unwrap().bitrates.lock().unwrap(), [6000]);
        s.transmitter_status(Status::Bitrate(6000)).await;
        s.transmitter_status(sample()).await;
        assert_eq!(stats_bitrate(&mut seen), Some(6000));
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
        s.transmitter.as_ref().unwrap().bitrate_on_air.store(false, Ordering::Relaxed);
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 9000, bitrate_from_table: false, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting);

        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 8000, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Streaming, "a new transmitter that can");
        s.transmitter_status(Status::BitrateFailed("no answer in 5 s".into())).await;
        assert_eq!(s.stream.state(), StreamState::Restarting);
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l.contains("no answer in 5 s")), "one line says why");
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::Configure(StreamConfig { bitrate_kbps: 7000, ..s.on_air.config().clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "the encoder is off the set for the rest of the session");
        assert!(s.transmitter.as_ref().unwrap().bitrates.lock().unwrap().is_empty(), "and never asked again");
        s.stop_stream().await;
    }

    #[test]
    fn three_stops_of_the_media_hub_within_a_minute_are_too_many() {
        let t0 = Instant::now();
        let mut stops = Vec::new();
        assert!(!too_many_stops(&mut stops, t0));
        assert!(!too_many_stops(&mut stops, t0 + Duration::from_secs(61)), "the first one is out of the window");
        assert!(!too_many_stops(&mut stops, t0 + Duration::from_secs(70)));
        assert!(too_many_stops(&mut stops, t0 + Duration::from_secs(80)));
    }

    #[tokio::test]
    async fn a_stop_of_the_media_hub_warns_starts_the_stream_over_and_three_in_a_minute_end_it() {
        let env = env("media-stopped");
        let mut s = session(&env);
        let warned = |why: &str| TEST_UI.lines.lock().unwrap().iter().any(|l| l.contains(&crate::ui_text::media_stopped(why)));
        // Off air: the warning, and nothing to start over.
        s.command(Command::MediaStopped("idle".into())).await;
        assert!(!warned("idle") && s.transmitter.is_none());
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l.contains(&crate::ui_text::media_restarted("idle"))), "which promises no restart");

        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        assert_eq!(s.stream.state(), StreamState::Streaming);
        s.command(Command::MediaStopped("first".into())).await;
        assert!(warned("first"), "one line says what stopped");
        assert_eq!(s.stream.state(), StreamState::Restarting, "the Stream started over, so the new hub hears what is on air");
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::MediaStopped("second".into())).await;
        assert_eq!(s.stream.state(), StreamState::Restarting);
        s.on_status(Status::Streaming(Codec::Av1));
        s.command(Command::MediaStopped("third".into())).await;
        assert_eq!(s.stream.state(), StreamState::Error, "again and again: an error, not a restart loop");
        assert_eq!(s.stream.message(), Some(crate::ui_text::MEDIA_UNSTABLE));
        assert!(s.transmitter.is_none());
    }

    #[tokio::test]
    async fn a_stop_of_the_media_hub_with_replay_only_warns_and_leaves_ffmpeg_running() {
        let env = env("media-stopped-replay");
        let mut s = session(&env);
        let only = StreamConfig { replay: true, transmit: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(only)).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        for _ in 0..MEDIA_EXITS {
            s.command(Command::MediaStopped("replay only".into())).await;
        }
        assert_eq!(s.job.stops.load(Ordering::Relaxed), 0, "the FFmpeg that fills the Replay sends the hub nothing");
        assert!(s.running(), "nor do three in a minute end it");
        assert_eq!((s.snapshot().state, s.stream.message()), (StreamState::Replay, None));
        assert!(TEST_UI.lines.lock().unwrap().iter().any(|l| l.contains(&crate::ui_text::media_restarted("replay only"))));
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn sound_a_transmitter_cant_change_on_the_air_restarts_it() {
        let env = env("sound-refused");
        let mut s = session(&env);
        let page = s.on_air.config().clone();
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        s.transmitter.as_ref().unwrap().audio_on_air.store(false, Ordering::Relaxed);
        s.command(Command::Configure(StreamConfig { microphone: !page.microphone, ..page.clone() })).await;
        assert_eq!(s.stream.state(), StreamState::Restarting, "a new transmitter takes the new sound");
        assert_eq!(s.transmitter.as_ref().unwrap().sounds.lock().unwrap()[0].microphone, !page.microphone);
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn configure_with_a_gone_window_is_refused_not_turned_into_a_monitor() {
        let env = env("gone");
        let mut s = session(&env);
        let before = s.on_air.config().clone();
        let gone = StreamConfig { source: Source::Window { id: "0xDEAD".into() }, ..before.clone() };
        s.command(Command::Configure(gone)).await;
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
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = Some(Inventory { windows: vec![], quit: None, ..inventory() }));
        s.command(Command::Start).await;
        crate::platform::testing::LISTED.with(|l| *l.borrow_mut() = None);
        assert_eq!(s.inventory.quit, Some(true), "a refresh keeps the page's quit");
        assert!(s.transmitter.is_none(), "no FFmpeg for a window that is gone");
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Error, Some(SOURCE_GONE)));
        assert!(s.inventory.windows.is_empty(), "the page gets the new list");
        // Picking a listed source again ends the refusal; Start then goes.
        let monitor = StreamConfig { source: Source::Monitor { index: 0 }, ..s.on_air.config().clone() };
        s.command(Command::Configure(monitor)).await;
        s.command(Command::Start).await;
        assert_eq!((s.stream.state(), s.stream.message()), (StreamState::Restarting, None));
        assert_eq!(s.transmitter.as_ref().map(|t| t.source.clone()), Some(Source::Monitor { index: 0 }));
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
        assert_eq!(s.snapshot().warnings, vec!["w".to_string()], "still the failed attempt's: the page reads its side in them");
        s.on_status(Status::Streaming(Codec::H264));
        assert_eq!(s.stream.message(), None, "streaming again clears the error");
        s.on_status(Status::Stopped);
        assert_eq!((s.stream.state(), s.stream.codec()), (StreamState::Stopped, None));
    }

    #[tokio::test]
    async fn the_preview_follows_the_source_and_pauses_while_it_is_gone() {
        let env = env("thumbs");
        let mut s = session(&env);
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "the window hidden");
        s.command(Command::Visible(true)).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&s.on_air.config().source), "shown: the config's source");
        let window = Source::Window { id: s.inventory.windows[0].id.clone() };
        s.command(Command::Configure(StreamConfig { source: window.clone(), ..s.on_air.config().clone() })).await;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&window), "another source: the new one");
        let windows = std::mem::take(&mut s.inventory.windows);
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), None, "a source gone from the inventory");
        s.inventory.windows = windows;
        s.follow_thumbnails().await;
        assert_eq!(s.thumbnails.source(), Some(&window));
    }

    #[tokio::test]
    async fn a_refused_configure_pauses_the_thumbnail_until_a_valid_one() {
        let env = env("thumbs-gone");
        let mut s = session(&env);
        s.command(Command::Visible(true)).await;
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
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn every_still_reaches_the_window() {
        let env = env("stills");
        let (mut s, mut events) = session_with_events(&env);
        let still = Still { source: s.on_air.config().source.clone(), jpeg: Some(Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9])), at: 0 };
        s.thumbnails.slot.send_replace(Some(still.clone()));
        s.forward_still();
        assert_eq!(events.try_recv(), Ok(control::Event::Thumbnail(still.clone())));
        s.on_status(Status::Streaming(Codec::H264));
        s.thumbnails.slot.send_replace(Some(still.clone()));
        s.forward_still();
        assert_eq!(events.try_recv(), Ok(control::Event::Thumbnail(still)), "on air too");
    }

    #[tokio::test]
    async fn publish_tells_only_what_changed() {
        let env = env("publish");
        let (mut s, mut events) = session_with_events(&env);
        s.publish();
        assert!(matches!(events.try_recv(), Ok(control::Event::Inventory(_))));
        assert!(matches!(events.try_recv(), Ok(control::Event::State(State { state: StreamState::Stopped, .. }))));
        assert!(matches!(events.try_recv(), Ok(control::Event::Count(HostCount { watching: 0, .. }))), "nobody yet");
        assert!(matches!(events.try_recv(), Ok(control::Event::Viewers { viewers }) if viewers.is_empty()));
        assert!(events.try_recv().is_err());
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

    /// Encode on (issue #135), at the session: one Restart, on the CPU's encoder, and an advice that promises
    /// only what the CPU makes and still says who lacks the GPU's codecs, whatever order they are listed in.
    #[tokio::test]
    async fn on_the_cpu_the_advice_promises_h264_and_still_says_who_lacks_the_gpus_codecs() {
        let env = env("encode-on");
        let (mut s, mut events) = session_with_events(&env);
        s.inventory.encoders.reverse();
        let ana = room::Declared { tab: "a".into(), name: "Ana".into(), codecs: vec![Codec::H264], whep_failed: false, network_failure: false, path_failure: false, watching: true };
        let mut advice = |s: &mut App<'_, TestPlatform>| {
            s.publish();
            let mut last = None;
            while let Ok(event) = events.try_recv() {
                if let control::Event::Count(count) = event {
                    last = Some(count.advice);
                }
            }
            last.expect("a new count")
        };
        let bia = room::Declared { tab: "b".into(), name: "Bia".into(), codecs: vec![Codec::Av1, Codec::H264], ..ana.clone() };
        let lacks = |codec, names: &[&str]| crate::protocol::Blocked { codec, names: names.iter().map(|n| n.to_string()).collect() };
        s.command(Command::Room(vec![bia.clone()])).await;
        s.command(Command::Start).await;
        s.on_status(Status::Streaming(Codec::Av1));
        let on_gpu = advice(&mut s);
        assert_eq!((on_gpu.blocked, on_gpu.best_common), (vec![lacks(Codec::H265, &["Bia"])], Some(Codec::Av1)));

        s.command(Command::Configure(StreamConfig { encode_on: crate::protocol::EncodeOn::Cpu, ..s.on_air.config().clone() })).await;
        assert_eq!((s.stream.state(), s.job.stops.load(Ordering::Relaxed)), (StreamState::Restarting, 1), "one Restart");
        s.on_status(Status::Streaming(Codec::H264));
        let on_cpu = advice(&mut s);
        assert_eq!((on_cpu.blocked, on_cpu.best_common), (vec![lacks(Codec::H265, &["Bia"])], Some(Codec::H264)), "AV1 works for Bia, but the CPU doesn't make it");

        s.command(Command::Room(vec![ana, bia])).await;
        let both = advice(&mut s);
        assert_eq!((both.blocked, both.best_common), (vec![lacks(Codec::Av1, &["Ana"]), lacks(Codec::H265, &["Ana", "Bia"])], Some(Codec::H264)), "best first: the page predicts the way back to the GPU with it");
        s.stop_stream().await;
    }

    /// Encode on (issue #135): a GPU encoder that can't start never moves the Stream to the CPU by itself.
    #[tokio::test]
    async fn an_encoder_that_cant_start_leaves_the_error_and_the_side() {
        use crate::protocol::EncodeOn;
        let env = env("encoder-failed");
        let mut s = session(&env);
        assert!(s.inventory.encoders.iter().any(|e| e.cpu), "the CPU is there to move to");
        s.command(Command::Start).await;
        s.transmitter_status(Status::Error("FFmpeg failed: [av1_nvenc @ 0x1] OpenEncodeSessionEx failed".into())).await;
        assert_eq!((s.stream.state(), s.on_air.config().encode_on), (StreamState::Error, EncodeOn::Gpu));
        let ana = room::Declared { tab: "a".into(), name: "Ana".into(), codecs: vec![Codec::H264], whep_failed: false, network_failure: false, path_failure: false, watching: true };
        s.command(Command::Room(vec![ana])).await;
        assert_eq!((s.stream.state(), s.on_air.config().encode_on), (StreamState::Error, EncodeOn::Gpu), "nor for the Audience: stopped until a Start");
        s.stop_stream().await;
    }

    #[tokio::test]
    async fn a_configure_from_stdin_is_reconciled() {
        // A stdin configure is checked by nobody else: the session's reconcile keeps FFmpeg's
        // inputs valid, as for a saved config.
        let env = env("configure-unchecked");
        let mut s = session(&env);
        let odd = StreamConfig { resolution: 900, fps: 144, bitrate_kbps: 50_000, bitrate_from_table: false, ..s.on_air.config().clone() };
        s.command(Command::Configure(odd)).await;
        assert_eq!((s.on_air.config().resolution, s.on_air.config().fps, s.on_air.config().bitrate_from_table), (1080, 60, true));
        assert_eq!(s.on_air.config().bitrate_kbps, crate::bitrate::table(1080, 60, Codec::Av1).unwrap(), "back to the table, of the codec Auto picks");
    }
}
