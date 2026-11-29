//! The host window's encoder line, server line, upstream warning and freeze notes (server/public/stats.js),
//! from the transmitter's local samples and the host `count`.
use crate::protocol::{ServerHealth, Viewer};
use serde_json::Value;

/// Three missed samples (the transmitter reports every 2 s).
pub const STATS_FRESH_MS: u64 = 6000;

/// One sample, with the time it arrived.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub encoder: String,
    pub fps: f64,
    pub dropped: u64,
    pub speed: Option<f64>,
    pub sent_kbps: Option<u32>,
    pub send_wait: Option<f64>,
    pub encoder_use: Option<f64>,
    pub encoder_others: Option<f64>,
    /// The bitrate on air.
    pub bitrate_kbps: Option<u32>,
    pub at: u64,
}

const SUFFIXES: [(&str, &str); 4] = [("nvenc", "NVENC"), ("amf", "AMF"), ("qsv", "Quick Sync"), ("videotoolbox", "VideoToolbox")];

pub fn encoder_label(encoder: &str) -> String {
    if encoder == "libx264" {
        return "x264 (CPU)".into();
    }
    SUFFIXES
        .iter()
        .find(|(suffix, _)| encoder.strip_suffix(suffix).is_some_and(|rest| rest.ends_with('_')))
        .map_or_else(|| encoder.to_string(), |(_, label)| label.to_string())
}

/// Where a number turns yellow or red, as `[warn, bad]` (stats.js `LIMITS`; live-diagnostics spec 5.3).
const FPS: [f64; 2] = [0.9, 0.8];
const SPEED: [f64; 2] = [0.98, 0.9];
const BLOCKED: [f64; 2] = [0.1, 0.25];
const ENCODER: [f64; 2] = [75.0, 90.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Warn,
    Bad,
}

fn below(v: f64, [warn, bad]: [f64; 2]) -> Option<Level> {
    if v < bad { Some(Level::Bad) } else if v < warn { Some(Level::Warn) } else { None }
}

fn above(v: f64, [warn, bad]: [f64; 2]) -> Option<Level> {
    if v >= bad { Some(Level::Bad) } else if v >= warn { Some(Level::Warn) } else { None }
}

/// A piece of the stats or server line: `text` is what `level` colors; `lead` and `tail` go around
/// it uncolored (`others` and the upload rate have no color of their own).
#[derive(Debug, Clone, PartialEq)]
pub struct StatsPart {
    pub text: String,
    pub level: Option<Level>,
    pub lead: String,
    pub tail: String,
}

fn part(text: String, level: Option<Level>, lead: String, tail: String) -> StatsPart {
    StatsPart { text, level, lead, tail }
}

fn plain(text: String) -> StatsPart {
    part(text, None, String::new(), String::new())
}

/// The parts as one line, joined by " · ".
pub fn parts_line(parts: &[StatsPart]) -> String {
    parts.iter().map(|p| format!("{}{}{}", p.lead, p.text, p.tail)).collect::<Vec<_>>().join(" · ")
}

/// None: nothing current to show, the line hides. `target_fps` and `config_kbps`: the config's, None
/// when unknown. Each judged number is colored on its value as shown (rounded), so the color and the
/// number never disagree (stats.js `statsParts`).
pub fn stats_parts(stats: Option<&Sample>, live: bool, now: u64, target_fps: Option<u32>, config_kbps: Option<u32>) -> Option<Vec<StatsPart>> {
    let s = stats.filter(|s| live && now.saturating_sub(s.at) < STATS_FRESH_MS)?;
    let target = target_fps.filter(|t| *t > 0);
    let fps = format!("{:.1}", s.fps);
    let fps_level = target.and_then(|t| below(fps.parse::<f64>().ok()? / f64::from(t), FPS));
    let mut parts = vec![
        plain(encoder_label(&s.encoder)),
        part(format!("{fps}{} fps", target.map_or_else(String::new, |t| format!("/{t}"))), fps_level, String::new(), String::new()),
        plain(format!("{} dropped", s.dropped)),
    ];
    if let Some(speed) = s.speed {
        let shown = format!("{speed:.2}");
        parts.push(part(format!("speed {shown}×"), shown.parse().ok().and_then(|v| below(v, SPEED)), String::new(), String::new()));
    }
    if let Some(kbps) = s.sent_kbps {
        let rate = format!("upload {:.1} Mbit/s", f64::from(kbps) / 1000.0);
        parts.push(match s.send_wait {
            None => plain(rate),
            Some(w) => {
                let blocked = (w * 100.0).round();
                part(format!("blocked {blocked}%"), above(blocked / 100.0, BLOCKED), format!("{rate}, "), String::new())
            }
        });
    }
    // Auto-lower holds the bitrate under the host's: yellow while it does.
    if let (Some(on_air), Some(config)) = (s.bitrate_kbps, config_kbps)
        && on_air != config
    {
        let mbit = |k: u32| f64::from(k) / 1000.0;
        parts.push(part(format!("bitrate {:.1} of {:.1} Mbit/s (auto)", mbit(on_air), mbit(config)), Some(Level::Warn), String::new(), String::new()));
    }
    if let Some(used) = s.encoder_use {
        let use_pct = used.round();
        let tail = s.encoder_others.map_or_else(String::new, |o| format!(" (others {}%)", o.round()));
        parts.push(part(format!("encoder {use_pct}%"), above(use_pct, ENCODER), String::new(), tail));
    }
    Some(parts)
}

pub fn stats_line(stats: Option<&Sample>, live: bool, now: u64, target_fps: Option<u32>, config_kbps: Option<u32>) -> Option<String> {
    stats_parts(stats, live, now, target_fps, config_kbps).map(|p| parts_line(&p))
}

/// The VPS side, from the host count's `server`; None with nothing to say. Its `cpu` stays off the
/// window, as off the page.
pub fn server_parts(server: Option<&ServerHealth>, live: bool) -> Option<Vec<StatsPart>> {
    let discarded = server.filter(|_| live)?.discarded?;
    let level = (discarded > 0).then_some(Level::Bad);
    Some(vec![plain("Server".into()), part(format!("{discarded} frames discarded"), level, String::new(), String::new())])
}

/// The parts in rows of at most `max_chars` characters (and one part at least per row): the window
/// has no flowing layout, so the line breaks between parts where the narrowest column ends.
pub fn wrap_parts(parts: Vec<StatsPart>, max_chars: usize) -> Vec<Vec<StatsPart>> {
    let mut rows: Vec<Vec<StatsPart>> = Vec::new();
    let mut used = 0;
    for p in parts {
        // " · " before every part but a row's first.
        let width = p.lead.chars().count() + p.text.chars().count() + p.tail.chars().count() + 3;
        match rows.last_mut() {
            Some(row) if used + width <= max_chars => {
                row.push(p);
                used += width;
            }
            _ => {
                rows.push(vec![p]);
                used = width;
            }
        }
    }
    rows
}

/// A JSON number as JavaScript's template literal prints it: 30, not 30.0.
fn number(v: &Value) -> Option<String> {
    let n = v.as_f64()?;
    Some(if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { n.to_string() })
}

/// The room card's note for a watching viewer who froze in the last minute: their cause and what
/// helps, left out while the host's side is to blame (`upstream` present). None otherwise.
pub fn freeze_note(viewer: &Viewer, upstream: Option<&Value>) -> Option<String> {
    let freezes = viewer.freezes.filter(|f| viewer.watching && *f > 0)?;
    let froze = format!("froze {freezes}× ({:.1} s)", viewer.freeze_ms.unwrap_or(0) as f64 / 1000.0);
    let cause = if upstream.is_some_and(|u| !u.is_null()) { None } else { viewer.cause.as_ref() };
    let detail = cause.and_then(|c| match c["kind"].as_str()? {
        "pc" => Some(format!("their PC can't keep up (decode {} ms). 1080p or H.264 is lighter for it.", c["decodeMs"].as_f64()?.round())),
        "network" => {
            let lost = number(&c["lost"])?;
            let s = if lost == "1" { "" } else { "s" };
            Some(format!("their network ({lost} packet{s} lost). A lower bitrate may help."))
        }
        _ => None,
    });
    Some(match detail {
        Some(d) => format!("{froze}: {d}"),
        None => format!("{froze} in the last minute"),
    })
}

/// The host's side when viewers froze, from the host count's `upstream`; None with nothing to say
/// (also a kind from a newer server).
pub fn upstream_line(upstream: Option<&Value>, live: bool) -> Option<String> {
    let u = upstream.filter(|_| live)?;
    match u["kind"].as_str()? {
        "server" => {
            let n = number(&u["discarded"])?;
            Some(format!("Viewers froze: the server discarded {n} frame{} on the way to them.", if n == "1" { "" } else { "s" }))
        }
        "upload" => Some(format!("Viewers froze: your upload (blocked {}%). Try a lower bitrate.", number(&u["blocked"])?)),
        "encoder" => Some(format!("Viewers froze: your PC sent {:.1}/{} fps. Try a lower fps or resolution.", u["fps"].as_f64()?, number(&u["target"])?)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_labels_come_from_the_suffix() {
        assert_eq!(encoder_label("av1_nvenc"), "NVENC");
        assert_eq!(encoder_label("h264_amf"), "AMF");
        assert_eq!(encoder_label("hevc_qsv"), "Quick Sync");
        assert_eq!(encoder_label("hevc_videotoolbox"), "VideoToolbox");
        assert_eq!(encoder_label("libx264"), "x264 (CPU)");
        assert_eq!(encoder_label("h264_mf"), "h264_mf", "anything else as sent");
    }

    #[test]
    fn the_line_adds_the_target_speed_and_upload_when_they_came() {
        let s = Sample { encoder: "av1_nvenc".into(), fps: 84.24, dropped: 212, speed: Some(0.93), sent_kbps: Some(12100), send_wait: Some(0.03), encoder_use: None, encoder_others: None, bitrate_kbps: None, at: 0 };
        assert_eq!(stats_line(Some(&s), true, 0, Some(90), None).as_deref(), Some("NVENC · 84.2/90 fps · 212 dropped · speed 0.93× · upload 12.1 Mbit/s, blocked 3%"));
        let direct = Sample { sent_kbps: None, send_wait: None, ..s.clone() };
        assert_eq!(stats_line(Some(&direct), true, 0, Some(90), None).as_deref(), Some("NVENC · 84.2/90 fps · 212 dropped · speed 0.93×"));
    }

    #[test]
    fn the_line_ends_with_the_gpu_encoder_use_and_what_others_use() {
        let s = Sample { encoder: "av1_nvenc".into(), fps: 84.24, dropped: 212, speed: Some(0.93), sent_kbps: Some(12100), send_wait: Some(0.03), encoder_use: Some(92.0), encoder_others: Some(35.0), bitrate_kbps: None, at: 0 };
        assert_eq!(stats_line(Some(&s), true, 0, Some(90), None).as_deref(), Some("NVENC · 84.2/90 fps · 212 dropped · speed 0.93× · upload 12.1 Mbit/s, blocked 3% · encoder 92% (others 35%)"));
        let alone = Sample { encoder_others: None, encoder_use: Some(60.0), ..s };
        assert!(stats_line(Some(&alone), true, 0, Some(90), None).unwrap().ends_with(" · encoder 60%"));
    }

    #[test]
    fn the_line_shows_fresh_samples_while_live_only() {
        let s = Sample { encoder: "av1_nvenc".into(), fps: 59.84, dropped: 3, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None, bitrate_kbps: None, at: 1000 };
        assert_eq!(stats_line(Some(&s), true, 1000, None, None).as_deref(), Some("NVENC · 59.8 fps · 3 dropped"));
        assert_eq!(stats_line(Some(&s), true, 1000 + STATS_FRESH_MS - 1, None, None).as_deref(), Some("NVENC · 59.8 fps · 3 dropped"));
        assert_eq!(stats_line(Some(&s), true, 1000 + STATS_FRESH_MS, None, None), None, "three samples missed");
        assert_eq!(stats_line(Some(&s), false, 1000, None, None), None, "not live");
        assert_eq!(stats_line(None, true, 1000, None, None), None, "no sample since the stream (re)started");
        assert_eq!(stats_line(Some(&Sample { fps: 0.0, ..s }), true, 1000, None, None).as_deref(), Some("NVENC · 0.0 fps · 3 dropped"), "0 fps is a real sample");
    }

    fn sample(update: impl FnOnce(&mut Sample)) -> Sample {
        let mut s = Sample { encoder: "av1_nvenc".into(), fps: 90.0, dropped: 0, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None, bitrate_kbps: None, at: 0 };
        update(&mut s);
        s
    }

    /// The level of the first part whose whole text starts with `start`.
    fn level(s: &Sample, target: Option<u32>, start: &str) -> Option<Level> {
        let parts = stats_parts(Some(s), true, 0, target, None).unwrap();
        parts.iter().find(|p| format!("{}{}{}", p.lead, p.text, p.tail).starts_with(start)).and_then(|p| p.level)
    }

    #[test]
    fn levels_yellow_and_red_by_the_spec_limits_the_text_unchanged() {
        let fps = |v: f64, target: Option<u32>, start: &str| level(&sample(|s| s.fps = v), target, start);
        assert_eq!(fps(80.9, Some(90), "80.9/90"), Some(Level::Warn), "below 90 %");
        assert_eq!(fps(71.9, Some(90), "71.9/90"), Some(Level::Bad), "below 80 %");
        assert_eq!(fps(72.0, Some(90), "72.0/90"), Some(Level::Warn), "80 % is not below");
        assert_eq!(fps(81.0, Some(90), "81.0/90"), None, "90 % is not below");
        assert_eq!(fps(50.0, None, "50.0"), None, "no target: no judgement");
        let speed = |v: f64| level(&sample(|s| s.speed = Some(v)), Some(90), "speed");
        assert_eq!((speed(0.97), speed(0.89), speed(0.979)), (Some(Level::Warn), Some(Level::Bad), None), "judged as shown: speed 0.98×");
        let upload = |kbps: u32, wait: f64| level(&sample(|s| (s.sent_kbps, s.send_wait) = (Some(kbps), Some(wait))), Some(90), "upload");
        assert_eq!((upload(9000, 0.1), upload(9000, 0.25), upload(9000, 0.09), upload(9000, 0.096)), (Some(Level::Warn), Some(Level::Bad), None, Some(Level::Warn)), "judged as shown: blocked 10%");
        let encoder = |used: f64, others: Option<f64>| level(&sample(|s| (s.encoder_use, s.encoder_others) = (Some(used), others)), Some(90), "encoder");
        assert_eq!((encoder(75.0, Some(60.0)), encoder(90.0, None), encoder(89.6, None)), (Some(Level::Warn), Some(Level::Bad), Some(Level::Bad)), "others has no color of its own");
        assert_eq!(level(&sample(|s| s.dropped = 500), Some(90), "500 dropped"), None, "a run total: no color");
        let parts = stats_parts(Some(&sample(|s| (s.encoder_use, s.encoder_others) = (Some(92.0), Some(35.0)))), true, 0, Some(90), None).unwrap();
        let enc = parts.last().unwrap();
        assert_eq!((enc.lead.as_str(), enc.text.as_str(), enc.tail.as_str(), enc.level), ("", "encoder 92%", " (others 35%)", Some(Level::Bad)), "only the judged number is colored");
        let parts = stats_parts(Some(&sample(|s| (s.sent_kbps, s.send_wait) = (Some(12100), Some(0.3)))), true, 0, Some(90), None).unwrap();
        let up = parts.iter().find(|p| p.lead.starts_with("upload")).unwrap();
        assert_eq!((up.lead.as_str(), up.text.as_str(), up.level), ("upload 12.1 Mbit/s, ", "blocked 30%", Some(Level::Bad)), "the rate stays plain");
        assert_eq!(stats_line(Some(&sample(|s| s.fps = 80.0)), true, 0, Some(90), None).as_deref(), Some("NVENC · 80.0/90 fps · 0 dropped"), "the line text is the same");
    }

    #[test]
    fn auto_lower_holding_the_bitrate_down_is_a_yellow_part_after_the_upload() {
        let s = sample(|s| (s.sent_kbps, s.send_wait, s.bitrate_kbps, s.encoder_use) = (Some(6000), Some(0.3), Some(6000), Some(50.0)));
        assert_eq!(
            stats_line(Some(&s), true, 0, Some(90), Some(8000)).as_deref(),
            Some("NVENC · 90.0/90 fps · 0 dropped · upload 6.0 Mbit/s, blocked 30% · bitrate 6.0 of 8.0 Mbit/s (auto) · encoder 50%")
        );
        let parts = stats_parts(Some(&s), true, 0, Some(90), Some(8000)).unwrap();
        assert_eq!(parts.iter().find(|p| p.text.starts_with("bitrate")).unwrap().level, Some(Level::Warn));
        assert!(!stats_line(Some(&s), true, 0, Some(90), Some(6000)).unwrap().contains("(auto)"), "on the Ceiling");
        assert!(!stats_line(Some(&s), true, 0, Some(90), None).unwrap().contains("(auto)"), "no config known");
    }

    #[test]
    fn a_long_line_breaks_between_parts_and_a_short_one_stays_whole() {
        let full = sample(|s| (s.speed, s.sent_kbps, s.send_wait, s.encoder_use, s.encoder_others) = (Some(0.93), Some(12100), Some(0.03), Some(92.0), Some(35.0)));
        let rows = wrap_parts(stats_parts(Some(&full), true, 0, Some(90), None).unwrap(), 60);
        let lines: Vec<String> = rows.iter().map(|r| parts_line(r)).collect();
        assert_eq!(lines, ["NVENC · 90.0/90 fps · 0 dropped · speed 0.93×", "upload 12.1 Mbit/s, blocked 3% · encoder 92% (others 35%)"]);
        let short = wrap_parts(stats_parts(Some(&sample(|_| {})), true, 0, Some(90), None).unwrap(), 60);
        assert_eq!(short.len(), 1);
        assert_eq!(wrap_parts(Vec::new(), 60), Vec::<Vec<StatsPart>>::new());
        let long = StatsPart { text: "x".repeat(80), level: None, lead: String::new(), tail: String::new() };
        assert_eq!(wrap_parts(vec![long.clone(), long], 60).len(), 2, "a part wider than a row still gets one");
    }

    fn server(cpu: Option<f64>, discarded: Option<u64>) -> ServerHealth {
        ServerHealth { cpu, discarded }
    }

    #[test]
    fn the_server_line_hides_without_a_count_of_discards() {
        let server_line = |s: Option<&ServerHealth>, live| server_parts(s, live).map(|p| parts_line(&p));
        assert_eq!(server_line(Some(&server(Some(12.0), Some(0))), true).as_deref(), Some("Server · 0 frames discarded"), "no CPU");
        assert_eq!(server_line(Some(&server(Some(12.0), None)), true), None, "Direct");
        assert_eq!(server_line(Some(&server(None, None)), true), None);
        assert_eq!(server_line(None, true), None, "an older live-control");
        assert_eq!(server_line(Some(&server(Some(12.0), Some(0))), false), None, "not live");
        let levels = |s: ServerHealth| server_parts(Some(&s), true).unwrap().iter().map(|p| p.level).collect::<Vec<_>>();
        assert_eq!(levels(server(Some(99.0), Some(0))), [None, None]);
        assert_eq!(levels(server(Some(10.0), Some(3))), [None, Some(Level::Bad)]);
    }

    fn viewer(watching: bool, freezes: Option<u32>, freeze_ms: Option<u64>, cause: Option<Value>) -> Viewer {
        Viewer { id: "v".into(), name: "V".into(), watching, discord: false, freezes, freeze_ms, cause }
    }

    #[test]
    fn a_freeze_note_only_for_a_watching_viewer_who_froze() {
        assert_eq!(freeze_note(&viewer(true, Some(2), Some(1400), None), None).as_deref(), Some("froze 2× (1.4 s) in the last minute"));
        assert_eq!(freeze_note(&viewer(true, Some(0), Some(0), None), None), None);
        assert_eq!(freeze_note(&viewer(false, Some(2), Some(1400), None), None), None, "only while watching");
        assert_eq!(freeze_note(&viewer(true, None, None, None), None), None, "Firefox: no counters");
    }

    #[test]
    fn freeze_notes_name_the_cause_and_what_helps() {
        use serde_json::json;
        let v = |cause: Value, freezes: u32, ms: u64| viewer(true, Some(freezes), Some(ms), Some(cause));
        let pc = v(json!({ "kind": "pc", "decodeMs": 74.1 }), 14, 17100);
        assert_eq!(freeze_note(&pc, None).as_deref(), Some("froze 14× (17.1 s): their PC can't keep up (decode 74 ms). 1080p or H.264 is lighter for it."));
        assert_eq!(freeze_note(&v(json!({ "kind": "network", "lost": 11 }), 3, 2000), None).as_deref(), Some("froze 3× (2.0 s): their network (11 packets lost). A lower bitrate may help."));
        assert_eq!(freeze_note(&v(json!({ "kind": "network", "lost": 1 }), 3, 2000), None).as_deref(), Some("froze 3× (2.0 s): their network (1 packet lost). A lower bitrate may help."));
        assert_eq!(freeze_note(&viewer(true, Some(3), Some(2000), None), None).as_deref(), Some("froze 3× (2.0 s) in the last minute"));
        let upload = json!({ "kind": "upload", "blocked": 30 });
        assert_eq!(freeze_note(&pc, Some(&upload)).as_deref(), Some("froze 14× (17.1 s) in the last minute"), "the host side to blame: no viewer cause");
        assert_eq!(freeze_note(&v(json!({ "kind": "later", "x": 1 }), 3, 2000), None).as_deref(), Some("froze 3× (2.0 s) in the last minute"), "a kind from a newer server");
        assert_eq!(freeze_note(&pc, Some(&json!({ "kind": "later" }))).as_deref(), Some("froze 14× (17.1 s) in the last minute"), "an upstream kind from a newer server still defers the cause");
    }

    #[test]
    fn the_upstream_line_names_the_hosts_side() {
        use serde_json::json;
        let line = |u: Value, live: bool| upstream_line(Some(&u), live);
        assert_eq!(line(json!({ "kind": "server", "discarded": 40 }), true).as_deref(), Some("Viewers froze: the server discarded 40 frames on the way to them."));
        assert_eq!(line(json!({ "kind": "server", "discarded": 1 }), true).as_deref(), Some("Viewers froze: the server discarded 1 frame on the way to them."));
        assert_eq!(line(json!({ "kind": "upload", "blocked": 30 }), true).as_deref(), Some("Viewers froze: your upload (blocked 30%). Try a lower bitrate."));
        assert_eq!(line(json!({ "kind": "encoder", "fps": 22.8, "target": 90 }), true).as_deref(), Some("Viewers froze: your PC sent 22.8/90 fps. Try a lower fps or resolution."));
        assert_eq!(upstream_line(None, true), None, "an older live-control");
        assert_eq!(line(json!({ "kind": "upload", "blocked": 30 }), false), None, "not live");
        assert_eq!(line(json!({ "kind": "later" }), true), None, "a kind from a newer server");
    }
}
