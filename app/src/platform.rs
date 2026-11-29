//! Windows's side of app-core (shared-core spec 4): `Windows` implements its `Platform`, and this
//! crate's `Job`, `Transmitter`, `Thumbnails` and `ui` implement the traits the core calls. The
//! impls forward to those modules; only the MediaMTX process calls (`Job`) live here.
use crate::global_hotkey::GlobalHotkey;
use crate::job::Job;
use crate::thumbnail::Thumbnails;
use crate::transmitter::process::CREATE_NO_WINDOW;
use crate::transmitter::{Settings, Status, Transmitter};
use crate::{chime, console, inventory, net, restart, ui, window};
use screen_share_core::chime::Tone;
use screen_share_core::on_air::Sound;
use screen_share_core::replay::LocalTime;
pub use screen_share_core::platform::Platform;
use screen_share_core::platform::{self as shared, Failed, Slot};
use screen_share_core::protocol::{Codec, Encoder, Inventory, Source, StreamConfig, StreamState};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use sysinfo::{Pid, ProcessRefreshKind, RefreshKind, System};
use tokio::sync::mpsc;

pub struct Windows;

impl Platform for Windows {
    type Job = Job;
    type Transmitter = Transmitter;
    type Thumbnails = Thumbnails;
    type Hotkey = GlobalHotkey;
    const OS: &'static str = restart::OS;
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");
    const DEFAULT_EXCLUSIONS: &'static [&'static str] = &inventory::DEFAULT_EXCLUSIONS;

    fn refresh_inventory(previous: &Inventory) -> impl Future<Output = Inventory> + Send {
        inventory::refresh(previous)
    }

    /// Every process with a known exe path, the newest started first (issue #94).
    fn running_programs() -> impl Future<Output = Vec<String>> + Send {
        async {
            tokio::task::spawn_blocking(|| {
                let kind = ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::OnlyIfNotSet);
                let system = System::new_with_specifics(RefreshKind::nothing().with_processes(kind));
                let mut running: Vec<_> = system.processes().values().filter_map(|p| Some((p.start_time(), p.exe()?.to_string_lossy().into_owned()))).collect();
                running.sort_by(|a, b| b.0.cmp(&a.0));
                running.into_iter().map(|(_, exe)| exe).collect()
            })
            .await
            .unwrap_or_default()
        }
    }

    fn apply_update(exe: &Path, new: &Path) -> Failed {
        restart::apply(exe, new)
    }

    /// The exe itself: the update replaces it in place (auto-update spec 4.4).
    fn update_target(exe: &Path) -> PathBuf {
        exe.to_path_buf()
    }

    fn lan_interfaces() -> Option<Vec<String>> {
        net::lan_interfaces()
    }

    fn copy_text(text: &str) -> bool {
        window::copy_text(text)
    }

    fn open_url(url: &str) {
        console::open_browser(url)
    }

    fn local_time() -> LocalTime {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        LocalTime { year: t.wYear.into(), month: t.wMonth.into(), day: t.wDay.into(), hour: t.wHour.into(), minute: t.wMinute.into(), second: t.wSecond.into() }
    }

    /// On the default output, at the Chime's half volume; under a monitor Source it goes on air like
    /// the Chime (Rafael, 2026-10-31).
    fn play_tone(tone: Tone) {
        chime::play(tone, 0.5)
    }

    fn pick_folder(start: &Path) -> Option<PathBuf> {
        crate::folder_picker::pick(start)
    }

    fn register_hotkey(combo: screen_share_core::hotkey::Combo, fired: mpsc::UnboundedSender<()>) -> Option<GlobalHotkey> {
        GlobalHotkey::register(combo, fired)
    }

    fn ui() -> &'static dyn shared::Ui {
        &Ui
    }
}

impl shared::Job for Job {
    fn prepare(command: &mut tokio::process::Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    fn assign(&self, child: &tokio::process::Child) -> std::io::Result<()> {
        // The inherent `Job::assign` (windows::core::Result); the message reads the same.
        Job::assign(self, child).map_err(std::io::Error::other)
    }

    fn alive(pid: u32) -> bool {
        let system = System::new_with_specifics(RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing()));
        system.process(Pid::from_u32(pid)).is_some()
    }

    /// The Job killed it with the app.
    fn kill_if_ours(_pid: u32, _yml: &Path) {}
}

impl shared::Transmitter<Windows> for Transmitter {
    fn start(settings: Arc<Settings>, job: Arc<Job>, config: StreamConfig, sound: Sound, encoder: Encoder, status: mpsc::UnboundedSender<Status>) -> Self {
        Transmitter::start(settings, job, config, sound, encoder, status)
    }

    fn set_audio(&self, sound: &Sound) -> bool {
        Transmitter::set_audio(self, sound)
    }

    fn set_bitrate(&self, kbps: u32) -> bool {
        Transmitter::set_bitrate(self, kbps)
    }

    fn stop(self) -> impl Future<Output = ()> + Send {
        Transmitter::stop(self)
    }
}

impl shared::Thumbnails<Windows> for Thumbnails {
    fn new(ffmpeg: PathBuf, job: Arc<Job>) -> (Self, Slot) {
        Thumbnails::new(ffmpeg, job)
    }

    fn source(&self) -> Option<&Source> {
        Thumbnails::source(self)
    }

    fn want(&mut self, wanted: Option<Source>) -> impl Future<Output = ()> + Send {
        Thumbnails::want(self, wanted)
    }
}

/// The console or the window (`ui`), for the core.
pub struct Ui;

impl shared::Ui for Ui {
    fn step(&self, text: &str) {
        ui::step(text)
    }

    fn ok(&self, text: &str) {
        ui::ok(text)
    }

    fn warn(&self, text: &str) {
        ui::warn(text)
    }

    fn prompt(&self, label: &str) {
        ui::prompt(label)
    }

    fn download(&self, version: &str, percent: u8) {
        ui::download(version, percent)
    }

    fn ask_update(&self, current: &str, available: &str) -> bool {
        ui::ask_update(current, available)
    }

    fn status(&self, state: StreamState, streamed: bool, codec: Option<Codec>, config: &StreamConfig, message: Option<&str>) {
        ui::status(state, streamed, codec, config, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, restore};

    /// What `main.rs` gives a session with no saved config.
    #[test]
    fn a_fresh_config_on_windows_leaves_discord_and_spotify_out() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json")).unwrap();
        let inventory: Inventory = serde_json::from_str(&text).unwrap();
        assert_eq!(restore(&AppConfig::default(), &inventory, Windows::DEFAULT_EXCLUSIONS).exclusions, ["Discord.exe", "Spotify.exe"]);
    }

    /// Orphan cleanup (`direct::clean_orphans`) must never take a running app for dead.
    #[test]
    fn this_app_is_alive_and_an_ended_process_is_not() {
        assert!(<Job as shared::Job>::alive(std::process::id()));
        let mut ended = std::process::Command::new("cmd.exe").args(["/c", "exit"]).spawn().unwrap();
        ended.wait().unwrap();
        // Checked before `ended` is dropped: the open handle keeps Windows from reusing the PID (reused,
        // it can belong to a running process of another test, as CI showed).
        assert!(!<Job as shared::Job>::alive(ended.id()));
    }

    /// Direct's MediaMTX gets no console window and goes with the app: the Job's handle closes,
    /// its process ends.
    #[tokio::test]
    async fn a_process_assigned_through_the_trait_ends_with_the_job() {
        let job = Job::new().unwrap();
        let mut command = tokio::process::Command::new("ping");
        command.args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null());
        <Job as shared::Job>::prepare(&mut command);
        let mut child = command.spawn().unwrap();
        shared::Job::assign(&job, &child).unwrap();
        drop(job);
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await;
        assert!(ended.is_ok(), "the Job's close killed it");
    }
}
