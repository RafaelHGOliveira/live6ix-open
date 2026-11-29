//! The host form's rules (server/public/form.js and transport.js), for the app window. Pure.
use crate::protocol::{App, Inventory, Source, StreamConfig};
use std::collections::HashSet;

/// Also the server's limit (form.js MAX_EXCLUSIONS).
pub const MAX_EXCLUSIONS: usize = 200;
pub const NO_DIRECT: &str = "This app version can't stream directly.";

pub fn source_available(source: &Source, inventory: &Inventory) -> bool {
    match source {
        Source::Monitor { index } => inventory.monitors.iter().any(|m| m.index == *index),
        Source::Window { id } => inventory.windows.iter().any(|w| &w.id == id),
        Source::Game { id } => inventory.games.iter().any(|g| &g.id == id),
    }
}

/// One row of "Sound that doesn't go to the stream".
#[derive(Debug, Clone, PartialEq)]
pub struct ExclusionRow {
    pub exe: String,
    pub name: String,
    pub checked: bool,
    pub running: bool,
}

/// Running apps, then saved exclusions that aren't running now (still checked, so the next change
/// doesn't drop them). Exe names compare without case, as on Windows.
pub fn exclusion_rows(apps: &[App], exclusions: &[String]) -> Vec<ExclusionRow> {
    let saved: HashSet<String> = exclusions.iter().map(|e| e.to_lowercase()).collect();
    let mut seen: HashSet<String> = apps.iter().map(|a| a.exe.to_lowercase()).collect();
    let mut rows: Vec<ExclusionRow> = apps
        .iter()
        .map(|a| ExclusionRow { exe: a.exe.clone(), name: a.name.clone(), checked: saved.contains(&a.exe.to_lowercase()), running: true })
        .collect();
    for exe in exclusions {
        if seen.insert(exe.to_lowercase()) {
            rows.push(ExclusionRow { exe: exe.clone(), name: without_exe(exe).to_string(), checked: true, running: false });
        }
    }
    rows
}

/// `name.exe` → `name`, any case; `get` keeps a multi-byte name from splitting a character.
fn without_exe(exe: &str) -> &str {
    match exe.len().checked_sub(4).and_then(|i| exe.get(i..).map(|tail| (i, tail))) {
        Some((i, tail)) if tail.eq_ignore_ascii_case(".exe") => &exe[..i],
        _ => exe,
    }
}

/// At most what the server accepts.
pub fn capped(mut exclusions: Vec<String>) -> Vec<String> {
    exclusions.truncate(MAX_EXCLUSIONS);
    exclusions
}

/// kbit/s → the Mbit/s field: 8500 → "8.5", 10000 → "10".
pub fn bitrate_field(kbps: u32) -> String {
    format!("{}", f64::from(kbps) / 1000.0)
}

/// The Mbit/s field → kbit/s, None when it isn't a number (bitrate::validate judges the range).
pub fn parse_bitrate(text: &str) -> Option<u32> {
    let mbps: f64 = text.trim().parse().ok()?;
    let kbps = (mbps * 1000.0).round();
    (kbps.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&kbps)).then_some(kbps as u32)
}

/// Why Start can't be pressed with this config, or None.
pub fn start_blocker(config: Option<&StreamConfig>, inventory: Option<&Inventory>) -> Option<&'static str> {
    let (Some(config), Some(inventory)) = (config, inventory) else { return Some("Waiting for the app's lists.") };
    if source_available(&config.source, inventory) {
        return None;
    }
    Some(match config.source {
        Source::Window { .. } => "The selected window is no longer open. Pick a screen or window.",
        Source::Monitor { .. } => "The selected screen is not connected. Pick a screen or window.",
        Source::Game { .. } => "The selected game is not open. Open it, or pick a screen or window.",
    })
}

/// Under Transport while Direct is chosen. 1.5: R5's measured 1.46 on the wire, rounded up.
pub fn direct_note(bitrate_kbps: u32) -> String {
    let mbps = (f64::from(bitrate_kbps) * 1.5 / 1000.0).round();
    format!("Media goes from this PC to each viewer: each one uses about {mbps} Mbit/s of your upload and sees your IP address. Viewers behind some networks can't connect; switch to Server for them.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitrate::{MAX_KBPS, MIN_KBPS, validate};
    use crate::protocol::Transport;

    fn inventory() -> Inventory {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// configure.json's config: window 0x000A12F4, the one in inventory.json.
    fn config() -> StreamConfig {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/configure.json");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        serde_json::from_value(v["config"].clone()).unwrap()
    }

    fn page_module(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../server/public/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn constants_match_the_page_modules() {
        assert!(page_module("form.js").contains(&format!("MAX_EXCLUSIONS = {MAX_EXCLUSIONS};")));
        assert!(page_module("transport.js").contains(&NO_DIRECT.replace('\'', "\\'")));
    }

    #[test]
    fn source_availability_against_the_inventory() {
        let i = inventory();
        assert!(source_available(&Source::Monitor { index: 0 }, &i));
        assert!(!source_available(&Source::Monitor { index: 1 }, &i));
        assert!(source_available(&Source::Window { id: "0x000A12F4".into() }, &i));
        assert!(!source_available(&Source::Window { id: "0x00000001".into() }, &i));
    }

    #[test]
    fn saved_exclusions_of_apps_not_running_are_kept_checked_and_marked() {
        let rows = exclusion_rows(&inventory().apps, &["spotify.exe".into(), "Steam.exe".into(), "steam.exe".into()]);
        let row = |exe: &str, name: &str, checked, running| ExclusionRow { exe: exe.into(), name: name.into(), checked, running };
        assert_eq!(rows, vec![row("Spotify.exe", "Spotify", true, true), row("Discord.exe", "Discord", false, true), row("Steam.exe", "Steam", true, false)]);
        let checked: Vec<&str> = rows.iter().filter(|r| r.checked).map(|r| r.exe.as_str()).collect();
        assert_eq!(checked, ["Spotify.exe", "Steam.exe"], "what the window collects keeps the absent app");
    }

    #[test]
    fn a_not_running_name_drops_exe_whatever_its_case_and_characters() {
        let rows = exclusion_rows(&[], &["Programa Ç.EXE".into(), "a".into(), "Ç".into(), "jogo.exe.bak".into()]);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Programa Ç", "a", "Ç", "jogo.exe.bak"]);
    }

    #[test]
    fn exclusions_are_capped_at_the_protocol_limit() {
        let many: Vec<String> = (0..MAX_EXCLUSIONS + 5).map(|i| format!("a{i}.exe")).collect();
        assert_eq!(capped(many).len(), MAX_EXCLUSIONS);
        assert_eq!(capped(vec!["x.exe".into()]), ["x.exe"]);
    }

    #[test]
    fn bitrate_round_trips_between_kbps_and_the_mbps_field() {
        for kbps in (MIN_KBPS..=MAX_KBPS).step_by(500) {
            assert_eq!(parse_bitrate(&bitrate_field(kbps)), Some(kbps));
        }
        assert_eq!(bitrate_field(8500), "8.5");
        assert_eq!(bitrate_field(10000), "10");
        assert_eq!(parse_bitrate("2.25"), Some(2250));
        assert_eq!(parse_bitrate(" 6 "), Some(6000));
        for bad in ["", "abc", "inf", "-1"] {
            assert!(parse_bitrate(bad).is_none_or(|k| !validate(k)), "{bad:?}");
        }
        assert_eq!(parse_bitrate("8,5"), None, "the page refused a comma too (Number('8,5') is NaN)");
    }

    #[test]
    fn start_is_blocked_while_the_configured_source_is_missing() {
        let (c, i) = (config(), inventory());
        assert_eq!(start_blocker(Some(&c), Some(&i)), None);
        let closed = StreamConfig { source: Source::Window { id: "0x00000001".into() }, ..c.clone() };
        assert!(start_blocker(Some(&closed), Some(&i)).unwrap().contains("window is no longer open"));
        let gone = StreamConfig { source: Source::Monitor { index: 3 }, ..c.clone() };
        assert!(start_blocker(Some(&gone), Some(&i)).unwrap().contains("screen is not connected"));
        assert!(start_blocker(Some(&c), None).is_some(), "no lists yet");
        assert!(start_blocker(None, Some(&i)).is_some());
        let picked = StreamConfig { source: Source::Monitor { index: 0 }, ..closed };
        assert_eq!(start_blocker(Some(&picked), Some(&i)), None, "picking a listed source unblocks");
    }

    #[test]
    fn same_config_sees_transport_and_bitrate_from_table() {
        let c = config();
        assert_ne!(c, StreamConfig { transport: Transport::Direct, ..c.clone() });
        assert_ne!(c, StreamConfig { bitrate_from_table: true, ..c.clone() }, "the window adopts the session's config");
    }

    #[test]
    fn the_upload_note_rounds_bitrate_times_one_and_a_half() {
        assert_eq!(direct_note(10_000), "Media goes from this PC to each viewer: each one uses about 15 Mbit/s of your upload and sees your IP address. Viewers behind some networks can't connect; switch to Server for them.");
        assert!(direct_note(7_500).contains("about 11 Mbit/s"));
    }
}
