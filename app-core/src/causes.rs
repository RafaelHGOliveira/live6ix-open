//! The Freeze cause (issue #28): why a Viewer's picture froze, from the Viewer stats reports (#29)
//! and the transmitter's samples. live6ix named it in live-control (freeze-causes spec 3); with no
//! relay, the App names it the same way, minus the relay's own discards:
//! - per Viewer: their PC (decoding a frame takes longer than a frame lasts, and frames drop), else
//!   their network (packets lost);
//! - the Broadcaster's side, when every Viewer's last report froze: the upload (blocked), else the
//!   encoder (frames per second under the target).
//!
//! A cause counts only what was recorded under what is on air now (the config and the codec): any
//! change restarts FFmpeg, so earlier numbers say nothing about it. The freezes count whatever was on air.
use crate::reports::{REPORT_FRESH, Report};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;

/// The room card's freezes and the causes look this far back.
pub const WINDOW: Duration = Duration::from_secs(60);
/// A report covers this long (page.js `PLAYBACK_EVERY_MS`): the Broadcaster's side looks back to
/// the start of the oldest last report.
const REPORT_EVERY: Duration = Duration::from_secs(2);
/// Under this share of the target fps, the encoder is the cause (public/stats.js `LIMITS.fps`'s red).
const FPS_SHARE: f64 = 0.8;
/// From this share of time blocked, the upload is the cause (public/stats.js `LIMITS.blocked`'s red).
const BLOCKED: f64 = 0.25;

/// One tab's freezes over the last minute, and their cause when one shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Frozen {
    pub freezes: u32,
    pub freeze_ms: u64,
    /// `{kind: "pc", decodeMs}` or `{kind: "network", lost}` (viewers.json); only with freezes.
    pub cause: Option<Value>,
}

#[derive(Debug, Clone)]
struct Sample {
    at: Instant,
    air: u64,
    report: Report,
}

#[derive(Debug, Clone)]
struct Encoded {
    at: Instant,
    air: u64,
    fps: f64,
    send_wait: Option<f64>,
}

/// The last minute of every tab's reports and of the transmitter's samples.
#[derive(Debug, Default)]
pub struct Causes {
    /// What is on air (a key the session builds from the config and the codec), and its count.
    on_air: Option<String>,
    air: u64,
    tabs: Vec<(String, VecDeque<Sample>)>,
    stats: VecDeque<Encoded>,
}

fn one_decimal(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

impl Causes {
    /// What is on air now; a change makes everything recorded before it old evidence.
    pub fn air(&mut self, key: &str) {
        if self.on_air.as_deref() != Some(key) {
            self.on_air = Some(key.to_string());
            self.air += 1;
        }
    }

    fn prune(&mut self, now: Instant) {
        let old = |at: Instant| now.saturating_duration_since(at) >= WINDOW;
        for (_, reports) in &mut self.tabs {
            while reports.front().is_some_and(|r| old(r.at)) {
                reports.pop_front();
            }
        }
        self.tabs.retain(|(_, reports)| !reports.is_empty());
        while self.stats.front().is_some_and(|s| old(s.at)) {
            self.stats.pop_front();
        }
    }

    /// A watching Viewer's report, under its tab.
    pub fn report(&mut self, tab: &str, report: &Report, now: Instant) {
        self.prune(now);
        let sample = Sample { at: now, air: self.air, report: report.clone() };
        match self.tabs.iter_mut().find(|(t, _)| t == tab) {
            Some((_, reports)) => reports.push_back(sample),
            None => self.tabs.push((tab.to_string(), VecDeque::from([sample]))),
        }
    }

    /// A transmitter sample: its frames per second and the share of time its upload was blocked.
    pub fn stats(&mut self, fps: f64, send_wait: Option<f64>, now: Instant) {
        self.prune(now);
        self.stats.push_back(Encoded { at: now, air: self.air, fps, send_wait });
    }

    /// The tab's last minute; None until a report with freezes came. `fps` is the config's.
    pub fn frozen(&self, tab: &str, fps: u32, now: Instant) -> Option<Frozen> {
        let (_, reports) = self.tabs.iter().find(|(t, _)| t == tab)?;
        let recent: Vec<&Sample> = reports.iter().filter(|r| now.saturating_duration_since(r.at) < WINDOW).collect();
        let counted: Vec<&&Sample> = recent.iter().filter(|r| r.report.freezes.is_some()).collect();
        if counted.is_empty() {
            return None;
        }
        let freezes = counted.iter().filter_map(|r| r.report.freezes).sum();
        let freeze_ms = counted.iter().filter_map(|r| r.report.freeze_ms).sum();
        let cause = (freezes > 0).then(|| self.viewer_cause(recent.iter().filter(|r| r.air == self.air).map(|r| &r.report), fps)).flatten();
        Some(Frozen { freezes, freeze_ms, cause })
    }

    /// Their PC when decoding took longer than a frame lasts and frames dropped (page.js's
    /// `tooSlow` needs both too); else their network when packets were lost; without fps, no PC.
    fn viewer_cause<'a>(&self, reports: impl Iterator<Item = &'a Report> + Clone, fps: u32) -> Option<Value> {
        let worst = reports.clone().filter_map(|r| r.decode_ms).fold(0.0, f64::max);
        let dropped: u64 = reports.clone().filter_map(|r| r.dropped).sum();
        if fps > 0 && worst.round() > 1000.0 / f64::from(fps) && dropped > 0 {
            return Some(json!({ "kind": "pc", "decodeMs": one_decimal(worst) }));
        }
        let lost: u64 = reports.filter_map(|r| r.lost).sum();
        (lost > 0).then(|| json!({ "kind": "network", "lost": lost }))
    }

    /// The Broadcaster's side, when every tab's last report froze (one Viewer frozen while another
    /// watches fine is that Viewer's own cause): the upload, then the encoder, judged on the samples
    /// since the oldest of those reports began, under what is on air. None otherwise.
    pub fn upstream(&self, fps: u32, now: Instant) -> Option<Value> {
        let last: Vec<&Sample> = self
            .tabs
            .iter()
            .filter_map(|(_, reports)| reports.iter().rev().find(|r| r.report.freezes.is_some()))
            .filter(|r| now.saturating_duration_since(r.at) < REPORT_FRESH)
            .collect();
        if last.is_empty() || !last.iter().all(|r| r.report.freezes > Some(0)) {
            return None;
        }
        let oldest = last.iter().map(|r| r.at).min()?;
        let since = oldest.checked_sub(REPORT_EVERY).unwrap_or(oldest);
        let current: Vec<&Encoded> = self.stats.iter().filter(|s| s.at > since && s.air == self.air).collect();
        let blocked = current.iter().filter_map(|s| s.send_wait).fold(None, |worst: Option<f64>, w| Some(worst.map_or(w, |b| b.max(w))));
        if let Some(blocked) = blocked.map(|w| (w * 100.0).round())
            && blocked / 100.0 >= BLOCKED
        {
            return Some(json!({ "kind": "upload", "blocked": blocked as u32 }));
        }
        let low = current.iter().map(|s| s.fps).fold(None, |low: Option<f64>, f| Some(low.map_or(f, |l| l.min(f))))?;
        let low = one_decimal(low);
        (fps > 0 && low / f64::from(fps) < FPS_SHARE).then(|| json!({ "kind": "encoder", "fps": low, "target": fps }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2 s report: `freezes` of `ms` together, the rest as given.
    fn froze(freezes: u32, ms: u64) -> Report {
        Report { freezes: Some(freezes), freeze_ms: Some(ms), lost: Some(0), dropped: Some(0), decode_ms: Some(3.0), ..Report::default() }
    }

    fn causes() -> (Causes, Instant) {
        let mut c = Causes::default();
        c.air("1440p90 av1");
        (c, Instant::now())
    }

    #[test]
    fn their_pc_is_slow_decoding_and_dropped_frames_together() {
        let (mut c, t0) = causes();
        c.report("al", &Report { decode_ms: Some(74.14), dropped: Some(60), ..froze(2, 900) }, t0);
        c.report("al", &Report { decode_ms: Some(70.0), dropped: Some(40), lost: Some(3), ..froze(1, 400) }, t0 + REPORT_EVERY);
        let f = c.frozen("al", 90, t0 + REPORT_EVERY).unwrap();
        assert_eq!((f.freezes, f.freeze_ms), (3, 1300));
        assert_eq!(f.cause, Some(json!({ "kind": "pc", "decodeMs": 74.1 })), "first match: the PC, whatever the network lost");
        c.report("slow", &Report { decode_ms: Some(40.0), lost: Some(11), ..froze(1, 300) }, t0);
        assert_eq!(c.frozen("slow", 90, t0).unwrap().cause, Some(json!({ "kind": "network", "lost": 11 })), "a slow decoder that drops nothing keeps up");
        assert_eq!(c.frozen("al", 0, t0 + REPORT_EVERY).unwrap().cause, Some(json!({ "kind": "network", "lost": 3 })), "no fps: no PC, then the network");
    }

    #[test]
    fn their_network_is_packets_lost_and_no_freeze_is_no_cause() {
        let (mut c, t0) = causes();
        c.report("alan", &Report { lost: Some(11), ..froze(3, 2000) }, t0);
        assert_eq!(c.frozen("alan", 90, t0), Some(Frozen { freezes: 3, freeze_ms: 2000, cause: Some(json!({ "kind": "network", "lost": 11 })) }));
        c.report("ok", &Report { lost: Some(11), ..froze(0, 0) }, t0);
        assert_eq!(c.frozen("ok", 90, t0), Some(Frozen { freezes: 0, freeze_ms: 0, cause: None }), "lost packets without a freeze name nothing");
        c.report("firefox", &Report { lost: Some(4), ..Report::default() }, t0);
        assert_eq!(c.frozen("firefox", 90, t0), None, "no freezes reported: no entry");
        c.report("plain", &froze(1, 100), t0);
        assert_eq!(c.frozen("plain", 90, t0).unwrap().cause, None, "froze with no sign: no cause");
        assert_eq!(c.frozen("nobody", 90, t0), None);
    }

    #[test]
    fn the_minute_slides_and_a_change_on_air_leaves_old_evidence_out() {
        let (mut c, t0) = causes();
        c.report("al", &Report { decode_ms: Some(74.0), dropped: Some(60), ..froze(2, 900) }, t0);
        c.air("1080p60 h264");
        let later = t0 + Duration::from_secs(10);
        c.report("al", &froze(0, 0), later);
        let f = c.frozen("al", 60, later).unwrap();
        assert_eq!((f.freezes, f.cause), (2, None), "the freezes count, the AV1 decode times don't");
        assert_eq!(c.frozen("al", 60, t0 + WINDOW + Duration::from_secs(1)).unwrap().freezes, 0, "out of the minute");
        c.report("other", &froze(0, 0), t0 + WINDOW + Duration::from_secs(11));
        assert_eq!(c.frozen("al", 60, t0 + WINDOW + Duration::from_secs(11)), None, "a tab with nothing left is forgotten");
    }

    #[test]
    fn the_broadcasters_side_is_the_upload_then_the_encoder_when_everyone_froze() {
        let (mut c, t0) = causes();
        c.stats(88.0, Some(0.30), t0);
        c.report("a", &froze(1, 500), t0 + Duration::from_secs(1));
        c.report("b", &froze(2, 800), t0 + Duration::from_secs(1));
        let now = t0 + Duration::from_secs(1);
        assert_eq!(c.upstream(90, now), Some(json!({ "kind": "upload", "blocked": 30 })));
        let (mut c, t0) = causes();
        c.stats(22.84, Some(0.03), t0);
        c.stats(89.0, None, t0);
        c.report("a", &froze(1, 500), t0);
        assert_eq!(c.upstream(90, t0), Some(json!({ "kind": "encoder", "fps": 22.8, "target": 90 })), "a lone Viewer is every Viewer");
        let (mut c, t0) = causes();
        c.stats(71.96, None, t0);
        c.report("a", &froze(1, 500), t0);
        assert_eq!(c.upstream(90, t0), None, "72.0/90 as shown is 80 %: not red");
        assert_eq!(c.upstream(0, t0), None, "no target fps: no encoder");
    }

    #[test]
    fn one_viewer_frozen_of_two_or_old_samples_dont_blame_the_broadcaster() {
        let (mut c, t0) = causes();
        c.stats(20.0, Some(0.9), t0);
        c.report("a", &Report { lost: Some(5), ..froze(1, 500) }, t0);
        c.report("b", &froze(0, 0), t0);
        assert_eq!(c.upstream(90, t0), None, "b watched fine");
        assert!(c.frozen("a", 90, t0).unwrap().cause.is_some(), "a keeps its own cause");
        let (mut c, t0) = causes();
        c.stats(20.0, Some(0.9), t0);
        let later = t0 + Duration::from_secs(10);
        c.report("a", &froze(1, 500), later);
        assert_eq!(c.upstream(90, later), None, "the samples before the report began say nothing of it");
        c.stats(20.0, None, later);
        c.air("720p30 h264");
        assert_eq!(c.upstream(90, later), None, "nor what was on air before a change");
        assert_eq!(c.upstream(90, later + REPORT_FRESH), None, "a silent tab stops counting");
        let (c, t0) = causes();
        assert_eq!(c.upstream(90, t0), None, "nobody reported");
    }
}
