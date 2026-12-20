//! The boundary between the shared app and each OS (spec 2026-10-10-shared-core-design.md, 4).
//! The App implements `Platform` once, in `app/src/platform.rs` (`Windows`), and the tests in
//! `platform/testing.rs`; the core reaches processes, capture, the network adapters, the update's
//! swap and the terminal or window only through it.
use crate::on_air::Sound;
use crate::preview::Still;
use crate::chime::Tone;
use crate::hotkey::Combo;
use crate::protocol::{Codec, Encoder, Inventory, Source, StreamConfig, StreamState};
use crate::replay::LocalTime;
use crate::transmitter::{Settings, Status};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{mpsc, watch};

/// The preview's latest still, filled by the OS's capture (spec 2026-10-10-app-host-window 5.4).
pub type Slot = watch::Receiver<Option<Still>>;

/// What `Platform::apply_update` returns when it returns at all.
#[derive(Debug, PartialEq)]
pub enum Failed {
    /// Nothing changed at the exe's path.
    Untouched(String),
    /// The new version is on disk; this process could not restart into it.
    Swapped(String),
}

pub trait Platform: 'static {
    type Job: Job;
    type Transmitter: Transmitter<Self>;
    type Thumbnails: Thumbnails<Self>;
    /// A combination held for the Replay; dropping it gives the combination back to the OS.
    type Hotkey: Send;
    /// The update manifest this OS reads, `version-<OS>.json`: "windows".
    const OS: &'static str;
    /// The OS crate's `env!("CARGO_PKG_VERSION")`: app-core's own version is never the app's.
    const VERSION: &'static str;
    /// What a fresh config leaves out of the stream's sound (`config::default_config`).
    const DEFAULT_EXCLUSIONS: &'static [&'static str];
    /// Monitors, windows and apps again; the encoders stay (probing competes with the stream for the GPU).
    fn refresh_inventory(previous: &Inventory) -> impl Future<Output = Inventory> + Send;
    /// Swaps the update's `files` in (`update::swap`: the App at `exe` and its sibling) and
    /// restarts `exe` into the new version. Returns only on failure.
    fn apply_update(exe: &Path, files: &[crate::update::Swap]) -> Failed;
    /// What an update replaces: the exe, with its sibling beside it. The download and the old
    /// copies sit beside them.
    fn update_target(exe: &Path) -> PathBuf;
    /// The addresses of the adapters the media hub offers Viewers (`media::Settings::local`): the
    /// PC's real network, IPv4 and IPv6; `None` = unknown, then the address its default route leaves from.
    fn lan_addresses() -> Option<Vec<std::net::IpAddr>>;
    /// Puts `text` on the clipboard; true only when it took it ("Copied ✓" shows only then).
    fn copy_text(text: &str) -> bool;
    /// The Broadcaster's clock, for a Clip's name.
    fn local_time() -> LocalTime;
    /// One sound from the App, with no browser tab needed: a save's result (issue #48).
    fn play_tone(tone: Tone);
    /// The OS's native folder picker, opened at `start` when it exists. `None`: cancelled, or it could
    /// not open. Blocks until the Broadcaster answers: call it on a thread of its own.
    fn pick_folder(start: &Path) -> Option<PathBuf>;
    /// Takes `combo` from the OS, system-wide, a fullscreen game included; `fired` hears each press.
    /// `None`: the OS refused it (another app holds it, or this mode of the app can't).
    fn register_hotkey(combo: Combo, fired: mpsc::UnboundedSender<()>) -> Option<Self::Hotkey>;
    fn ui() -> &'static dyn Ui;
}

/// The process side of the programs the App starts (FFmpeg).
pub trait Job: Send + Sync {
    /// Before the spawn. Windows: no console window.
    fn prepare(command: &mut tokio::process::Command);
    /// After the spawn. Windows: into the Job Object, which kills it with the app.
    fn assign(&self, child: &tokio::process::Child) -> std::io::Result<()>;
}

/// The stream: capture, audio and FFmpeg, supervised and restarted (each OS's `transmitter`).
pub trait Transmitter<P: Platform + ?Sized>: Sized {
    /// `sound`: what the Stream hears, as On air decided it (never read from `config`).
    fn start(settings: Arc<Settings>, job: Arc<P::Job>, config: StreamConfig, sound: Sound, encoder: Encoder, status: mpsc::UnboundedSender<Status>) -> Self;
    /// A new sound on the air. False: this transmitter can't, and the stream restarts.
    fn set_audio(&self, sound: &Sound) -> bool;
    /// The bitrate on the air, inside the running FFmpeg (a Reconfigure, ADR 0013). True: it will
    /// try, and the outcome comes back as `Status::Bitrate` or `Status::BitrateFailed`. False: this
    /// transmitter can't (an encoder outside the "reconfigures" set), and the stream restarts.
    fn set_bitrate(&self, kbps: u32) -> bool;
    /// A keyframe on the air, asked of the running FFmpeg's control channel (the media hub's
    /// coalesced requests: a Viewer joined, a PLI, a FIR). The FFmpeg pinned before the `keyframe`
    /// command answers `error`: then this is a no-op for good, the GOP's keyframes (every 2 s) serve
    /// the Viewers, and nothing else is touched. False: there is nothing to ask (no FFmpeg running).
    fn request_keyframe(&self) -> bool;
    /// Stops it and waits until its FFmpeg is gone.
    fn stop(self) -> impl Future<Output = ()> + Send;
}

/// The host thumbnail's capture (spec 2026-10-09-host-thumbnail 5).
pub trait Thumbnails<P: Platform + ?Sized>: Sized {
    fn new(ffmpeg: PathBuf, job: Arc<P::Job>) -> (Self, Slot);
    /// The source being captured.
    fn source(&self) -> Option<&Source>;
    /// Captures `wanted`, or nothing; a change stops the old capture before anything starts.
    fn want(&mut self, wanted: Option<Source>) -> impl Future<Output = ()> + Send;
}

/// The terminal or the window: what the session loop and the updater tell the broadcaster.
pub trait Ui: Sync {
    fn step(&self, text: &str);
    fn ok(&self, text: &str);
    fn warn(&self, text: &str);
    fn prompt(&self, label: &str);
    fn download(&self, version: &str, percent: u8);
    /// The update's consent. Blocking: call through spawn_blocking.
    fn ask_update(&self, current: &str, available: &str) -> bool;
    /// Shows `ui_text::status_text`'s line for these.
    fn status(&self, state: StreamState, streamed: bool, codec: Option<Codec>, config: &StreamConfig, message: Option<&str>);
}

#[cfg(test)]
pub(crate) mod testing;
