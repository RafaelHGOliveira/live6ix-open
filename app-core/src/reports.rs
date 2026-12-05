//! The Viewer stats reports (issue #29): each Viewer page's `playback` message, every 2 s while its
//! WHEP plays (playback.json), and Auto-lower's signal from them. With no relay, the Broadcaster's
//! upload shows only in what the Viewers receive: most of them degrading at once is the upload
//! saturating; one degrading alone is that Viewer's own network, and doesn't count (GLOSSARY
//! "Auto-lower").
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

/// Three missed reports: a Viewer silent this long (its tab gone, its WHEP down) stops counting.
pub const REPORT_FRESH: Duration = Duration::from_secs(6);
/// Degraded from this share of the window's video packets lost. live6ix's freeze causes named the
/// network on any loss over a minute (freeze-causes spec 3.1); over 2 s, one stray packet isn't
/// the upload.
pub const LOSS_SHARE: f64 = 0.02;
/// Degraded from this jitter: live6ix had no limit for it; 30 ms is where WebRTC's jitter buffer
/// starts holding frames back visibly.
pub const JITTER_MS: f64 = 30.0;
/// Degraded from this share of the window's received frames dropped (live6ix's `tooSlow`, 5 %).
pub const DROPPED_SHARE: f64 = 0.05;

/// What a `playback` report says of one Viewer's last 2 s. What the browser doesn't give is None.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Video packets lost in the window.
    pub lost: Option<u64>,
    /// Video packets received in the window.
    pub packets: Option<u64>,
    pub jitter_ms: Option<f64>,
    /// Frames the browser dropped in the window.
    pub dropped: Option<u64>,
    /// Frames received in the window.
    pub frames: Option<u64>,
    /// Freezes in the window, and how long they lasted (the Freeze cause, `causes`; issue #28).
    pub freezes: Option<u32>,
    pub freeze_ms: Option<u64>,
    /// The window's time to decode a frame.
    pub decode_ms: Option<f64>,
}

impl Report {
    /// A `playback` message; None for any other message, or one whose fields aren't numbers.
    pub fn parse(text: &str) -> Option<Report> {
        let m: serde_json::Value = serde_json::from_str(text).ok()?;
        if m["type"] != "playback" {
            return None;
        }
        serde_json::from_value(m).ok()
    }

    /// Loss, jitter or dropped frames past their limits. Without `packets` (an older page), any
    /// loss is loss, as in live6ix.
    pub fn degraded(&self) -> bool {
        let lost = self.lost.unwrap_or(0) as f64;
        let loss = match self.packets {
            Some(packets) => lost > 0.0 && lost / (lost + packets as f64) >= LOSS_SHARE,
            None => lost > 0.0,
        };
        let jitter = self.jitter_ms.is_some_and(|j| j >= JITTER_MS);
        let dropped = match (self.dropped, self.frames) {
            (Some(d), Some(f)) if f > 0 => d as f64 / f as f64 >= DROPPED_SHARE,
            _ => false,
        };
        loss || jitter || dropped
    }
}

/// Every Viewer socket's last report and when it came.
#[derive(Debug, Default)]
pub struct Reports {
    last: HashMap<u64, (bool, Instant)>,
}

impl Reports {
    /// A report from the Viewer socket `socket`.
    pub fn take(&mut self, socket: u64, report: &Report, now: Instant) {
        self.last.insert(socket, (report.degraded(), now));
    }

    /// The Viewers reporting now: how many, and how many of them degrade.
    pub fn counted(&mut self, now: Instant) -> (usize, usize) {
        self.last.retain(|_, (_, at)| now.saturating_duration_since(*at) < REPORT_FRESH);
        (self.last.len(), self.last.values().filter(|(degraded, _)| *degraded).count())
    }

    /// Auto-lower's signal: `Some(true)` when a strict majority of the Viewers reporting degrade
    /// (a single Viewer is its own majority: nobody else pays for the lowering), `Some(false)`
    /// otherwise, None while nobody reports.
    pub fn saturated(&mut self, now: Instant) -> Option<bool> {
        match self.counted(now) {
            (0, _) => None,
            (reporting, degraded) => Some(degraded * 2 > reporting),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn fixture() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/playback.json")).unwrap()
    }

    pub(crate) fn clean() -> Report {
        Report { lost: Some(0), packets: Some(1500), jitter_ms: Some(4.0), dropped: Some(0), frames: Some(120), ..Report::default() }
    }

    pub(crate) fn lossy() -> Report {
        Report { lost: Some(60), ..clean() }
    }

    #[test]
    fn the_fixture_parses_and_other_messages_dont() {
        let r = Report::parse(&fixture()).unwrap();
        assert_eq!(r, Report { lost: Some(4), packets: Some(1496), jitter_ms: Some(12.0), dropped: Some(1), frames: Some(177), freezes: Some(2), freeze_ms: Some(1400), decode_ms: Some(4.2) });
        assert!(!r.degraded(), "0.27 % lost, 12 ms, 0.6 % dropped");
        assert_eq!(Report::parse(r#"{"type":"playback"}"#), Some(Report::default()), "Firefox's fields may all be missing");
        assert!(!Report::default().degraded());
        assert_eq!(Report::parse(r#"{"type":"capabilities","codecs":[]}"#), None);
        assert_eq!(Report::parse(r#"{"type":"playback","lost":"many"}"#), None);
    }

    #[test]
    fn loss_jitter_or_dropped_frames_past_their_limits_degrade() {
        assert!(!clean().degraded());
        assert!(Report { lost: Some(31), packets: Some(1500), ..clean() }.degraded(), "2 % lost");
        assert!(!Report { lost: Some(30), packets: Some(1500), ..clean() }.degraded(), "under 2 %");
        assert!(Report { lost: Some(1), packets: None, ..clean() }.degraded(), "an older page without packets: any loss");
        assert!(Report { jitter_ms: Some(30.0), ..clean() }.degraded());
        assert!(!Report { jitter_ms: Some(29.9), ..clean() }.degraded());
        assert!(Report { dropped: Some(6), frames: Some(120), ..clean() }.degraded(), "5 % dropped");
        assert!(!Report { dropped: Some(5), frames: Some(120), ..clean() }.degraded());
        assert!(!Report { dropped: Some(5), frames: Some(0), ..clean() }.degraded(), "no frame: no share");
    }

    #[test]
    fn most_reporting_viewers_degrading_is_the_signal_and_one_of_several_isnt() {
        let t0 = Instant::now();
        let mut r = Reports::default();
        assert_eq!(r.saturated(t0), None, "nobody reports");
        r.take(1, &lossy(), t0);
        assert_eq!(r.saturated(t0), Some(true), "a single Viewer is its own majority");
        r.take(2, &clean(), t0);
        assert_eq!(r.saturated(t0), Some(false), "one of two isn't most");
        r.take(3, &lossy(), t0);
        assert_eq!(r.saturated(t0), Some(true), "two of three");
        r.take(1, &clean(), t0);
        assert_eq!(r.saturated(t0), Some(false), "a socket's new report replaces its last");
    }

    #[test]
    fn a_viewer_that_stops_reporting_stops_counting() {
        let t0 = Instant::now();
        let mut r = Reports::default();
        r.take(1, &clean(), t0);
        r.take(2, &clean(), t0);
        r.take(3, &lossy(), t0);
        let later = t0 + Duration::from_secs(2);
        r.take(3, &lossy(), later);
        assert_eq!(r.counted(t0 + REPORT_FRESH - Duration::from_millis(1)), (3, 1), "still fresh");
        assert_eq!(r.counted(t0 + REPORT_FRESH), (1, 1), "the two silent ones are gone");
        assert_eq!(r.saturated(t0 + REPORT_FRESH), Some(true), "the one left is the majority");
        assert_eq!(r.saturated(later + REPORT_FRESH), None, "nobody left");
    }
}
