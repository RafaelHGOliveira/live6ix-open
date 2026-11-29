//! What the transmitter decides from FFmpeg's output and exit (spec 5).
use super::{CPU_WARNING, ENCODER_WARNING, UPLOAD_WARNING};
use crate::tls_relay::{RelayError, RelaySample, Side};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Progress {
    pub frame: u64,
    pub drop_frames: u64,
    /// FFmpeg's `out_time_us`: how much of the stream it has written, in microseconds. FFmpeg's own
    /// `speed` is that over the wall time since the run started, so it forgets a stall after a few
    /// minutes; two of these a few seconds apart give the speed of those seconds. None while FFmpeg
    /// writes `N/A` (before its first packet).
    pub out_time_us: Option<u64>,
    pub end: bool,
}

/// `-progress pipe:1` writes `key=value` lines; each block ends with `progress=continue|end`.
#[derive(Default)]
pub struct ProgressParser {
    current: Progress,
}

impl ProgressParser {
    pub fn line(&mut self, line: &str) -> Option<Progress> {
        let (key, value) = line.trim().split_once('=')?;
        let value = value.trim();
        match key {
            "frame" => self.current.frame = value.parse().unwrap_or(self.current.frame),
            "drop_frames" => self.current.drop_frames = value.parse().unwrap_or(self.current.drop_frames),
            "out_time_us" => self.current.out_time_us = value.parse().ok(),
            "progress" => {
                self.current.end = value == "end";
                return Some(self.current.clone());
            }
            _ => {}
        }
        None
    }
}

/// A struggling stream: FFmpeg drops frames or falls behind real time. The upload or the encoder; `bottleneck` says which.
///
/// A still picture is not judged. Both apps' captures repeat their last frame (the Windows app's `dup_frames`, the Mac); where a capture doesn't (the retired Windows beta), `gfxcapture` sends no frame while the picture doesn't change, FFmpeg
/// then holds the audio too and `out_time_us` stops; when the screen moves again the `fps` filter fills
/// the gap and it jumps to wall time. So the speed is read only up to the latest sample where `frame`
/// advanced, and a window with less than 4 s of that is not judged. Accepted limits: a total FFmpeg stop
/// looks like a still picture to these counters and isn't caught here; and with repeats, a capture that
/// dies without its Closed event (a GPU reset) goes on as a frozen picture with audio, at normal fps and
/// speed, which nothing here can tell from a still screen.
#[derive(Default)]
pub struct UploadWatch {
    /// Time, drop_frames, out_time_us, and whether `frame` advanced since the sample before.
    samples: VecDeque<(Instant, u64, Option<u64>, bool)>,
    last_frame: u64,
}

impl UploadWatch {
    const WINDOW: Duration = Duration::from_secs(5);

    /// True while the last 5 s show more than half a second of dropped frames, or FFmpeg wrote
    /// less than 0.9 s of stream per second of wall time across at least 4 s of them (up to the
    /// latest new frame).
    pub fn update(&mut self, now: Instant, p: &Progress, fps: u32) -> bool {
        self.samples.push_back((now, p.drop_frames, p.out_time_us, p.frame > self.last_frame));
        self.last_frame = p.frame;
        while let Some(&(t, _, _, _)) = self.samples.front() {
            if now.duration_since(t) > Self::WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let (_, first_drops, _, _) = self.samples[0];
        let dropped = p.drop_frames.saturating_sub(first_drops) > u64::from(fps / 2);
        // The oldest sample that carries an out_time and the latest new frame's: the speed of the window, not of the run.
        let oldest = self.samples.iter().find_map(|&(t, _, o, _)| o.map(|o| (t, o)));
        let newest = self.samples.iter().rev().find_map(|&(t, _, o, advanced)| o.filter(|_| advanced).map(|o| (t, o)));
        let slow = match (oldest, newest) {
            (Some((t0, o0)), Some((t1, o1))) => {
                let wall = t1.duration_since(t0);
                wall >= Duration::from_secs(4) && (o1.saturating_sub(o0) as f64 / 1e6) < 0.9 * wall.as_secs_f64()
            }
            _ => false,
        };
        dropped || slow
    }
}

/// Output frame rate for the host page (spec 2026-10-07-host-stats-presence 3.2), with FFmpeg's
/// recent speed and what the relay sent (spec 2026-10-11-live-diagnostics 3.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub fps: f64,
    pub dropped: u64,
    /// Stream written per second of wall time over the step (out_time_us deltas, not FFmpeg's
    /// `speed`, which averages the whole run): below 1.0 it is behind real time, above 1.0 it is
    /// catching up. None when FFmpeg had no out_time at either end, and for a still picture (a step
    /// with no new frame, and the one after it).
    pub speed: Option<f64>,
    /// What the relay sent in the window; None without a relay (Direct).
    pub sent_kbps: Option<u32>,
    /// Share of the window the relay's writes to the VPS were blocked, 0-1; None without a relay.
    pub send_wait: Option<f64>,
    /// The GPU video encoder's busiest engine, 0-100 (Windows; spec 3.4); the transmitter fills it.
    pub encoder_use: Option<f64>,
    /// What other processes use of that engine, 0-100.
    pub encoder_others: Option<f64>,
}

/// One per FFmpeg run: `frame` starts at 0 again on every restart.
#[derive(Default)]
pub struct StatsMeter {
    last: Option<(Instant, u64, Option<RelaySample>, Option<u64>)>,
    /// `frame` of the previous progress block (blocks come every ~0.5 s, steps every ~2 s).
    prev_frame: Option<u64>,
    /// Some block of the current step brought no new frame (a still picture, however short).
    still_in_step: bool,
    /// The last step had such a block.
    after_idle: bool,
}

impl StatsMeter {
    const STEP: Duration = Duration::from_secs(2);

    /// A snapshot once at least 2 s passed since the last one. Samples before the first frame are
    /// ignored: FFmpeg waits for audio before the capture starts, and that wait isn't frame rate.
    /// `relay`: the relay meter's sample taken now, None in Direct. Where a capture doesn't repeat frames (none today; the retired Windows beta), a still picture sends no frames
    /// and FFmpeg's out_time stops with them, so `speed` is None for a step in which a progress
    /// block brought no new frame (it may start or end mid-step), and for the step after it (the
    /// `fps` filter filling the gap is not catching up). Call it on every progress block: a slow
    /// encoder still advances in every block and keeps its speed.
    pub fn update(&mut self, now: Instant, p: &Progress, relay: Option<RelaySample>) -> Option<Stats> {
        if p.frame == 0 {
            return None;
        }
        if self.prev_frame.is_some_and(|f| p.frame <= f) {
            self.still_in_step = true;
        }
        self.prev_frame = Some(p.frame);
        let Some((t, frame, before, out_before)) = self.last else {
            self.last = Some((now, p.frame, relay, p.out_time_us));
            return None;
        };
        let dt = now.duration_since(t);
        if dt < Self::STEP {
            return None;
        }
        self.last = Some((now, p.frame, relay, p.out_time_us));
        let speed = match (out_before, p.out_time_us) {
            (Some(a), Some(b)) if !self.still_in_step && !self.after_idle => Some(b.saturating_sub(a) as f64 / 1e6 / dt.as_secs_f64()).filter(|s| (0.0..=100.0).contains(s)),
            _ => None,
        };
        self.after_idle = self.still_in_step;
        self.still_in_step = false;
        let (sent_kbps, send_wait) = match (before, relay) {
            (Some(a), Some(b)) => (
                Some((b.bytes.saturating_sub(a.bytes) as f64 * 8.0 / dt.as_secs_f64() / 1000.0).round().min(1_000_000.0) as u32),
                Some((b.blocked_ns.saturating_sub(a.blocked_ns) as f64 / dt.as_nanos() as f64).clamp(0.0, 1.0)),
            ),
            _ => (None, None),
        };
        Some(Stats { fps: p.frame.saturating_sub(frame) as f64 / dt.as_secs_f64(), dropped: p.drop_frames, speed, sent_kbps, send_wait, encoder_use: None, encoder_others: None })
    }
}

/// From this share of blocked writes on, a struggling stream is the upload's fault (spec 3.3). A
/// first value: the journal's `wait=` shows whether it needs moving.
pub const UPLOAD_WAIT: f64 = 0.25;

/// What holds a struggling stream back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bottleneck {
    Upload,
    Encoder,
}

/// None (Direct, or no stats window yet) is the encoder: without a relay nothing waits on the network.
pub fn bottleneck(send_wait: Option<f64>) -> Bottleneck {
    match send_wait {
        Some(w) if w >= UPLOAD_WAIT => Bottleneck::Upload,
        _ => Bottleneck::Encoder,
    }
}

/// Auto-lower steps down when a 2 s step reads this much blocked writes (live-bitrate spec 2).
pub const LOWER_WAIT: f64 = UPLOAD_WAIT;
/// Each step down keeps this share of the current bitrate.
pub const LOWER_FACTOR: f64 = 0.75;
/// At most one step down this often: the relay's wait lags the bitrate by a few seconds (B1 G6).
pub const LOWER_MIN_INTERVAL: Duration = Duration::from_secs(4);
/// Never under this share of the Ceiling (nor under `MIN_KBPS`).
pub const FLOOR_SHARE: f64 = 0.5;
/// Each step up adds this share of the Ceiling.
pub const RAISE_SHARE: f64 = 0.10;
/// A step up waits this long of steps reading under `RAISE_BELOW`.
pub const RAISE_AFTER: Duration = Duration::from_secs(30);
pub const RAISE_BELOW: f64 = 0.05;

/// Auto-lower (live-bitrate spec 2): fast down when the Broadcaster's upload saturates, slow back
/// up to the Ceiling, from `send_wait` alone. Values land on 100 kbit/s, as the page's field shows them.
pub struct AutoLower {
    ceiling: u32,
    current: u32,
    lowered_at: Option<Instant>,
    /// The first of the clean steps in a row.
    clean_since: Option<Instant>,
}

impl AutoLower {
    pub fn new(ceiling: u32) -> Self {
        AutoLower { ceiling, current: ceiling, lowered_at: None, clean_since: None }
    }

    /// A manual bitrate: it goes on air at once and the controller starts over from it.
    pub fn ceiling_changed(&mut self, kbps: u32) {
        *self = AutoLower::new(kbps);
    }

    pub fn current(&self) -> u32 {
        self.current
    }

    /// One stats step; `Some` is the bitrate to put on air. `None` send_wait (Direct) never steps.
    pub fn update(&mut self, now: Instant, send_wait: Option<f64>) -> Option<u32> {
        let wait = send_wait?;
        if wait < RAISE_BELOW {
            let since = *self.clean_since.get_or_insert(now);
            if self.current >= self.ceiling || now.duration_since(since) < RAISE_AFTER {
                return None;
            }
            self.clean_since = Some(now);
            self.current = round_100(self.current as f64 + self.ceiling as f64 * RAISE_SHARE).min(self.ceiling);
            return Some(self.current);
        }
        self.clean_since = None;
        let floor = round_100((self.ceiling as f64 * FLOOR_SHARE).max(crate::bitrate::MIN_KBPS as f64));
        let too_soon = self.lowered_at.is_some_and(|t| now.duration_since(t) < LOWER_MIN_INTERVAL);
        if wait < LOWER_WAIT || too_soon || self.current <= floor {
            return None;
        }
        self.lowered_at = Some(now);
        self.current = round_100(self.current as f64 * LOWER_FACTOR).max(floor);
        Some(self.current)
    }
}

fn round_100(kbps: f64) -> u32 {
    ((kbps / 100.0).round() * 100.0) as u32
}

/// The transmitter's warnings: the audio's, the CPU encoder's, then what holds the stream back.
pub fn warnings(audio: &[String], cpu: bool, struggling: Option<Bottleneck>) -> Vec<String> {
    let mut list = audio.to_vec();
    if cpu {
        list.push(CPU_WARNING.into());
    }
    match struggling {
        Some(Bottleneck::Upload) => list.push(UPLOAD_WARNING.into()),
        Some(Bottleneck::Encoder) => list.push(ENCODER_WARNING.into()),
        None => {}
    }
    list
}

#[derive(Debug, PartialEq)]
pub enum Ended {
    Requested,
    WindowClosed,
    CertificateMismatch,
    NetworkDown,
    Failed(String),
}

/// `gfxcapture`'s line for a window id that no longer exists (`app/AGENTS.md`).
const WINDOW_ID_GONE: &str = "Failed to setup graphics capture for window";

/// `relay` is the relay task's result if it already finished.
pub fn classify(exit_code: Option<i32>, requested: bool, stderr_tail: &str, relay: Option<&Result<Side, RelayError>>) -> Ended {
    if requested {
        return Ended::Requested;
    }
    match relay {
        Some(Err(RelayError::CertificateMismatch)) => return Ended::CertificateMismatch,
        Some(Err(RelayError::Network(_))) | Some(Ok(Side::Server)) => return Ended::NetworkDown,
        _ => {}
    }
    // A live capture only exits 0 on its own when the window or monitor is gone (R2). The
    // `Capture item closed` line exists only at -loglevel info, so exit 0 alone is enough.
    if exit_code == Some(0) {
        return Ended::WindowClosed;
    }
    // A window id that no longer exists (the window closed after the list was read) fails at
    // setup, before any frame: the window is gone as well, not a failure to retry.
    if stderr_tail.contains(WINDOW_ID_GONE) {
        return Ended::WindowClosed;
    }
    let tail = stderr_tail.trim();
    Ended::Failed(if tail.is_empty() { format!("FFmpeg exited with {exit_code:?}") } else { tail.to_string() })
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Restart(Duration),
    Stop,
}

pub struct RestartPolicy {
    failures: VecDeque<Instant>,
    wait: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        RestartPolicy { failures: VecDeque::new(), wait: Duration::from_secs(1) }
    }
}

impl RestartPolicy {
    /// Network down: 1, 2, 4… 30 s, no limit (a run of 60 s resets it). Encoder or capture
    /// failure: up to 3 restarts in 60 s. Requested, window closed and wrong certificate: stop.
    pub fn on_end(&mut self, ended: &Ended, ran_for: Duration, now: Instant) -> Action {
        match ended {
            Ended::Requested | Ended::WindowClosed | Ended::CertificateMismatch => Action::Stop,
            Ended::NetworkDown => {
                if ran_for >= Duration::from_secs(60) {
                    self.wait = Duration::from_secs(1);
                }
                let wait = self.wait;
                self.wait = (self.wait * 2).min(Duration::from_secs(30));
                Action::Restart(wait)
            }
            Ended::Failed(_) => {
                while self.failures.front().is_some_and(|&t| now.duration_since(t) > Duration::from_secs(60)) {
                    self.failures.pop_front();
                }
                if self.failures.len() >= 3 {
                    return Action::Stop;
                }
                self.failures.push_back(now);
                Action::Restart(Duration::from_secs(1))
            }
        }
    }
}

/// Last lines of FFmpeg's stderr, for the error shown on the host page.
#[derive(Default)]
pub struct StderrTail {
    lines: VecDeque<String>,
}

impl StderrTail {
    pub const MAX: usize = 20;

    pub fn push(&mut self, line: String) {
        if self.lines.len() == Self::MAX {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn progress_blocks_are_parsed() {
        let mut p = ProgressParser::default();
        let lines = ["frame=120", "fps=59.9", "drop_frames=3", "out_time_us=2000000", "speed=1.01x", "progress=continue"];
        let mut out = None;
        for l in lines {
            out = p.line(l).or(out);
        }
        assert_eq!(out, Some(Progress { frame: 120, drop_frames: 3, out_time_us: Some(2_000_000), end: false }));
        assert_eq!(p.line("out_time_us=N/A"), None);
        assert_eq!(p.line("progress=end").unwrap(), Progress { frame: 120, drop_frames: 3, out_time_us: None, end: true });
    }

    /// What FFmpeg reports after `secs` of wall time at `speed`: the stream written (30 frames per second of it).
    fn sample(drops: u64, secs: f64, speed: f64) -> Progress {
        Progress { frame: (secs * speed * 30.0) as u64 + 1, drop_frames: drops, out_time_us: Some((secs * speed * 1e6) as u64), end: false }
    }

    #[test]
    fn upload_struggles_when_frames_drop_or_speed_stays_low() {
        let t0 = Instant::now();
        let mut w = UploadWatch::default();
        for i in 0..10 {
            assert!(!w.update(t0 + Duration::from_millis(500 * i), &sample(0, i as f64 / 2.0, 1.0), 60), "healthy at {i}");
        }
        assert!(w.update(t0 + Duration::from_millis(5500), &sample(31, 5.5, 1.0), 60), "31 drops in 5 s at 60 fps");

        let mut slow = UploadWatch::default();
        let mut last = false;
        for i in 0..10 {
            last = slow.update(t0 + Duration::from_millis(500 * i), &sample(0, i as f64 / 2.0, 0.8), 60);
        }
        assert!(last, "speed 0.8 for 4.5 s");

        let mut short = UploadWatch::default();
        assert!(!short.update(t0, &sample(0, 0.0, 0.5), 60), "one slow sample is not enough");
    }

    /// Feeds a watch every 0.5 s from wall second `from` for `secs`, FFmpeg's out_time advancing
    /// `speed(wall)` seconds per wall second; returns the verdict at each step.
    fn run(w: &mut UploadWatch, t0: Instant, out: &mut f64, from: f64, secs: f64, speed: impl Fn(f64) -> f64) -> Vec<(f64, bool)> {
        let mut verdicts = Vec::new();
        let mut wall = from;
        while wall < from + secs {
            wall += 0.5;
            *out += 0.5 * speed(wall);
            let p = Progress { frame: (*out * 30.0) as u64 + 1, drop_frames: 0, out_time_us: Some((*out * 1e6) as u64), end: false };
            verdicts.push((wall, w.update(t0 + Duration::from_secs_f64(wall), &p, 60)));
        }
        verdicts
    }

    #[test]
    fn a_stall_after_ten_minutes_is_seen_though_the_runs_average_stays_near_1() {
        let t0 = Instant::now();
        let (mut w, mut out) = (UploadWatch::default(), 0.0);
        assert!(run(&mut w, t0, &mut out, 0.0, 600.0, |_| 1.0).iter().all(|&(_, slow)| !slow));
        // FFmpeg's own cumulative speed would read (600 + 2.5) / 605 = 0.996 here.
        let v = run(&mut w, t0, &mut out, 600.0, 5.0, |_| 0.5);
        assert!(v.last().unwrap().1, "half speed for 5 s: {v:?}");
        let v = run(&mut w, t0, &mut out, 605.0, 6.0, |_| 1.0);
        assert!(!v.last().unwrap().1, "recovered once the slow stretch left the window");
    }

    #[test]
    fn a_still_picture_is_never_judged_slow() {
        let t0 = Instant::now();
        // The picture freezes at 10 s: no frames and no out_time for 3.5 s, then the fps filter fills the gap and out_time is back at wall time.
        let (mut w, mut out) = (UploadWatch::default(), 0.0);
        let v = run(&mut w, t0, &mut out, 0.0, 20.0, |wall| if wall <= 10.0 { 1.0 } else if wall < 13.5 { 0.0 } else if wall == 13.5 { 7.0 } else { 1.0 });
        assert!(v.iter().all(|&(_, slow)| !slow), "{v:?}");
        // A picture that never moved has no new frame to judge by.
        let (mut still, mut out) = (UploadWatch::default(), 0.0);
        let v = run(&mut still, t0, &mut out, 0.0, 10.0, |_| 0.0);
        assert!(v.iter().all(|&(_, slow)| !slow), "{v:?}");
        // Normal streaming, then a still tail of 6 s: longer than the window.
        let (mut tail, mut out) = (UploadWatch::default(), 0.0);
        assert!(run(&mut tail, t0, &mut out, 0.0, 10.0, |_| 1.0).iter().all(|&(_, slow)| !slow));
        let v = run(&mut tail, t0, &mut out, 10.0, 6.0, |_| 0.0);
        assert!(v.iter().all(|&(_, slow)| !slow), "{v:?}");
    }

    #[test]
    fn without_an_out_time_nothing_is_judged_slow() {
        let t0 = Instant::now();
        let mut w = UploadWatch::default();
        for i in 0..20 {
            let p = Progress { frame: i + 1, drop_frames: 0, out_time_us: None, end: false };
            assert!(!w.update(t0 + Duration::from_millis(500 * i), &p, 60), "N/A at {i}");
        }
        // N/A first, the clock starting 3 s in at a crawl: under 4 s of timed samples is not enough.
        let mut late = UploadWatch::default();
        let mut last = false;
        for i in 0..12u64 {
            let out_time_us = (i >= 6).then(|| (i - 6) * 100_000);
            last = late.update(t0 + Duration::from_millis(500 * i), &Progress { frame: i + 1, drop_frames: 0, out_time_us, end: false }, 60);
        }
        assert!(!last, "only 2.5 s of timed samples, though the window is 5 s");
    }

    fn at(frame: u64, drops: u64) -> Progress {
        Progress { frame, drop_frames: drops, out_time_us: None, end: false }
    }

    fn stats(fps: f64, dropped: u64) -> Stats {
        Stats { fps, dropped, speed: None, sent_kbps: None, send_wait: None, encoder_use: None, encoder_others: None }
    }

    #[test]
    fn stats_come_every_2_s_from_the_first_frame() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut m = StatsMeter::default();
        assert_eq!(m.update(ms(0), &at(0, 0), None), None, "before the first frame");
        assert_eq!(m.update(ms(3000), &at(0, 0), None), None, "FFmpeg still waiting for audio");
        assert_eq!(m.update(ms(3500), &at(30, 0), None), None, "the first frame only anchors");
        assert_eq!(m.update(ms(5000), &at(120, 0), None), None, "1.5 s is not enough");
        assert_eq!(m.update(ms(5500), &at(150, 2), None), Some(stats(60.0, 2)));
        assert_eq!(m.update(ms(7500), &at(250, 2), None), Some(stats(50.0, 2)));
        assert_eq!(m.update(ms(9500), &at(250, 2), None), Some(stats(0.0, 2)), "a stall shows as 0 fps");
    }

    #[test]
    fn the_relay_s_samples_give_upload_rate_and_blocked_share() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let relay = |bytes, blocked_ms: u64| Some(RelaySample { bytes, blocked_ns: blocked_ms * 1_000_000 });
        let mut m = StatsMeter::default();
        assert_eq!(m.update(ms(0), &at(1, 0), relay(0, 0)), None);
        let s = m.update(ms(2000), &at(121, 0), relay(3_000_000, 500)).unwrap();
        assert_eq!(s.sent_kbps, Some(12_000), "3 MB in 2 s");
        assert_eq!(s.send_wait, Some(0.25), "500 ms blocked out of 2 s");
        let s = m.update(ms(4000), &at(241, 0), relay(3_000_000, 4_500)).unwrap();
        assert_eq!(s.send_wait, Some(1.0), "clamped to the window");
        let mut direct = StatsMeter::default();
        direct.update(ms(0), &at(1, 0), None);
        let s = direct.update(ms(2000), &at(121, 0), None).unwrap();
        assert_eq!((s.sent_kbps, s.send_wait), (None, None), "no relay in Direct");
        assert_eq!((s.encoder_use, s.encoder_others), (None, None), "the meter never reads the GPU: the transmitter fills those");
    }

    #[test]
    fn the_speed_is_the_steps_out_time_over_its_wall_time() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let timed = |frame, out_s: f64| Progress { frame, drop_frames: 0, out_time_us: Some((out_s * 1e6) as u64), end: false };
        let mut m = StatsMeter::default();
        // The ten minutes before don't matter: this step wrote 1 s of stream in 2 s.
        m.update(ms(0), &timed(1, 600.0), None);
        assert_eq!(m.update(ms(2000), &timed(31, 601.0), None).unwrap().speed, Some(0.5));
        assert_eq!(m.update(ms(4000), &timed(121, 604.0), None).unwrap().speed, Some(1.5), "catching up");
        let mut gap = StatsMeter::default();
        gap.update(ms(0), &at(1, 0), None);
        assert_eq!(gap.update(ms(2000), &timed(61, 2.0), None).unwrap().speed, None, "no out_time at the start of the step");
        assert_eq!(gap.update(ms(4000), &at(121, 0), None).unwrap().speed, None, "none at the end either");
    }

    #[test]
    fn a_still_picture_has_no_speed_and_neither_has_the_step_that_fills_its_gap() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let timed = |frame, out_s: f64| Progress { frame, drop_frames: 0, out_time_us: Some((out_s * 1e6) as u64), end: false };
        let mut m = StatsMeter::default();
        m.update(ms(0), &timed(1, 10.0), None);
        assert_eq!(m.update(ms(2000), &timed(121, 12.0), None).unwrap().speed, Some(1.0));
        // Frames and out_time flat for 4 s: no 0.0 speed.
        assert_eq!(m.update(ms(4000), &timed(121, 12.0), None).unwrap().speed, None);
        assert_eq!(m.update(ms(6000), &timed(121, 12.0), None).unwrap().speed, None);
        // The screen moves: out_time jumps to wall time, which is the fps filter's gap fill, not catching up.
        assert_eq!(m.update(ms(8000), &timed(241, 18.0), None).unwrap().speed, None);
        assert_eq!(m.update(ms(10000), &timed(361, 20.0), None).unwrap().speed, Some(1.0));
    }

    #[test]
    fn a_still_that_starts_mid_step_has_no_speed_either() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let timed = |frame, out_s: f64| Progress { frame, drop_frames: 0, out_time_us: Some((out_s * 1e6) as u64), end: false };
        let mut m = StatsMeter::default();
        m.update(ms(0), &timed(1, 10.0), None);
        assert_eq!(m.update(ms(500), &timed(31, 10.5), None), None);
        assert_eq!(m.update(ms(1000), &timed(61, 11.0), None), None);
        // Frozen from 1.0 s: the step still advanced frames and wrote 1 s of stream (0.5 before).
        assert_eq!(m.update(ms(1500), &timed(61, 11.0), None), None);
        assert_eq!(m.update(ms(2000), &timed(61, 11.0), None).unwrap().speed, None);
        for (t, frame, out) in [(2500, 91, 11.5), (3000, 121, 12.0), (3500, 151, 12.5)] {
            assert_eq!(m.update(ms(t), &timed(frame, out), None), None);
        }
        assert_eq!(m.update(ms(4000), &timed(181, 13.0), None).unwrap().speed, None, "the step after it");
        for (t, frame, out) in [(4500, 211, 13.5), (5000, 241, 14.0), (5500, 271, 14.5)] {
            assert_eq!(m.update(ms(t), &timed(frame, out), None), None);
        }
        assert_eq!(m.update(ms(6000), &timed(301, 15.0), None).unwrap().speed, Some(1.0));
    }

    #[test]
    fn a_short_still_across_a_step_boundary_has_neither_a_crawl_nor_a_catch_up() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let timed = |frame, out_s: f64| Progress { frame, drop_frames: 0, out_time_us: Some((out_s * 1e6) as u64), end: false };
        let mut m = StatsMeter::default();
        // Frozen from 2.6 s to 5.4 s, under the 4 s that make a whole idle step; out_time stops and the
        // resume (5.5 s) jumps to wall time. Blocks every 0.5 s; the speed of each closed step.
        let blocks = [
            (0, 1, 10.0),
            (500, 31, 10.5),
            (1000, 61, 11.0),
            (1500, 91, 11.5),
            (2000, 121, 12.0),
            (2500, 151, 12.5),
            (3000, 151, 12.5),
            (3500, 151, 12.5),
            (4000, 151, 12.5),
            (4500, 151, 12.5),
            (5000, 151, 12.5),
            (5500, 241, 15.5),
            (6000, 271, 16.0),
            (6500, 301, 16.5),
            (7000, 331, 17.0),
            (7500, 361, 17.5),
            (8000, 391, 18.0),
            (8500, 421, 18.5),
            (9000, 451, 19.0),
            (9500, 481, 19.5),
            (10000, 511, 20.0),
        ];
        let speeds: Vec<Option<f64>> = blocks.iter().filter_map(|&(t, frame, out)| m.update(ms(t), &timed(frame, out), None).map(|s| s.speed)).collect();
        // Steps close at 2, 4, 6, 8 and 10 s: a plain one, the one with the freeze (old: 0.25), the one with
        // the resume (old: 1.75), the one after it (old: 1.0), then a plain one again.
        assert_eq!(speeds, vec![Some(1.0), None, None, None, Some(1.0)]);
    }

    #[test]
    fn a_slow_encoder_that_still_advances_every_block_keeps_its_speed() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let timed = |frame, out_s: f64| Progress { frame, drop_frames: 0, out_time_us: Some((out_s * 1e6) as u64), end: false };
        let mut m = StatsMeter::default();
        // 15 frames and 0.25 s of stream per 0.5 s block: half real time.
        let speeds: Vec<Option<f64>> = (0..=8u64).filter_map(|i| m.update(ms(500 * i), &timed(1 + 15 * i, 10.0 + 0.25 * i as f64), None).map(|s| s.speed)).collect();
        assert_eq!(speeds, vec![Some(0.5), Some(0.5)]);
    }

    #[test]
    fn absurd_speed_and_upload_rate_are_bounded() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut m = StatsMeter::default();
        let relay = |bytes| Some(RelaySample { bytes, blocked_ns: 0 });
        let at_us = |frame, out_time_us| Progress { frame, drop_frames: 0, out_time_us: Some(out_time_us), end: false };
        m.update(ms(0), &at_us(1, 0), relay(0));
        let s = m.update(ms(2000), &at_us(2, u64::MAX), relay(u64::MAX / 8)).unwrap();
        assert_eq!(s.speed, None, "outside 0-100");
        assert_eq!(s.sent_kbps, Some(1_000_000), "capped");
        let s = m.update(ms(4000), &at_us(3, 0), relay(0)).unwrap();
        assert_eq!(s.speed, Some(0.0), "an out_time that went back is a stall, not a negative speed");
        let s = m.update(ms(6000), &at_us(4, 200_000_000), relay(0)).unwrap();
        assert_eq!(s.speed, Some(100.0));
    }

    #[test]
    fn a_struggling_stream_is_the_upload_s_fault_only_while_the_relay_waits() {
        assert_eq!(bottleneck(Some(0.25)), Bottleneck::Upload);
        assert_eq!(bottleneck(Some(0.9)), Bottleneck::Upload);
        assert_eq!(bottleneck(Some(0.24)), Bottleneck::Encoder);
        assert_eq!(bottleneck(None), Bottleneck::Encoder, "Direct, or no stats yet");
        let audio = vec!["Discord.exe cannot be separated from steam.exe".to_string()];
        assert_eq!(warnings(&audio, false, None), audio);
        assert_eq!(warnings(&[], true, Some(Bottleneck::Upload)), vec![CPU_WARNING.to_string(), UPLOAD_WARNING.to_string()]);
        assert_eq!(warnings(&[], false, Some(Bottleneck::Encoder)), vec![ENCODER_WARNING.to_string()]);
    }

    /// `AutoLower` fed one step every 2 s from `t0`: what each step put on air.
    fn steps(a: &mut AutoLower, t0: Instant, from: u64, waits: &[f64]) -> Vec<Option<u32>> {
        waits.iter().enumerate().map(|(i, &w)| a.update(t0 + Duration::from_secs(from + 2 * i as u64), Some(w))).collect()
    }

    #[test]
    fn auto_lower_steps_down_from_0_25_at_most_every_4_s_to_the_floor() {
        let t0 = Instant::now();
        let mut a = AutoLower::new(8000);
        assert_eq!(a.update(t0, Some(0.24)), None, "under 0.25");
        assert_eq!(a.update(t0, Some(0.25)), Some(6000), "0.25 exactly steps");
        assert_eq!(steps(&mut a, t0, 2, &[0.9, 0.9, 0.9, 0.9, 0.9, 0.9]), [None, Some(4500), None, Some(4000), None, None], "every 4 s, down to half the Ceiling");
        assert_eq!(a.current(), 4000);

        let mut a = AutoLower::new(1000);
        assert_eq!(a.update(t0, Some(1.0)), None, "the floor of a 1000 Ceiling is 1000");
        let mut a = AutoLower::new(1500);
        assert_eq!(a.update(t0, Some(1.0)), Some(1100), "1125 lands on 100");
        assert_eq!(a.update(t0 + LOWER_MIN_INTERVAL, Some(1.0)), Some(1000), "never under MIN_KBPS");
    }

    #[test]
    fn auto_lower_raises_after_30_s_clean_up_to_the_ceiling() {
        let t0 = Instant::now();
        let mut a = AutoLower::new(8000);
        a.update(t0, Some(0.5));
        a.update(t0 + Duration::from_secs(4), Some(0.5));
        assert_eq!(a.current(), 4500);
        let clean = steps(&mut a, t0, 6, &[0.0; 16]);
        assert_eq!(clean[..15], [None; 15], "under 30 s");
        assert_eq!(clean[15], Some(5300), "30 s after the first clean step: +10 % of the Ceiling");
        assert_eq!(a.update(t0 + Duration::from_secs(38), Some(0.0)), None, "the next one waits 30 s again");
        assert_eq!(a.update(t0 + Duration::from_secs(40), Some(0.05)), None, "0.05 isn't clean");
        let clean = steps(&mut a, t0, 42, &[0.04; 16]);
        assert_eq!(clean[15], Some(6100), "the clock started over at the reading");
        a.ceiling_changed(8000);
        a.current = 7500;
        assert_eq!(a.update(t0 + Duration::from_secs(100), Some(0.0)), None);
        assert_eq!(a.update(t0 + Duration::from_secs(130), Some(0.0)), Some(8000), "lands exactly on the Ceiling");
        assert_eq!(a.update(t0 + Duration::from_secs(160), Some(0.0)), None, "and stays");
    }

    #[test]
    fn a_step_down_resets_the_raise_clock() {
        let t0 = Instant::now();
        let mut a = AutoLower::new(8000);
        a.update(t0, Some(0.3));
        assert_eq!(a.update(t0 + Duration::from_secs(2), Some(0.0)), None);
        assert_eq!(a.update(t0 + Duration::from_secs(28), Some(0.3)), Some(4500));
        assert_eq!(a.update(t0 + Duration::from_secs(32), Some(0.0)), None, "the 30 s of the first clean step don't count");
        assert_eq!(a.update(t0 + Duration::from_secs(62), Some(0.0)), Some(5300));
    }

    #[test]
    fn a_manual_bitrate_starts_auto_lower_over_and_direct_never_steps() {
        let t0 = Instant::now();
        let mut a = AutoLower::new(8000);
        a.update(t0, Some(0.5));
        a.ceiling_changed(10000);
        assert_eq!(a.current(), 10000);
        assert_eq!(a.update(t0 + Duration::from_secs(1), Some(0.5)), Some(7500), "no 4 s wait from the earlier step");
        let mut direct = AutoLower::new(8000);
        assert!((0..30).all(|i| direct.update(t0 + Duration::from_secs(2 * i), None).is_none()));
        assert_eq!(direct.current(), 8000);
    }

    #[test]
    fn exits_are_classified() {
        let mismatch: Result<Side, RelayError> = Err(RelayError::CertificateMismatch);
        let reset: Result<Side, RelayError> = Err(RelayError::Network(io::Error::from(io::ErrorKind::ConnectionReset)));
        let server_closed: Result<Side, RelayError> = Ok(Side::Server);
        let ffmpeg_closed: Result<Side, RelayError> = Ok(Side::Ffmpeg);
        assert_eq!(classify(Some(1), true, "", Some(&reset)), Ended::Requested);
        assert_eq!(classify(Some(1), false, "", Some(&mismatch)), Ended::CertificateMismatch);
        assert_eq!(classify(Some(1), false, "", Some(&reset)), Ended::NetworkDown);
        assert_eq!(classify(Some(1), false, "", Some(&server_closed)), Ended::NetworkDown);
        // At -loglevel error the window closing leaves stderr empty: exit 0 unasked is enough.
        assert_eq!(classify(Some(0), false, "", Some(&ffmpeg_closed)), Ended::WindowClosed);
        assert_eq!(classify(Some(0), false, "[Parsed_gfxcapture_0 @ 1] Capture item closed", None), Ended::WindowClosed);
        // A Start or restart on a window that closed since the list: FFmpeg's whole setup fails.
        let stale = "[Parsed_gfxcapture_0 @ 0000021d] Failed to setup graphics capture for window (0x80070057)\n[Parsed_gfxcapture_0 @ 0000021d] Failed to start WGC thread\n[enc:av1_nvenc @ 0000021e] Could not open encoder before EOF";
        assert_eq!(classify(Some(-22), false, stale, Some(&ffmpeg_closed)), Ended::WindowClosed);
        assert_eq!(classify(Some(1), false, "Error while opening encoder", Some(&ffmpeg_closed)), Ended::Failed("Error while opening encoder".into()));
        assert_eq!(classify(None, false, "", None), Ended::Failed("FFmpeg exited with None".into()));
    }

    #[test]
    fn network_down_retries_forever_with_growing_waits() {
        let mut p = RestartPolicy::default();
        let now = Instant::now();
        let waits: Vec<u64> = (0..8)
            .map(|_| match p.on_end(&Ended::NetworkDown, Duration::from_secs(1), now) {
                Action::Restart(d) => d.as_secs(),
                Action::Stop => panic!("never stops while the network is down"),
            })
            .collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(p.on_end(&Ended::NetworkDown, Duration::from_secs(120), now), Action::Restart(Duration::from_secs(1)), "a long run resets the wait");
    }

    #[test]
    fn failures_restart_3_times_in_60_s() {
        let mut p = RestartPolicy::default();
        let t0 = Instant::now();
        let fail = Ended::Failed("x".into());
        for i in 0..3 {
            assert_eq!(p.on_end(&fail, Duration::from_secs(1), t0 + Duration::from_secs(i)), Action::Restart(Duration::from_secs(1)));
        }
        assert_eq!(p.on_end(&fail, Duration::from_secs(1), t0 + Duration::from_secs(4)), Action::Stop);
        let mut later = RestartPolicy::default();
        for i in 0..3 {
            later.on_end(&fail, Duration::from_secs(1), t0 + Duration::from_secs(i));
        }
        assert_eq!(later.on_end(&fail, Duration::from_secs(1), t0 + Duration::from_secs(70)), Action::Restart(Duration::from_secs(1)), "old failures expire");
    }

    #[test]
    fn final_exits_stop() {
        let mut p = RestartPolicy::default();
        for e in [Ended::Requested, Ended::WindowClosed, Ended::CertificateMismatch] {
            assert_eq!(p.on_end(&e, Duration::from_secs(1), Instant::now()), Action::Stop, "{e:?}");
        }
    }

    #[test]
    fn stderr_keeps_the_last_20_lines() {
        let mut t = StderrTail::default();
        for i in 0..50 {
            t.push(format!("line {i}"));
        }
        let text = t.text();
        assert!(text.starts_with("line 30\n"), "{text}");
        assert!(text.ends_with("line 49"));
        assert_eq!(text.lines().count(), StderrTail::MAX);
    }

    #[test]
    fn without_a_relay_a_refused_publish_is_ffmpeg_s_failure() {
        // Direct mode has no relay: FFmpeg failing to reach the local MediaMTX is its own error,
        // never "Network down" (spec 2026-10-08-direct-mode 3.1).
        assert_eq!(classify(Some(1), false, "Connection refused", None), Ended::Failed("Connection refused".into()));
    }
}
