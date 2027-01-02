//! Inventory (spec 3.1): monitors, windows, apps with audio, microphone, process loopback and
//! encoders tested on the real path. Stays in memory; never logged.
use crate::audio::{engine, tree::listed_exe};
use crate::config::connector;
use crate::encoders::{CANDIDATES, Candidate, Chain, probe_args, should_probe};
use crate::job::Job;
use crate::protocol::{App, Codec, Encoder, Inventory, Microphone, Monitor, Source, Window};
use crate::transmitter::process::CREATE_NO_WINDOW;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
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
/// saved like any other change. `Discord.exe` is every Discord build (`tree::listed_exe`).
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
        .map(|(_, exe)| listed_exe(exe))
        .filter(|exe| seen.insert(exe.to_lowercase()))
        .map(|exe| App { exe: exe.to_string(), name: exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(exe).to_string() })
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.truncate(200);
    apps
}

/// "\\.\DISPLAY1" → each screen on it (several when duplicated), from DisplayConfig: its device path
/// (`\\?\DISPLAY#<model>#<connector>#…`, the same after it goes and comes back) and its friendly name
/// ("27QHD240", empty without one), in the paths' order.
fn display_names() -> HashMap<String, Vec<(String, String)>> {
    let mut names: HashMap<String, Vec<(String, String)>> = HashMap::new();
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
        let device = String::from_utf16_lossy(&target.monitorDevicePath).trim_end_matches('\0').to_string();
        if !device.is_empty() {
            names.entry(gdi).or_default().push((device, friendly));
        }
    }
    names.values_mut().for_each(|screens| screens.sort());
    names
}

/// A monitor this run of the App has seen. Its place in `KNOWN` is its `Monitor::index` until the
/// App closes: Windows numbers the ones on now, so when one goes the next takes its number, and a
/// Restart would air a monitor the Broadcaster didn't pick.
#[derive(Default)]
struct Known {
    /// "\\.\DISPLAY1"; empty once another monitor has the name.
    gdi: String,
    /// Its device paths. The first is the screen itself and stays; the others are what a KVM or a wake
    /// made of it, or the screens it was duplicated on when first seen. Empty while DisplayConfig
    /// hasn't told any: the name stands in.
    devices: Vec<String>,
}

static KNOWN: Mutex<Vec<Known>> = Mutex::new(Vec::new());

impl Known {
    /// The screen itself is on a display with the screens `devices`.
    fn is_on(&self, devices: &[&str]) -> bool {
        self.devices.first().is_some_and(|d| devices.contains(&d.as_str()))
    }

    fn has_one_of(&self, devices: &[&str]) -> bool {
        self.devices.iter().any(|d| devices.contains(&d.as_str()))
    }

    /// The display `gdi` with the screens `devices` is this one, still under its name: a screen of
    /// its own on it, or another reading of the same connector. With no paths to go by, the name.
    fn still(&self, gdi: &str, devices: &[&str]) -> bool {
        let same_connector = || self.devices.iter().filter_map(|d| connector(d)).any(|c| devices.iter().any(|d| connector(d) == Some(c)));
        self.gdi == gdi && (self.devices.is_empty() || devices.is_empty() || self.has_one_of(devices) || same_connector())
    }
}

/// The place in `known` of each display on now, given by its name and its screens' device paths. The
/// screen itself decides (of two duplicated, the one under the display's name); Windows can give its
/// name to another. Only then the name, and last any path it has had.
fn places(known: &mut Vec<Known>, displays: &[(&str, Vec<&str>)]) -> Vec<usize> {
    type Rule = fn(&Known, &str, &[&str]) -> bool;
    let rules: [Rule; 4] = [|k, gdi, devices| k.gdi == gdi && k.is_on(devices), |k, _, devices| k.is_on(devices), Known::still, |k, _, devices| k.has_one_of(devices)];
    let mut places: Vec<Option<usize>> = vec![None; displays.len()];
    for rule in rules {
        for (i, (gdi, devices)) in displays.iter().enumerate() {
            if places[i].is_none() {
                places[i] = (0..known.len()).find(|&at| !places.contains(&Some(at)) && rule(&known[at], gdi, devices));
            }
        }
    }
    let places: Vec<usize> = places
        .into_iter()
        .map(|at| {
            at.unwrap_or_else(|| {
                known.push(Known::default());
                known.len() - 1
            })
        })
        .collect();
    for ((gdi, devices), &at) in displays.iter().zip(&places) {
        for k in known.iter_mut().filter(|k| k.gdi == *gdi) {
            k.gdi.clear();
        }
        known[at].gdi = gdi.to_string();
        // A screen it is duplicated onto later is another one: its path isn't kept.
        let keep = devices.len() == 1 || known[at].devices.is_empty();
        for device in devices {
            for (_, k) in known.iter_mut().enumerate().filter(|(i, k)| *i != at && !k.devices.is_empty()) {
                let itself = k.devices.remove(0);
                k.devices.retain(|d| d != device);
                k.devices.insert(0, itself);
            }
            if keep && !known[at].devices.iter().any(|d| d == device) {
                known[at].devices.push(device.to_string());
            }
        }
    }
    places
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

/// The monitors on now, each with its place in Windows's list, gfxcapture's `monitor_idx` (same order,
/// checked 2026-10-04: idx 0 = 2560×1440, idx 1 = portrait). `Monitor::index` is `KNOWN`'s instead: the
/// two agree until a monitor goes or comes. Indexes past 15 don't exist (LIMITS.md).
fn monitors() -> Vec<(u32, Monitor)> {
    let mut list: Vec<(String, i32, i32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(on_monitor), LPARAM(&mut list as *mut _ as isize));
    }
    let names = display_names();
    // An empty name is one that went while it was being listed.
    let list: Vec<(usize, (String, i32, i32))> = list.into_iter().enumerate().filter(|(_, (gdi, ..))| !gdi.is_empty()).collect();
    let screens = |gdi: &str| names.get(gdi).map_or(&[][..], |screens| screens);
    let displays: Vec<(&str, Vec<&str>)> = list.iter().map(|(_, (gdi, ..))| (gdi.as_str(), screens(gdi).iter().map(|(device, _)| device.as_str()).collect())).collect();
    let mut known = KNOWN.lock().unwrap();
    let places = places(&mut known, &displays);
    list.iter()
        .zip(places)
        .map(|((place, (gdi, width, height)), at)| {
            // Of duplicated screens, the one it had first.
            let on = known[at].devices.iter().find_map(|d| screens(gdi).iter().find(|(device, _)| device == d));
            let (device, friendly) = on.cloned().unwrap_or_default();
            let name = if friendly.is_empty() { format!("Display {}", at + 1) } else { friendly };
            (*place as u32, Monitor { index: at as u32, name, width: *width, height: *height, device })
        })
        .filter(|(_, m)| m.index < 16)
        .collect()
}

/// `source` as gfxcapture takes it now (`args::selector`): a monitor's `Monitor::index` becomes its
/// place in Windows's list. None: that monitor is gone, and no other one stands in for it.
pub fn capture_source(source: &Source) -> Option<Source> {
    match source {
        Source::Monitor { index } => monitors().into_iter().find(|(_, m)| m.index == *index).map(|(place, _)| Source::Monitor { index: place }),
        other => Some(other.clone()),
    }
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
        Source::Monitor { index } => monitors().into_iter().find(|(_, m)| m.index == *index).map(|(_, m)| (m.width, m.height))?,
        Source::Window { id } => {
            let hwnd = hwnd(id)?;
            let mut r = RECT::default();
            unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, size_of::<RECT>() as u32) }.ok()?;
            (r.right - r.left, r.bottom - r.top)
        }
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
        monitors: monitors().into_iter().map(|(_, m)| m).collect(),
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
async fn probe(ffmpeg: &Path, candidate: &Candidate, chain: Chain, job: &Job) -> Probe {
    let child = tokio::process::Command::new(ffmpeg)
        .args(probe_args(candidate.encoder, candidate.codec, chain))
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
/// probe that hung already cost 10 s and says nothing about the flags. AMF is tried first with the
/// frames straight from the GPU (issue #123, `encoders::device`); the first one that doesn't pass, a hang
/// too, leaves the rest of the vendor to the readback, tried as if nothing had been before it.
/// The encoders approved, those without their latency flags, and those straight from the GPU.
pub async fn probe_all(absent: HashSet<&'static str>, mut probe: impl AsyncFnMut(&Candidate, Chain) -> Probe) -> (Vec<Encoder>, Vec<String>, Vec<String>) {
    let mut failed: HashSet<&str> = absent;
    let mut approved = Vec::new();
    let mut without_flags = Vec::new();
    let mut direct = Vec::new();
    let mut try_direct = true;
    for candidate in CANDIDATES.iter() {
        if !should_probe(candidate, &failed) {
            continue;
        }
        let retry = matches!(crate::encoders::vendor(candidate.encoder), "amf" | "qsv");
        let mut first = Probe::Failed;
        if try_direct && crate::encoders::vendor(candidate.encoder) == "amf" {
            first = probe(candidate, Chain::DIRECT).await;
            try_direct = first == Probe::Passed;
            if try_direct {
                direct.push(candidate.encoder.to_string());
            }
        }
        if first != Probe::Passed {
            first = probe(candidate, Chain::READBACK).await;
        }
        let ok = if first == Probe::Passed {
            true
        } else if retry && first == Probe::Failed && probe(candidate, Chain::WITHOUT_LATENCY).await == Probe::Passed {
            without_flags.push(candidate.encoder.to_string());
            true
        } else {
            false
        };
        if ok {
            let cpu = crate::encoders::vendor(candidate.encoder) == "cpu";
            approved.push(Encoder { codec: candidate.codec, encoder: candidate.encoder.to_string(), reconfigures: crate::encoders::reconfigures(candidate.encoder), cpu });
        } else if candidate.codec == Codec::H264 {
            failed.insert(crate::encoders::vendor(candidate.encoder));
        }
    }
    (approved, without_flags, direct)
}

pub async fn collect(ffmpeg: &Path, job: &Job) -> Inventory {
    let (l, adapters) = tokio::task::spawn_blocking(|| (lists(), adapter_vendor_ids())).await.expect("inventory thread");
    let absent = absent_vendors(&adapters);
    let (encoders, without_flags, direct) = probe_all(absent, async |c: &Candidate, chain: Chain| probe(ffmpeg, c, chain, job).await).await;
    crate::encoders::set_without_latency_flags(without_flags);
    if encoders.iter().any(|e| crate::encoders::vendor(&e.encoder) == "amf") {
        eprintln!("encoders: AMF straight from the GPU: {}", if direct.is_empty() { "none".into() } else { direct.join(", ") });
    }
    crate::encoders::set_direct(direct);
    Inventory { monitors: l.monitors, windows: l.windows, apps: l.apps, encoders, microphone: l.microphone, process_loopback: l.process_loopback, microphones: l.microphones, quit: None, replay: None, encode_on: Some(true) }
}

/// "Refresh lists": monitors, windows and apps again; encoders stay (probing competes with the stream for the GPU).
pub async fn refresh(previous: &Inventory) -> Inventory {
    let l = tokio::task::spawn_blocking(lists).await.expect("inventory thread");
    Inventory {
        monitors: l.monitors,
        windows: l.windows,
        apps: l.apps,
        encoders: previous.encoders.clone(),
        microphone: l.microphone,
        process_loopback: l.process_loopback,
        microphones: l.microphones.or_else(|| previous.microphones.clone()),
        quit: previous.quit,
        replay: previous.replay,
        encode_on: previous.encode_on,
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
    fn a_monitor_keeps_its_index_when_others_go_and_come() {
        let mut known = Vec::new();
        let mut list = |on: &[(&str, &str)]| -> Vec<usize> { places(&mut known, &on.iter().map(|&(gdi, device)| (gdi, Vec::from_iter(Some(device).filter(|d| !d.is_empty())))).collect::<Vec<_>>()) };
        assert_eq!(list(&[("D1", "left"), ("D2", "middle"), ("D3", "right")]), [0, 1, 2], "the first listing is Windows's order");
        assert_eq!(list(&[("D2", "middle"), ("D3", "right")]), [1, 2], "the first one off: nobody takes 0");
        assert_eq!(list(&[("D1", "middle"), ("D2", "right")]), [1, 2], "Windows renamed them");
        assert_eq!(list(&[("D3", "tv"), ("D1", "middle"), ("D2", "right")]), [3, 1, 2], "a new one is new");
        assert_eq!(list(&[("D1", ""), ("D2", ""), ("D3", "")]), [1, 2, 3], "DisplayConfig failing goes by the name");
        assert_eq!(list(&[("D4", "left"), ("D1", "middle")]), [0, 1], "the first one is back");
        let mut known = Vec::new();
        let mut one = |gdi, devices: &[&'static str]| places(&mut known, &[(gdi, devices.to_vec())]);
        assert_eq!((one("D1", &[]), one("D1", &["left"]), one("D2", &["left"])), (vec![0], vec![0], vec![0]), "a path learned later");
    }

    #[test]
    fn a_duplicated_or_newly_read_screen_is_still_the_same_monitor() {
        const MAIN: &str = r"\\?\DISPLAY#AAA0002#1&2b3c&0&UID102#{e6f0}";
        const MAIN_BY_KVM: &str = r"\\?\DISPLAY#Default_Monitor#1&2b3c&0&UID102#{e6f0}";
        const SIDE: &str = r"\\?\DISPLAY#AAA0003#1&2b3c&0&UID101#{e6f0}";
        const TV: &str = r"\\?\DISPLAY#AAA0001#1&2b3c&0&UID103#{e6f0}";
        let mut known = Vec::new();
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![MAIN])]), [0, 1]);
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV, MAIN])]), [0, 1], "duplicated onto a TV whose path sorts first");
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D3", vec![TV]), ("D2", vec![MAIN])]), [0, 2, 1], "extended: the TV is the new one");
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![MAIN_BY_KVM])]), [0, 1], "a KVM changed the model on the same connector");
        assert_eq!(places(&mut known, &[("D2", vec![MAIN])]), [1], "and gave it back");
        // The TV takes the name the side monitor had, on its own connector: not the side monitor.
        assert_eq!(places(&mut known, &[("D1", vec![TV]), ("D2", vec![MAIN])]), [2, 1]);
        let other = r"\\?\DISPLAY#AAA0004#1&2b3c&0&UID104#{e6f0}";
        assert_eq!(places(&mut known, &[("D1", vec![other]), ("D2", vec![MAIN])]), [3, 1], "nor a new one");

        // The main one picked (1), duplicated onto the TV and extended again, with the names swapped.
        let start = || {
            let mut known = Vec::new();
            assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![MAIN])]), [0, 1]);
            known
        };
        let mut known = start();
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV, MAIN])]), [0, 1]);
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV]), ("D3", vec![MAIN])]), [0, 2, 1], "the main one is 1 under any name");
        let mut known = start();
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV, MAIN])]), [0, 1]);
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV])]), [0, 2], "the TV isn't it with the main one off");
        // The two known screens duplicated, then the TV under the name the main one had.
        let mut known = start();
        assert_eq!(places(&mut known, &[("D1", vec![MAIN, SIDE])]), [0]);
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV])]), [0, 2]);
        assert_eq!(places(&mut known, &[("D1", vec![SIDE]), ("D2", vec![TV]), ("D3", vec![MAIN])]), [0, 2, 1], "the main one is back");
        // First seen duplicated: one of the two stands for it, and takes the number along.
        let mut known = Vec::new();
        assert_eq!(places(&mut known, &[("D1", vec![TV, MAIN])]), [0]);
        assert_eq!(places(&mut known, &[("D1", vec![MAIN]), ("D2", vec![TV])]), [1, 0], "whichever has the name");
    }

    #[test]
    fn a_monitor_that_is_gone_captures_nothing() {
        assert_eq!(capture_source(&Source::Monitor { index: 15 }), None);
        let window = Source::Window { id: "0x10".into() };
        assert_eq!(capture_source(&window), Some(window), "a window's id is its own");
        for (place, m) in monitors() {
            assert_eq!(capture_source(&Source::Monitor { index: m.index }), Some(Source::Monitor { index: place }));
        }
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

    #[test]
    fn every_discord_is_one_app_in_the_list() {
        let list = ["DiscordCanary.exe", "discord_media.exe", "Discord.exe", "DiscordPTB.exe", "DiscordDevelopment.exe"];
        let list: Vec<(u32, String)> = list.iter().enumerate().map(|(i, exe)| (i as u32, exe.to_string())).collect();
        assert_eq!(apps_from(&list, 99), vec![App { exe: "Discord.exe".into(), name: "Discord".into() }]);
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
        // AMF straight from the GPU never passes here: `direct_probes` has that part.
        let (approved, quiet, _) = probe_all(absent, async |c: &Candidate, chain: Chain| {
            if chain.direct {
                return Probe::Failed;
            }
            calls.push((c.encoder.to_string(), chain.latency));
            outcome(c.encoder, chain.latency)
        })
        .await;
        (approved.into_iter().map(|e| e.encoder).collect(), quiet, calls)
    }

    /// An AMD PC where `outcome` answers for the frames straight from the GPU and the readback always
    /// passes: the AMF encoders approved, those straight from the GPU, and every probe made.
    async fn direct_probes(outcome: impl Fn(&str) -> Probe) -> (Vec<String>, Vec<String>, Vec<(String, Chain)>) {
        let mut calls = Vec::new();
        let (approved, quiet, direct) = probe_all(absent_vendors(&[0x1002]), async |c: &Candidate, chain: Chain| {
            calls.push((c.encoder.to_string(), chain));
            if chain.direct { outcome(c.encoder) } else { Probe::Passed }
        })
        .await;
        assert!(quiet.is_empty());
        (approved.into_iter().map(|e| e.encoder).filter(|e| e.ends_with("_amf")).collect(), direct, calls)
    }

    #[tokio::test]
    async fn amf_that_takes_the_gpu_s_frames_is_probed_once_for_each_codec() {
        let amf = ["h264_amf", "hevc_amf", "av1_amf"];
        let (approved, direct, calls) = direct_probes(|_| Probe::Passed).await;
        assert_eq!((approved, direct), (amf.map(String::from).to_vec(), amf.map(String::from).to_vec()));
        assert_eq!(calls.len(), 4, "three AMF and libopenh264: {calls:?}");
        assert_eq!(calls[3], ("libopenh264".into(), Chain::READBACK), "only AMF is tried that way");
    }

    #[tokio::test]
    async fn amf_that_refuses_or_hangs_on_the_gpu_s_frames_keeps_the_readback() {
        for answer in [Probe::Failed, Probe::TimedOut] {
            let (approved, direct, calls) = direct_probes(|_| answer).await;
            assert_eq!(approved, ["h264_amf", "hevc_amf", "av1_amf"], "{answer:?}");
            assert!(direct.is_empty());
            assert_eq!(calls.iter().filter(|(_, c)| c.direct).count(), 1, "one refusal speaks for the vendor: {calls:?}");
        }
        let (approved, direct, _) = direct_probes(|e| if e == "av1_amf" { Probe::Failed } else { Probe::Passed }).await;
        assert_eq!(approved, ["h264_amf", "hevc_amf", "av1_amf"]);
        assert_eq!(direct, ["h264_amf", "hevc_amf"]);
    }

    #[tokio::test]
    async fn a_probe_that_hangs_is_not_tried_again_without_the_flags() {
        // A hung probe already cost 10 s and says nothing about the flags.
        let (approved, quiet, calls) =
            probes_with(|e, _| match e { "libopenh264" => Probe::Passed, "h264_amf" => Probe::TimedOut, _ => Probe::Failed }).await;
        assert_eq!(approved, vec!["libopenh264"]);
        assert!(quiet.is_empty());
        assert!(calls.contains(&("h264_amf".into(), true)) && !calls.contains(&("h264_amf".into(), false)), "{calls:?}");
        assert!(calls.contains(&("h264_qsv".into(), false)), "a refusal is still tried without them");
    }

    #[tokio::test]
    async fn an_amf_encoder_that_passes_only_without_latency_flags_is_kept_without_them() {
        let (approved, quiet, calls) = probes(|e, latency| e == "libopenh264" || (e == "h264_amf" && !latency)).await;
        assert_eq!(approved, vec!["h264_amf", "libopenh264"]);
        assert_eq!(quiet, vec!["h264_amf"]);
        assert!(calls.contains(&("h264_amf".into(), true)) && calls.contains(&("h264_amf".into(), false)));
    }

    #[tokio::test]
    async fn a_vendor_whose_h264_fails_both_ways_is_skipped() {
        let (approved, quiet, calls) = probes(|e, _| e == "libopenh264").await;
        assert_eq!(approved, vec!["libopenh264"]);
        assert!(quiet.is_empty());
        assert!(calls.contains(&("h264_qsv".into(), false)));
        assert!(!calls.iter().any(|(e, _)| e == "hevc_qsv" || e == "av1_qsv" || e == "hevc_amf"));
    }

    #[tokio::test]
    async fn nvenc_is_never_retried_without_its_flags() {
        let (_, _, calls) = probes(|e, _| e == "libopenh264").await;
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
        let (approved, _, calls) = probes_absent(absent_vendors(&[0x10DE]), |e, _| if e == "libopenh264" || e.ends_with("_nvenc") { Probe::Passed } else { Probe::Failed }).await;
        assert_eq!(approved, vec!["h264_nvenc", "hevc_nvenc", "av1_nvenc", "libopenh264"]);
        assert!(!calls.iter().any(|(e, _)| e.ends_with("_amf") || e.ends_with("_qsv")), "{calls:?}");
    }

    #[tokio::test]
    async fn only_libopenh264_is_marked_as_the_cpu_s_and_it_doesnt_reconfigure() {
        let (approved, _, _) = probe_all(HashSet::new(), async |_: &Candidate, _: Chain| Probe::Passed).await;
        assert_eq!(approved.len(), CANDIDATES.len());
        let cpu: Vec<(&str, bool)> = approved.iter().filter(|e| e.cpu).map(|e| (e.encoder.as_str(), e.reconfigures)).collect();
        assert_eq!(cpu, [("libopenh264", false)]);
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
