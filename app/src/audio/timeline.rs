//! The stream's zero and each WASAPI packet's capture time on it (spec 2026-10-07 5.1–5.2, R13).
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// WASAPI's `u64QPCPosition` unit: 100 ns.
const UNIT: f64 = 1e7;

/// QPC now, in 100 ns units.
pub fn qpc_now() -> u64 {
    let (mut count, mut freq) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (count as u128 * 10_000_000 / freq as u128) as u64
}

/// Seconds from `t0` to `qpc`, both in 100 ns.
pub fn seconds(qpc: u64, t0: u64) -> f64 {
    (qpc as f64 - t0 as f64) / UNIT
}

/// The stream's zero (spec 5.1), read together before FFmpeg's spawn: QPC for the audio, the
/// `Instant` for the mixer's deadlines, the wall clock in µs for the video's latch (FFmpeg's
/// `RTCTIME`).
#[derive(Clone, Copy, Debug)]
pub struct T0 {
    pub instant: Instant,
    pub qpc: u64,
    pub wall_us: i64,
}

impl T0 {
    pub fn now() -> T0 {
        let qpc = qpc_now();
        let instant = Instant::now();
        T0 { instant, qpc, wall_us: wall_now_us() }
    }
}

/// The wall clock in µs since the Unix epoch (FFmpeg's `RTCTIME`).
pub fn wall_now_us() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// How far the wall clock moved against the monotonic one since `t0`, in µs. The video's latch reads
/// the wall clock at its first frame, so a step before it (NTP, a manual change) shifts the video
/// by that much until the next start.
pub fn wall_step(t0: &T0, wall_us: i64, instant: Instant) -> i64 {
    (wall_us - t0.wall_us) - instant.duration_since(t0.instant).as_micros() as i64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Device,
    Process,
    Microphone,
}

/// Arrival minus capture at p50 per type (R13), for a packet whose stamp can't be used.
fn latency(kind: Kind) -> f64 {
    match kind {
        Kind::Device => -0.0073,
        Kind::Process => 0.0103,
        Kind::Microphone => 0.0209,
    }
}

/// WASAPI's stamp (QPC of the packet's first frame) is the capture time when it is there, unflagged
/// and within 1 s of the arrival.
pub fn usable(stamp: u64, timestamp_error: bool, arrival: u64) -> bool {
    stamp > 0 && !timestamp_error && (arrival as f64 - stamp as f64).abs() < UNIT
}

/// A packet's capture time in seconds from `t0`: its stamp when `usable`, otherwise the arrival
/// minus the type's latency (R13 measured latency as arrival minus that stamp).
pub fn capture_time(kind: Kind, stamp: u64, timestamp_error: bool, arrival: u64, t0: u64) -> f64 {
    if usable(stamp, timestamp_error, arrival) { seconds(stamp, t0) } else { seconds(arrival, t0) - latency(kind) }
}

/// Packets read together in one wake share its arrival; each one really arrived before the frames
/// read after it were captured, so a burst keeps its spacing instead of landing at one instant.
pub fn backdate(arrival: u64, frames: &[usize]) -> Vec<u64> {
    let mut after = 0u64;
    let mut times: Vec<u64> = frames
        .iter()
        .rev()
        .map(|&n| {
            let t = arrival.saturating_sub(after * 10_000_000 / super::mixer::RATE as u64);
            after += n as u64;
            t
        })
        .collect();
    times.reverse();
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZERO: u64 = 50_000_000_000; // t0, 5000 s after boot, in 100 ns

    #[test]
    fn a_usable_stamp_is_the_capture_time() {
        let t = capture_time(Kind::Microphone, ZERO + 20_000_000, false, ZERO + 20_200_000, ZERO);
        assert!((t - 2.0).abs() < 1e-9, "{t}");
        // The device loopback's stamp runs ahead of its arrival (R13) and is still the capture time.
        let d = capture_time(Kind::Device, ZERO + 20_000_000, false, ZERO + 19_930_000, ZERO);
        assert!((d - 2.0).abs() < 1e-9, "{d}");
    }

    #[test]
    fn a_missing_or_flagged_stamp_falls_back_to_arrival_minus_the_type_latency() {
        let arrival = ZERO + 30_000_000;
        assert!((capture_time(Kind::Microphone, 0, false, arrival, ZERO) - (3.0 - 0.0209)).abs() < 1e-9);
        assert!((capture_time(Kind::Microphone, ZERO + 1, true, arrival, ZERO) - (3.0 - 0.0209)).abs() < 1e-9);
        assert!((capture_time(Kind::Process, 0, false, arrival, ZERO) - (3.0 - 0.0103)).abs() < 1e-9);
        assert!((capture_time(Kind::Device, 0, false, arrival, ZERO) - (3.0 + 0.0073)).abs() < 1e-9);
    }

    #[test]
    fn a_stamp_a_second_away_from_its_arrival_is_not_used() {
        let arrival = ZERO + 30_000_000;
        let t = capture_time(Kind::Microphone, arrival - 15_000_000, false, arrival, ZERO);
        assert!((t - (3.0 - 0.0209)).abs() < 1e-9, "{t}");
    }

    #[test]
    fn packets_read_in_one_wake_keep_their_spacing() {
        // Three 10 ms packets read together at 1 s: each arrived when the ones after it were not
        // captured yet.
        assert_eq!(backdate(10_000_000, &[480, 480, 480]), vec![9_800_000, 9_900_000, 10_000_000]);
        assert_eq!(backdate(10_000_000, &[441]), vec![10_000_000]);
        assert!(backdate(10_000_000, &[]).is_empty());
    }

    #[test]
    fn usable_says_whether_the_stamp_is_the_capture_time() {
        let arrival = ZERO + 30_000_000;
        assert!(usable(arrival - 200_000, false, arrival));
        assert!(!usable(0, false, arrival));
        assert!(!usable(arrival, true, arrival));
        assert!(!usable(arrival - 15_000_000, false, arrival));
    }

    #[test]
    fn qpc_now_counts_in_100_ns() {
        let a = qpc_now();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let b = qpc_now();
        assert!((400_000..1_500_000).contains(&(b - a)), "{}", b - a);
        assert!((seconds(b, a) - (b - a) as f64 / 1e7).abs() < 1e-12);
    }

    #[test]
    fn a_wall_clock_step_after_t0_is_measured_against_the_monotonic_clock() {
        let t0 = T0::now();
        let later = t0.instant + std::time::Duration::from_millis(300);
        assert_eq!(wall_step(&t0, t0.wall_us + 300_000, later), 0);
        assert_eq!(wall_step(&t0, t0.wall_us + 340_000, later), 40_000, "the wall clock jumped 40 ms ahead");
        assert_eq!(wall_step(&t0, t0.wall_us + 250_000, later), -50_000);
    }

    #[test]
    fn t0_reads_the_wall_clock_in_microseconds() {
        let t0 = T0::now();
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as i64;
        assert!((wall - t0.wall_us).abs() < 1_000_000, "{} vs {wall}", t0.wall_us);
        assert!(t0.qpc > 0);
    }
}
