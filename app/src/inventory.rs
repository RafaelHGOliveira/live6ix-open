//! Inventory (spec 3.1): monitors, windows, apps with audio, microphone, process loopback and
//! encoders tested on the real path. Stays in memory; never logged.
use crate::audio::engine;
use crate::encoders::{CANDIDATES, Candidate, probe_args, should_probe};
use crate::job::Job;
use crate::protocol::{App, Codec, Encoder, Inventory, Microphone, Monitor, Source, Window};
use crate::transmitter::process::CREATE_NO_WINDOW;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

/// Excluded in a new config (chat and music the host hears but rarely streams); unchecking them is
/// saved like any other change.
pub const DEFAULT_EXCLUSIONS: [&str; 2] = ["Discord.exe", "Spotify.exe"];

pub fn format_hwnd(hwnd: isize) -> String {
    format!("0x{:08X}", hwnd)
}

pub fn clean_title(title: &str) -> String {
    let replaced: String = title.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    replaced.trim().chars().take(200).collect()
}

pub fn apps_from(sessions: &[(u32, String)], own_pid: u32) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut apps: Vec<App> = sessions
        .iter()
        .filter(|(pid, _)| *pid != own_pid)
        .filter(|(_, exe)| seen.insert(exe.to_lowercase()))
        .map(|(_, exe)| App { exe: exe.clone(), name: exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(exe).to_string() })
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.truncate(200);
    apps
}

/// "\\.\DISPLAY1" → friendly name ("27QHD240"), from DisplayConfig.
fn display_names() -> HashMap<String, String> {
    let mut names = HashMap::new();
    let (mut path_count, mut mode_count) = (0u32, 0u32);
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count).is_err() {
            return names;
        }
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    unsafe {
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut path_count, paths.as_mut_ptr(), &mut mode_count, modes.as_mut_ptr(), None).is_err() {
            return names;
        }
    }
    for path in &paths[..path_count as usize] {
        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        target.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        target.header.adapterId = path.targetInfo.adapterId;
        target.header.id = path.targetInfo.id;
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        source.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        source.header.adapterId = path.sourceInfo.adapterId;
        source.header.id = path.sourceInfo.id;
        unsafe {
            DisplayConfigGetDeviceInfo(&mut target.header);
            DisplayConfigGetDeviceInfo(&mut source.header);
        }
        let friendly = String::from_utf16_lossy(&target.monitorFriendlyDeviceName).trim_end_matches('\0').to_string();
        let gdi = String::from_utf16_lossy(&source.viewGdiDeviceName).trim_end_matches('\0').to_string();
        if !friendly.is_empty() {
            names.insert(gdi, friendly);
        }
    }
    names
}

unsafe extern "system" fn on_monitor(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<(String, i32, i32)>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        let _ = GetMonitorInfoW(monitor, &mut info as *mut _ as *mut _);
    }
    let r = info.monitorInfo.rcMonitor;
    let device = String::from_utf16_lossy(&info.szDevice).trim_end_matches('\0').to_string();
    list.push((device, r.right - r.left, r.bottom - r.top));
    TRUE
}

/// Same order as gfxcapture's `monitor_idx` (checked 2026-10-04: idx 0 = 2560×1440, idx 1 = portrait).
fn monitors() -> Vec<Monitor> {
    let mut list: Vec<(String, i32, i32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(on_monitor), LPARAM(&mut list as *mut _ as isize));
    }
    let names = display_names();
    list.into_iter()
        .enumerate()
        .take(16)
        .map(|(i, (device, width, height))| Monitor {
            index: i as u32,
            name: names.get(&device).cloned().unwrap_or_else(|| format!("Display {}", i + 1)),
            width,
            height,
        })
        .collect()
}

/// Alt-Tab's rule: a tool window is not one a person picks (Windows 11's taskbar Start button,
/// "Iniciar", is a visible 48×40 one that never streams), unless it asks for a taskbar button.
fn pickable(ex_style: u32) -> bool {
    ex_style & WS_EX_TOOLWINDOW.0 == 0 || ex_style & WS_EX_APPWINDOW.0 != 0
}

unsafe extern "system" fn on_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<(isize, String, u32)>) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || !pickable(unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32) {
        return TRUE;
    }
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
    }
    let mut buffer = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if n > 0 && cloaked == 0 {
        list.push((hwnd.0 as isize, String::from_utf16_lossy(&buffer[..n as usize]), pid));
    }
    TRUE
}

/// The window handle a `Source::Window` id (`0x` and hex) names.
pub fn hwnd(id: &str) -> Option<HWND> {
    isize::from_str_radix(id.trim_start_matches("0x"), 16).ok().map(|raw| HWND(raw as *mut _))
}

/// Pixels of the monitor or window right now (the window as drawn, in physical pixels); None
/// when it is gone.
pub fn source_size(source: &Source) -> Option<(u32, u32)> {
    let (w, h) = match source {
        Source::Monitor { index } => monitors().into_iter().find(|m| m.index == *index).map(|m| (m.width, m.height))?,
        Source::Window { id } => {
            let hwnd = hwnd(id)?;
            let mut r = RECT::default();
            unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32) }.ok()?;
            (r.right - r.left, r.bottom - r.top)
        }
        // The session captures a game as one of its windows (app-core `games`).
        Source::Game { .. } => return None,
    };
    Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

/// The executable a window is listed under: its process's, except a Microsoft Store (UWP) app's
/// frame, owned by ApplicationFrameHost.exe, goes under the app drawing inside it (the first
/// process among `child_pids`, the frame's child windows' owners, that isn't the frame host).
/// A suspended app's CoreWindow leaves the frame: the frame host it stays.
fn window_exe(pid: u32, exe_of: &HashMap<u32, String>, child_pids: impl FnOnce() -> Vec<u32>) -> String {
    let exe = exe_of.get(&pid).cloned().unwrap_or_default();
    if !exe.eq_ignore_ascii_case("ApplicationFrameHost.exe") {
        return exe;
    }
    child_pids().into_iter().filter(|p| *p != pid).find_map(|p| exe_of.get(&p).cloned()).unwrap_or(exe)
}

unsafe extern "system" fn on_child(hwnd: HWND, data: LPARAM) -> BOOL {
    let pids = unsafe { &mut *(data.0 as *mut Vec<u32>) };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pids.push(pid);
    TRUE
}

/// Owners of a window's child windows (a UWP frame's CoreWindow is the app's).
fn child_pids(hwnd: isize) -> Vec<u32> {
    let mut pids: Vec<u32> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(HWND(hwnd as *mut _)), Some(on_child), LPARAM(&mut pids as *mut _ as isize));
    }
    pids
}

fn windows(exe_of: &HashMap<u32, String>) -> Vec<Window> {
    let mut list: Vec<(isize, String, u32)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(on_window), LPARAM(&mut list as *mut _ as isize));
    }
    let own = std::process::id();
    list.into_iter()
        .filter(|(_, _, pid)| *pid != own)
        .filter_map(|(hwnd, title, pid)| {
            let exe = window_exe(pid, exe_of, || child_pids(hwnd));
            let title = clean_title(&title);
            let desktop = exe.eq_ignore_ascii_case("explorer.exe") && title == "Program Manager";
            (!title.is_empty() && !desktop).then(|| Window { id: format_hwnd(hwnd), title, exe })
        })
        .take(500)
        .collect()
}

/// The inventory's microphones (LIMITS.md): ids up to 256 chars, the first 32, names cleaned like
/// window titles; no name reads `Microphone`, and a repeated one gets " (2)", " (3)"… so the host
/// page's select can show the names as they come (spec 2026-10-13-microphone-choice 3).
fn microphones_from(raw: Vec<(String, String)>) -> Vec<Microphone> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    raw.into_iter()
        .filter(|(id, _)| !id.is_empty() && id.chars().count() <= 256)
        .take(32)
        .map(|(id, name)| {
            let name = Some(clean_title(&name)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Microphone".into());
            let count = seen.entry(name.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                return Microphone { id, name };
            }
            let suffix = format!(" ({count})");
            let name: String = name.chars().take(200 - suffix.chars().count()).chain(suffix.chars()).collect();
            Microphone { id, name }
        })
        .collect()
}

struct Lists {
    monitors: Vec<Monitor>,
    windows: Vec<Window>,
    apps: Vec<App>,
    microphone: bool,
    microphones: Option<Vec<Microphone>>,
    process_loopback: bool,
}

fn lists() -> Lists {
    let procs = engine::processes();
    let exe_of: HashMap<u32, String> = procs.iter().map(|(pid, p)| (*pid, p.exe.clone())).collect();
    let sessions: Vec<(u32, String)> = engine::pids_with_audio()
        .into_iter()
        .filter_map(|pid| exe_of.get(&pid).map(|exe| (pid, exe.clone())))
        .collect();
    Lists {
        monitors: monitors(),
        windows: windows(&exe_of),
        apps: apps_from(&sessions, std::process::id()),
        microphone: engine::microphone_available(),
        microphones: engine::microphones().map(microphones_from),
        process_loopback: engine::process_loopback_available(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Passed,
    /// FFmpeg exited with an error (or never started).
    Failed,
    /// No answer in 10 s.
    TimedOut,
}

/// In the Job too: a probe outliving a killed app would keep capturing monitor 0.
async fn probe(ffmpeg: &Path, candidate: &Candidate, latency: bool, job: &Job) -> Probe {
    let child = tokio::process::Command::new(ffmpeg)
        .args(probe_args(candidate.encoder, candidate.codec, latency))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else { return Probe::Failed };
    if job.assign(&child).is_err() {
        return Probe::Failed;
    }
    match tokio::time::timeout(Duration::from_secs(10), child.wait()).await {
        Ok(Ok(s)) if s.success() => Probe::Passed,
        Ok(_) => Probe::Failed,
        Err(_) => Probe::TimedOut,
    }
}

/// PCI vendor ids of the hardware (non-software) DXGI adapters; empty when they can't be listed
/// (the factory fails, or it lists none: then nothing is known and every vendor is probed).
fn adapter_vendor_ids() -> Vec<u32> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return Vec::new() };
    let mut ids = Vec::new();
    // EnumAdapters1 ends with DXGI_ERROR_NOT_FOUND; any other error ends the listing the same way.
    for i in 0.. {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else { continue };
        // The Microsoft Basic Render Driver (0x1414) is a software adapter.
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            ids.push(desc.VendorId);
        }
    }
    ids
}

/// Encoder vendors (as `encoders::vendor` names them) with no adapter among `adapters`' PCI vendor
/// ids: NVIDIA 0x10DE, AMD 0x1002 (0x1022, AMD's CPU id, for the APUs that report it), Intel 0x8086.
/// Probing one starts an FFmpeg that takes 1 to 2.3 s to fail. No ids (adapters unknown) skips nothing.
pub fn absent_vendors(ids: &[u32]) -> HashSet<&'static str> {
    if ids.is_empty() {
        return HashSet::new();
    }
    [("nvenc", &[0x10DE][..]), ("amf", &[0x1002, 0x1022][..]), ("qsv", &[0x8086][..])]
        .into_iter()
        .filter(|(_, pci)| !ids.iter().any(|id| pci.contains(id)))
        .map(|(vendor, _)| vendor)
        .collect()
}

/// Each candidate through the stream's own chain, except the vendors in `absent` (no adapter of
/// theirs: `absent_vendors`). AMF and QSV are tried again without their latency flags, and one
/// that passes only that way is kept and listed; a vendor whose H.264 fails both ways is skipped
/// (spec 2026-10-07 4.2). NVENC has no retry: R10 proves its flags. Only an exit is retried: a
/// probe that hung already cost 10 s and says nothing about the flags.
pub async fn probe_all(absent: HashSet<&'static str>, mut probe: impl AsyncFnMut(&Candidate, bool) -> Probe) -> (Vec<Encoder>, Vec<String>) {
    let mut failed: HashSet<&str> = absent;
    let mut approved = Vec::new();
    let mut without_flags = Vec::new();
    for candidate in CANDIDATES.iter() {
        if !should_probe(candidate, &failed) {
            continue;
        }
        let retry = matches!(crate::encoders::vendor(candidate.encoder), "amf" | "qsv");
        let first = probe(candidate, true).await;
        let ok = if first == Probe::Passed {
            true
        } else if retry && first == Probe::Failed && probe(candidate, false).await == Probe::Passed {
            without_flags.push(candidate.encoder.to_string());
            true
        } else {
            false
        };
        if ok {
            approved.push(Encoder { codec: candidate.codec, encoder: candidate.encoder.to_string(), reconfigures: crate::encoders::reconfigures(candidate.encoder) });
        } else if candidate.codec == Codec::H264 {
            failed.insert(crate::encoders::vendor(candidate.encoder));
        }
    }
    (approved, without_flags)
}

pub async fn collect(ffmpeg: &Path, job: &Job) -> Inventory {
    let (l, adapters) = tokio::task::spawn_blocking(|| (lists(), adapter_vendor_ids())).await.expect("inventory thread");
    let absent = absent_vendors(&adapters);
    let (encoders, without_flags) = probe_all(absent, async |c: &Candidate, latency: bool| probe(ffmpeg, c, latency, job).await).await;
    crate::encoders::set_without_latency_flags(without_flags);
    Inventory { monitors: l.monitors, windows: l.windows, games: vec![], apps: l.apps, encoders, microphone: l.microphone, process_loopback: l.process_loopback, microphones: l.microphones, direct: None, quit: None, replay: None }
}

/// "Refresh lists": monitors, windows and apps again; encoders stay (probing competes with the stream for the GPU).
pub async fn refresh(previous: &Inventory) -> Inventory {
    let l = tokio::task::spawn_blocking(lists).await.expect("inventory thread");
    Inventory {
        monitors: l.monitors,
        windows: l.windows,
        games: vec![],
        apps: l.apps,
        encoders: previous.encoders.clone(),
        microphone: l.microphone,
        process_loopback: l.process_loopback,
        microphones: l.microphones.or_else(|| previous.microphones.clone()),
        direct: previous.direct,
        quit: None,
        replay: previous.replay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hwnd_is_hex_with_8_digits() {
        assert_eq!(format_hwnd(0xA12F4), "0x000A12F4");
        assert_eq!(format_hwnd(0x1_2345_6789), "0x123456789");
    }

    #[test]
    fn tool_windows_are_not_listed_unless_they_ask_for_a_taskbar_button() {
        assert!(!pickable(0x0008_0088)); // the Start button: layered, topmost, tool window
        assert!(pickable(0x0020_0100)); // Edge, Windows Terminal
        assert!(pickable(WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0));
    }

    #[test]
    fn titles_lose_control_characters_and_are_cut_on_a_char_boundary() {
        assert_eq!(clean_title("  Notes\t— draft\u{7}  "), "Notes — draft");
        let long = "🎮".repeat(300);
        let cut = clean_title(&long);
        assert_eq!(cut.chars().count(), 200);
        assert!(serde_json::to_string(&cut).is_ok());
    }

    #[test]
    fn a_frame_host_window_is_listed_under_the_app_inside_it() {
        let exe_of = HashMap::from([(10, "ApplicationFrameHost.exe".to_string()), (20, "Microsoft.Media.Player.exe".to_string())]);
        // The frame's own children (title bar) come first, the app's CoreWindow after.
        assert_eq!(window_exe(10, &exe_of, || vec![10, 20]), "Microsoft.Media.Player.exe");
        assert_eq!(window_exe(10, &HashMap::from([(10, "applicationframehost.exe".to_string()), (20, "Calc.exe".to_string())]), || vec![20]), "Calc.exe");
    }

    #[test]
    fn a_frame_host_window_with_no_app_inside_stays_the_frame_host() {
        // A suspended UWP app's CoreWindow leaves the frame; an unknown pid (gone) names nothing.
        let exe_of = HashMap::from([(10, "ApplicationFrameHost.exe".to_string())]);
        assert_eq!(window_exe(10, &exe_of, Vec::new), "ApplicationFrameHost.exe");
        assert_eq!(window_exe(10, &exe_of, || vec![10, 30]), "ApplicationFrameHost.exe");
    }

    #[test]
    fn other_windows_keep_their_own_executable_and_their_children_are_not_looked_at() {
        let exe_of = HashMap::from([(10, "vlc.exe".to_string()), (20, "helper.exe".to_string())]);
        assert_eq!(window_exe(10, &exe_of, || panic!("children listed for a plain window")), "vlc.exe");
        assert_eq!(window_exe(99, &exe_of, || panic!("children listed for an unknown process")), "");
    }

    #[test]
    fn apps_are_unique_by_executable_and_skip_this_process() {
        let list = vec![
            (10, "Discord.exe".to_string()),
            (11, "discord.exe".to_string()),
            (20, "Spotify.exe".to_string()),
            (99, "screen-share.exe".to_string()),
        ];
        let apps = apps_from(&list, 99);
        assert_eq!(
            apps,
            vec![
                App { exe: "Discord.exe".into(), name: "Discord".into() },
                App { exe: "Spotify.exe".into(), name: "Spotify".into() },
            ]
        );
    }

    /// Runs `probe_all` with `outcome(encoder, latency)` standing in for FFmpeg.
    async fn probes(outcome: impl Fn(&str, bool) -> bool) -> (Vec<String>, Vec<String>, Vec<(String, bool)>) {
        probes_with(|e, latency| if outcome(e, latency) { Probe::Passed } else { Probe::Failed }).await
    }

    async fn probes_with(outcome: impl Fn(&str, bool) -> Probe) -> (Vec<String>, Vec<String>, Vec<(String, bool)>) {
        probes_absent(HashSet::new(), outcome).await
    }

    async fn probes_absent(absent: HashSet<&'static str>, outcome: impl Fn(&str, bool) -> Probe) -> (Vec<String>, Vec<String>, Vec<(String, bool)>) {
        let mut calls = Vec::new();
        let (approved, quiet) = probe_all(absent, async |c: &Candidate, latency: bool| {
            calls.push((c.encoder.to_string(), latency));
            outcome(c.encoder, latency)
        })
        .await;
        (approved.into_iter().map(|e| e.encoder).collect(), quiet, calls)
    }

    #[tokio::test]
    async fn a_probe_that_hangs_is_not_tried_again_without_the_flags() {
        // A hung probe already cost 10 s and says nothing about the flags.
        let (approved, quiet, calls) =
            probes_with(|e, _| match e { "libx264" => Probe::Passed, "h264_amf" => Probe::TimedOut, _ => Probe::Failed }).await;
        assert_eq!(approved, vec!["libx264"]);
        assert!(quiet.is_empty());
        assert!(calls.contains(&("h264_amf".into(), true)) && !calls.contains(&("h264_amf".into(), false)), "{calls:?}");
        assert!(calls.contains(&("h264_qsv".into(), false)), "a refusal is still tried without them");
    }

    #[tokio::test]
    async fn an_amf_encoder_that_passes_only_without_latency_flags_is_kept_without_them() {
        let (approved, quiet, calls) = probes(|e, latency| e == "libx264" || (e == "h264_amf" && !latency)).await;
        assert_eq!(approved, vec!["h264_amf", "libx264"]);
        assert_eq!(quiet, vec!["h264_amf"]);
        assert!(calls.contains(&("h264_amf".into(), true)) && calls.contains(&("h264_amf".into(), false)));
    }

    #[tokio::test]
    async fn a_vendor_whose_h264_fails_both_ways_is_skipped() {
        let (approved, quiet, calls) = probes(|e, _| e == "libx264").await;
        assert_eq!(approved, vec!["libx264"]);
        assert!(quiet.is_empty());
        assert!(calls.contains(&("h264_qsv".into(), false)));
        assert!(!calls.iter().any(|(e, _)| e == "hevc_qsv" || e == "av1_qsv" || e == "hevc_amf"));
    }

    #[tokio::test]
    async fn nvenc_is_never_retried_without_its_flags() {
        let (_, _, calls) = probes(|e, _| e == "libx264").await;
        assert!(calls.contains(&("h264_nvenc".into(), true)));
        assert!(!calls.contains(&("h264_nvenc".into(), false)));
    }

    #[test]
    fn a_vendor_with_no_adapter_is_absent() {
        let nvidia_only = absent_vendors(&[0x10DE]);
        assert_eq!(nvidia_only, HashSet::from(["amf", "qsv"]));
        // A laptop's iGPU next to the NVIDIA card: all three present but AMD.
        assert_eq!(absent_vendors(&[0x8086, 0x10DE]), HashSet::from(["amf"]));
        assert_eq!(absent_vendors(&[0x1002]), HashSet::from(["nvenc", "qsv"]));
        assert_eq!(absent_vendors(&[0x1022]), HashSet::from(["nvenc", "qsv"]));
    }

    #[test]
    fn unknown_adapters_skip_nothing() {
        assert!(absent_vendors(&[]).is_empty());
    }

    #[tokio::test]
    async fn an_absent_vendor_is_never_probed() {
        let (approved, _, calls) = probes_absent(absent_vendors(&[0x10DE]), |e, _| if e == "libx264" || e.ends_with("_nvenc") { Probe::Passed } else { Probe::Failed }).await;
        assert_eq!(approved, vec!["h264_nvenc", "hevc_nvenc", "av1_nvenc", "libx264"]);
        assert!(!calls.iter().any(|(e, _)| e.ends_with("_amf") || e.ends_with("_qsv")), "{calls:?}");
    }

    #[test]
    fn microphones_are_cleaned_capped_and_told_apart() {
        let raw: Vec<(String, String)> = (0..40).map(|i| (format!("{{0.0.1.00000000}}.{{{i}}}"), format!("Mic\t{i}\u{7}"))).collect();
        let list = microphones_from(raw);
        assert_eq!(list.len(), 32, "LIMITS.md");
        assert_eq!(list[3], Microphone { id: "{0.0.1.00000000}.{3}".into(), name: "Mic 3".into() });
        let pair = |id: &str, name: &str| (id.to_string(), name.to_string());
        let raw = vec![pair(&"x".repeat(257), "Long"), pair("a", "Headset"), pair("b", "Headset"), pair("c", " \t"), pair("d", &"é".repeat(200)), pair("e", &"é".repeat(200))];
        let list = microphones_from(raw);
        let names: Vec<&str> = list.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names[..3], ["Headset", "Headset (2)", "Microphone"], "a long id is skipped; two alike are told apart; no name");
        assert_eq!(list[4].name.chars().count(), 200, "the suffix fits in the limit");
        assert!(list[4].name.ends_with(" (2)"));
    }
}
