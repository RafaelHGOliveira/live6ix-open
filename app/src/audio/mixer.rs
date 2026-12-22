//! Mixer by capture time (spec 2026-10-07-obs-style-pipeline-design 5.3): block k holds what every
//! source captured in [10k ms − D, 10(k+1) ms − D) on the stream's timeline (0 = t0). WASAPI
//! loopback sends nothing during silence, so the mixer still emits a block every 10 ms and leaves
//! silence where nothing was captured. No priming and no ceiling: every sample waits D, so a packet
//! late or in a burst by up to D costs nothing.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
/// Frames in a 10 ms block.
pub const FRAMES: usize = RATE / 100;
/// 10 ms of interleaved samples.
pub const BLOCK: usize = FRAMES * CHANNELS;
/// Every sample leaves the mixer D after its capture, in seconds (R13: the microphone's p99.9
/// latency under load, 43.9 ms, + 10).
pub const D: f64 = 0.054;
const FRAME: f64 = 1.0 / RATE as f64;
/// A packet this close to where its run expects it continues the run (spec 5.2).
const JOIN: f64 = 0.005;
/// The same for a time read from an arrival (the process loopback, or a packet whose stamp can't be
/// used), whose jitter reaches 7.4 ms over its median (R13).
const JOIN_ARRIVALS: f64 = 0.020;
/// A forward jump shorter than this, with frames still waiting, is a gap filled with silence.
const LONGEST_GAP: f64 = 1.0;
/// Mean drift over the last second that starts a 481/479 block (spec 5.3).
const DRIFT: f64 = 0.001;
/// Packets in that second.
const WINDOW: usize = 100;

/// One WASAPI packet: its capture time and its arrival, in seconds on the stream's timeline.
/// `estimated`: `t` is the arrival minus the type's latency, since its stamp couldn't be used.
pub struct Packet {
    pub t: f64,
    pub arrival: f64,
    pub estimated: bool,
    pub samples: Vec<f32>,
}

/// Where a source's place and drift come from: its WASAPI stamps, or its arrivals (the process
/// loopback, whose stamps follow its own sample count and carry no clock, R13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Stamps,
    Arrivals,
}

pub struct Queue {
    clock: Clock,
    frames: VecDeque<[f32; CHANNELS]>,
    /// Capture time of `frames[0]`; with no frames, of the next frame the run expects.
    head: f64,
    started: bool,
    /// Arrival minus capture, settled over the first second (`Clock::Arrivals`).
    lag: f64,
    settled: bool,
    /// Where each recent packet belongs minus where its run put it, in seconds.
    errors: VecDeque<f64>,
    /// Blocks in which the source ran dry mid-run.
    pub gaps: u64,
    /// Times frames were dropped because they were captured before their block started.
    pub late: u64,
    /// Blocks that consumed 481 or 479 frames.
    pub corrections: u64,
    /// The capture ended; the mixer drops the source once it is empty.
    pub closed: bool,
}

pub type SharedQueue = Arc<Mutex<Queue>>;

pub fn queue(clock: Clock) -> SharedQueue {
    Arc::new(Mutex::new(Queue {
        clock,
        frames: VecDeque::new(),
        head: 0.0,
        started: false,
        lag: 0.0,
        settled: clock == Clock::Stamps,
        errors: VecDeque::new(),
        gaps: 0,
        late: 0,
        corrections: 0,
        closed: false,
    }))
}

impl Queue {
    fn tail(&self) -> f64 {
        self.head + self.frames.len() as f64 * FRAME
    }

    /// Mean drift over the last second, in seconds (negative: the source's count runs ahead of
    /// its clock, so it must be consumed faster).
    pub fn drift(&self) -> f64 {
        if self.errors.is_empty() { 0.0 } else { self.errors.iter().sum::<f64>() / self.errors.len() as f64 }
    }

    fn record(&mut self, error: f64) {
        self.errors.push_back(error);
        if self.errors.len() > WINDOW {
            self.errors.pop_front();
        }
        if !self.settled && self.errors.len() == WINDOW {
            // The first second sets the arrival lag; drift is measured from there.
            let mean = self.drift();
            self.lag += mean;
            for e in &mut self.errors {
                *e -= mean;
            }
            self.settled = true;
        }
    }
}

pub fn push(queue: &SharedQueue, p: Packet) {
    let mut q = queue.lock().unwrap();
    if !q.started {
        q.started = true;
        q.lag = p.arrival - p.t;
        q.head = p.t;
    } else {
        let (at, join) = match q.clock {
            Clock::Stamps => (p.t, if p.estimated { JOIN_ARRIVALS } else { JOIN }),
            Clock::Arrivals => (p.arrival - q.lag, JOIN_ARRIVALS),
        };
        let error = at - q.tail();
        if error.abs() <= join {
            q.record(error);
        } else if error > 0.0 && error < LONGEST_GAP && !q.frames.is_empty() {
            // A gap while earlier frames still wait: silence up to the packet keeps it in place.
            let pad = (error * RATE as f64).round() as usize;
            q.frames.extend(std::iter::repeat_n([0.0; CHANNELS], pad));
            q.errors.clear();
        } else if error < 0.0 && at > q.head && !q.frames.is_empty() {
            // A step back while frames wait: the frames it overlaps go, the earlier ones still play.
            let keep = ((at - q.head) * RATE as f64).round() as usize;
            q.frames.truncate(keep);
            q.late += 1;
            q.errors.clear();
        } else {
            // A jump back, a long silence, or a source that went quiet: a new run where it belongs.
            if !q.frames.is_empty() {
                q.late += 1;
            }
            q.frames.clear();
            q.head = at;
            q.errors.clear();
        }
    }
    q.frames.extend(p.samples.as_chunks::<CHANNELS>().0.iter().copied());
}

/// Adds this source's share of the block that starts at `w` (seconds on the timeline) into `out`.
fn take(q: &mut Queue, w: f64, out: &mut [f32]) {
    if !q.started {
        return;
    }
    // Frames captured before the block starts are late: they never play.
    let behind = ((w - q.head) * RATE as f64).round();
    if behind > 0.0 {
        let n = (behind as usize).min(q.frames.len());
        if n > 0 {
            q.frames.drain(..n);
            q.late += 1;
        }
        q.head += n as f64 * FRAME;
    }
    if q.frames.is_empty() {
        return;
    }
    let lead = ((q.head - w) * RATE as f64).round().clamp(0.0, FRAMES as f64) as usize;
    let need = FRAMES - lead;
    let drift = if q.settled && q.errors.len() == WINDOW { q.drift() } else { 0.0 };
    let correction: isize = match (lead, q.frames.len() > FRAMES) {
        (0, true) if drift < -DRIFT => 1,
        (0, true) if drift > DRIFT => -1,
        _ => 0,
    };
    if correction == 0 {
        let n = need.min(q.frames.len());
        for (j, f) in q.frames.drain(..n).enumerate() {
            let i = (lead + j) * CHANNELS;
            out[i] += f[0];
            out[i + 1] += f[1];
        }
        if n < need {
            q.gaps += 1;
        }
        q.head += n as f64 * FRAME;
    } else {
        // 481 frames squeezed into 480 (or 479 stretched), linearly, reading one frame past the
        // end so the next block goes on where this one stops.
        let used = (FRAMES as isize + correction) as usize;
        for j in 0..FRAMES {
            let x = j as f64 * used as f64 / FRAMES as f64;
            let i = x as usize;
            let frac = (x - i as f64) as f32;
            let (a, b) = (q.frames[i], q.frames[(i + 1).min(q.frames.len() - 1)]);
            for c in 0..CHANNELS {
                out[j * CHANNELS + c] += a[c] + (b[c] - a[c]) * frac;
            }
        }
        q.frames.drain(..used);
        // The block's real time passed while the run's count moved `used` frames.
        q.head += FRAMES as f64 * FRAME;
        for e in &mut q.errors {
            *e += correction as f64 * FRAME;
        }
        q.corrections += 1;
    }
}

/// What the sources counted (spec 2026-10-07 section 1 compares them before and after).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub gaps: u64,
    pub late: u64,
    pub corrections: u64,
}

impl Counts {
    fn add(&mut self, q: &Queue) {
        self.gaps += q.gaps;
        self.late += q.late;
        self.corrections += q.corrections;
    }
}

#[derive(Default)]
pub struct Mixer {
    inputs: Vec<SharedQueue>,
    /// The counts of the sources that left the mix.
    left: Counts,
}

impl Mixer {
    pub fn add(&mut self, queue: SharedQueue) {
        self.inputs.push(queue);
    }

    pub fn len(&self) -> usize {
        self.inputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }

    /// Every source's counts, those that left included.
    pub fn counts(&self) -> Counts {
        let mut c = self.left;
        for q in &self.inputs {
            c.add(&q.lock().unwrap());
        }
        c
    }

    /// Block k: what was captured in [10k ms − D, 10(k+1) ms − D), summed and limited.
    pub fn next_block(&mut self, k: u64) -> Vec<f32> {
        let left = &mut self.left;
        self.inputs.retain(|q| {
            let q = q.lock().unwrap();
            let gone = q.closed && q.frames.is_empty();
            if gone {
                left.add(&q);
            }
            !gone
        });
        let w = k as f64 * 0.01 - D;
        let mut block = vec![0f32; BLOCK];
        for q in &self.inputs {
            take(&mut q.lock().unwrap(), w, &mut block);
        }
        for s in &mut block {
            *s = s.clamp(-1.0, 1.0);
        }
        block
    }
}

pub fn to_bytes(block: &[f32]) -> Vec<u8> {
    block.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// The 44-byte WAV header that opens FFmpeg's audio pipe, before the first block: IEEE float
/// (format tag 3), 48 kHz, 2 channels, 32 bits, with the RIFF and `data` sizes at 0xFFFFFFFF, which
/// FFmpeg's wav demuxer reads as "no end" ("Ignoring maximum wav data size", a warning below the
/// app's log level). The blocks that follow are the same f32le bytes as before.
pub fn wav_header() -> [u8; 44] {
    let (rate, channels, bytes) = (RATE as u32, CHANNELS as u16, 4u16);
    let frame = channels * bytes;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&3u16.to_le_bytes());
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * frame as u32).to_le_bytes());
    h[32..34].copy_from_slice(&frame.to_le_bytes());
    h[34..36].copy_from_slice(&(bytes * 8).to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    h
}

/// Block n − 1 at t0 + 10n ms, on absolute deadlines (no drift), until `stop` or the receiver
/// closes; blocks whose deadline passed before the clock started go out at once (spec 5.1). New
/// sources arrive through `new_inputs` (include mode adds apps as they start playing).
pub fn run_clock(
    mut mixer: Mixer,
    new_inputs: std::sync::mpsc::Receiver<SharedQueue>,
    out: tokio::sync::mpsc::Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    t0: Instant,
) {
    let _mmcss = super::mmcss::Mmcss::audio();
    for n in 1u64.. {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let deadline = t0 + Duration::from_millis(10 * n);
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        while let Ok(q) = new_inputs.try_recv() {
            mixer.add(q);
        }
        if out.blocking_send(to_bytes(&mixer.next_block(n - 1))).is_err() {
            break;
        }
    }
    let c = mixer.counts();
    eprintln!("audio: {} gaps, {} late, {} drift corrections", c.gaps, c.late, c.corrections);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wav_header_describes_an_endless_f32_stereo_stream() {
        let h = wav_header();
        let u16_at = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
        assert_eq!(u16_at(20), 3, "IEEE float");
        assert_eq!(u16_at(22), 2, "channels");
        assert_eq!(u32_at(24), 48_000, "rate");
        assert_eq!(u16_at(34), 32, "bits");
        assert_eq!(u32_at(4), u32::MAX, "RIFF size: no end");
        assert_eq!(u32_at(40), u32::MAX, "data size: no end");
    }

    /// A source for `simulate`: packet i holds frames 480·i… with `value(frame)` on both
    /// channels, captured at `stamp(i)` and arriving at `arrive(i, stamp)` (None: never sent).
    struct Source {
        queue: SharedQueue,
        stamp: Box<dyn Fn(usize) -> f64>,
        arrive: Box<dyn Fn(usize, f64) -> Option<f64>>,
        value: Box<dyn Fn(usize) -> f32>,
        /// Its packets' times come from arrivals, not WASAPI stamps (`Packet::estimated`).
        estimated: bool,
        next: usize,
    }

    impl Source {
        fn estimated(mut self) -> Source {
            self.estimated = true;
            self
        }
    }

    fn source(
        clock: Clock,
        stamp: impl Fn(usize) -> f64 + 'static,
        arrive: impl Fn(usize, f64) -> Option<f64> + 'static,
        value: impl Fn(usize) -> f32 + 'static,
    ) -> Source {
        Source { queue: queue(clock), stamp: Box::new(stamp), arrive: Box::new(arrive), value: Box::new(value), estimated: false, next: 0 }
    }

    /// A clock `ppm` faster than the stream's: packet i captured at i·10 ms of it.
    fn steady(ppm: f64) -> impl Fn(usize) -> f64 {
        move |i| i as f64 * 0.01 / (1.0 + ppm * 1e-6)
    }

    /// The clock's view: block k goes out at (k + 1)·10 ms, after every packet that arrived by
    /// then was pushed (in order, per source). `sink` sees each block.
    fn simulate(sources: &mut [Source], seconds: f64, mut sink: impl FnMut(u64, &[f32])) {
        let mut m = Mixer::default();
        for s in sources.iter() {
            m.add(s.queue.clone());
        }
        let blocks = (seconds * 100.0).round() as u64;
        let packets = blocks as usize + 200;
        for k in 0..blocks {
            let now = (k + 1) as f64 * 0.01;
            for s in sources.iter_mut() {
                while s.next < packets {
                    let t = (s.stamp)(s.next);
                    match (s.arrive)(s.next, t) {
                        None => s.next += 1,
                        Some(a) if a <= now => {
                            let samples = (0..FRAMES).flat_map(|j| {
                                let v = (s.value)(s.next * FRAMES + j);
                                [v, v]
                            });
                            push(&s.queue, Packet { t, arrival: a, estimated: s.estimated, samples: samples.collect() });
                            s.next += 1;
                        }
                        Some(_) => break,
                    }
                }
            }
            sink(k, &m.next_block(k));
        }
    }

    /// Output frame index of a capture time: it plays D later.
    fn frame_of(t: f64) -> usize {
        ((t + D) * RATE as f64).round() as usize
    }

    #[test]
    fn empty_mixer_still_emits_silence() {
        let b = Mixer::default().next_block(0);
        assert_eq!(b.len(), BLOCK);
        assert!(b.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn two_sources_with_different_latencies_come_out_aligned_to_the_sample() {
        let click = |n: usize| if n == 1000 { 0.25 } else { 0.0 };
        let mut sources = [
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.020), click),
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.050), click),
        ];
        let mut hits = Vec::new();
        simulate(&mut sources, 1.0, |k, b| {
            for (j, f) in b.chunks(2).enumerate() {
                if f[0] != 0.0 {
                    hits.push((k as usize * FRAMES + j, f[0]));
                }
            }
        });
        assert_eq!(hits, vec![(frame_of(1000.0 / RATE as f64), 0.5)]);
    }

    #[test]
    fn sources_are_summed_and_limited() {
        let mut quiet = [
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.01), |_| 0.25),
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.01), |_| 0.25),
        ];
        let mut last = Vec::new();
        simulate(&mut quiet, 0.5, |_, b| last = b.to_vec());
        assert!(last.iter().all(|&s| (s - 0.5).abs() < 1e-6));
        let mut loud = [
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.01), |_| 0.7),
            source(Clock::Stamps, steady(0.0), |_, t| Some(t + 0.01), |_| 0.7),
        ];
        simulate(&mut loud, 0.5, |_, b| last = b.to_vec());
        assert!(last.iter().all(|&s| s == 1.0));
    }

    #[test]
    fn plus_and_minus_200_ppm_over_10_minutes_give_no_gaps_no_drops_and_drift_within_1_ms() {
        for ppm in [200.0, -200.0] {
            let mut sources = [source(Clock::Stamps, steady(ppm), |_, t| Some(t + 0.020), |_| 0.5)];
            let start = frame_of(0.0);
            let mut holes = 0;
            simulate(&mut sources, 600.0, |k, b| {
                for (j, f) in b.chunks(2).enumerate() {
                    if k as usize * FRAMES + j >= start && (f[0] - 0.5).abs() > 1e-6 {
                        holes += 1;
                    }
                }
            });
            let q = sources[0].queue.lock().unwrap();
            assert_eq!((holes, q.gaps, q.late), (0, 0, 0), "{ppm} ppm");
            assert!(q.corrections > 0, "{ppm} ppm");
            assert!(q.drift().abs() <= 0.0011, "{ppm} ppm: drift {}", q.drift());
        }
    }

    #[test]
    fn a_burst_of_d_minus_5_ms_costs_nothing() {
        // Packets 200–204 stall and arrive together, the first 49 ms after its capture.
        let mut sources = [source(Clock::Stamps, steady(0.0), |i, t| Some(if (200..205).contains(&i) { 2.049 } else { t + 0.01 }), |_| 0.5)];
        let start = frame_of(0.0);
        let mut holes = 0;
        simulate(&mut sources, 4.0, |k, b| {
            for (j, f) in b.chunks(2).enumerate() {
                if k as usize * FRAMES + j >= start && f[0] != 0.5 {
                    holes += 1;
                }
            }
        });
        let q = sources[0].queue.lock().unwrap();
        assert_eq!((holes, q.gaps, q.late), (0, 0, 0));
    }

    #[test]
    fn a_300_ms_silence_gives_silence_then_the_sound_in_place() {
        // A loopback sends nothing while nothing plays: no packets captured in [2.0, 2.3) s.
        let mut sources = [source(Clock::Stamps, steady(0.0), |i, t| (!(200..230).contains(&i)).then_some(t + 0.01), |_| 0.5)];
        let mut out = Vec::new();
        simulate(&mut sources, 4.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        let (quiet_from, back_at) = (frame_of(2.0), frame_of(2.3));
        assert_eq!(out[quiet_from - 1], 0.5);
        assert!(out[quiet_from..back_at].iter().all(|&s| s == 0.0));
        assert_eq!(out[back_at], 0.5);
        assert_eq!(sources[0].queue.lock().unwrap().late, 0);
    }

    #[test]
    fn a_late_packet_is_dropped_and_counted_and_the_next_ones_play_in_place() {
        // From packet 300 on, nothing arrives before 3.074 s: packet 300 is 20 ms past D.
        let mut sources = [source(Clock::Stamps, steady(0.0), |i, t| Some(if i >= 300 { (t + 0.01).max(3.074) } else { t + 0.01 }), |_| 0.5)];
        let mut out = Vec::new();
        simulate(&mut sources, 4.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        assert!(sources[0].queue.lock().unwrap().late >= 1);
        assert_eq!(out[frame_of(3.0)], 0.0, "packet 300 never plays");
        assert_eq!(out[frame_of(3.1)], 0.5, "the stream is back in place");
    }

    #[test]
    fn a_forward_jump_while_frames_wait_is_filled_with_silence() {
        // A stamp discontinuity: from packet 200 the stamps are 30 ms ahead of the run. (A new
        // default device is reopened after the queue drained, so it starts a new run instead.)
        let stamp = |i: usize| i as f64 * 0.01 + if i >= 200 { 0.03 } else { 0.0 };
        let mut sources = [source(Clock::Stamps, stamp, |_, t| Some(t + 0.01), |_| 0.5)];
        let mut out = Vec::new();
        simulate(&mut sources, 3.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        assert_eq!(out[frame_of(2.0) - 1], 0.5);
        assert!(out[frame_of(2.0)..frame_of(2.03)].iter().all(|&s| s == 0.0));
        assert_eq!(out[frame_of(2.03)], 0.5);
        assert_eq!(sources[0].queue.lock().unwrap().late, 0);
    }

    #[test]
    fn a_backward_step_while_frames_wait_drops_only_the_overlap() {
        // From packet 200 the stamps are 30 ms behind the run: the 30 ms they overlap go, the
        // frames queued before them still play.
        let stamp = |i: usize| i as f64 * 0.01 - if i >= 200 { 0.03 } else { 0.0 };
        let mut sources = [source(Clock::Stamps, stamp, |_, t| Some(t + 0.01), |_| 0.5)];
        let mut out = Vec::new();
        simulate(&mut sources, 3.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        let holes = out[frame_of(0.0)..].iter().filter(|&&s| s != 0.5).count();
        assert_eq!(holes, 0);
        assert_eq!(sources[0].queue.lock().unwrap().late, 1);
    }

    #[test]
    fn a_stamp_less_microphone_with_jittery_arrivals_plays_without_holes() {
        // No usable QPC: times are arrival minus the type's latency, so they carry arrival jitter
        // (packet 200 placed 10 ms late, the next one back in step).
        let stamp = |i: usize| if i == 200 { 2.01 } else { i as f64 * 0.01 };
        let mut sources = [source(Clock::Stamps, stamp, |_, t| Some(t + 0.0209), |_| 0.5).estimated()];
        let mut out = Vec::new();
        simulate(&mut sources, 3.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        let holes = out[frame_of(0.0)..].iter().filter(|&&s| s != 0.5).count();
        let q = sources[0].queue.lock().unwrap();
        assert_eq!((holes, q.gaps, q.late), (0, 0, 0));
    }

    #[test]
    fn a_440_hz_sine_through_corrections_has_no_jump_above_its_own() {
        let sine = |n: usize| 0.5 * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / RATE as f64).sin() as f32;
        let mut sources = [source(Clock::Stamps, steady(1000.0), |_, t| Some(t + 0.02), sine)];
        let mut out: Vec<f32> = Vec::new();
        simulate(&mut sources, 10.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        let own = 0.5 * 2.0 * std::f32::consts::PI * 440.0 / RATE as f32 * 1.001;
        let worst = out[frame_of(0.0)..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(sources[0].queue.lock().unwrap().corrections > 0);
        assert!(worst <= own * 1.05, "worst step {worst}, the sine's own {own}");
    }

    #[test]
    fn a_process_loopback_is_kept_in_place_by_its_arrivals() {
        // Its stamps follow its sample count (no clock); its real capture runs 1000 ppm fast.
        let real = steady(1000.0);
        let mut sources = [source(Clock::Arrivals, steady(0.0), move |i, _| Some(real(i) + 0.0103), |_| 0.5)];
        simulate(&mut sources, 120.0, |_, _| {});
        let q = sources[0].queue.lock().unwrap();
        assert_eq!((q.gaps, q.late), (0, 0));
        assert!(q.corrections > 0);
    }

    #[test]
    fn a_process_loopback_that_resumes_after_silence_plays_at_its_arrival() {
        // 500 ms of silence: no packets, and the stamps carry on from the count as if none passed.
        let real = |i: usize| if i < 200 { i as f64 * 0.01 } else { (i + 50) as f64 * 0.01 };
        let mut sources = [source(Clock::Arrivals, steady(0.0), move |i, _| Some(real(i) + 0.0103), |_| 0.5)];
        let mut out = Vec::new();
        simulate(&mut sources, 4.0, |_, b| out.extend(b.chunks(2).map(|f| f[0])));
        let back = out[frame_of(2.0)..].iter().position(|&s| s != 0.0).unwrap() + frame_of(2.0);
        assert!(back.abs_diff(frame_of(2.5)) <= 2, "back at {back}, expected {}", frame_of(2.5));
        assert_eq!(sources[0].queue.lock().unwrap().late, 0);
    }

    #[test]
    fn closed_and_empty_sources_leave_the_mix() {
        let mut m = Mixer::default();
        let q = queue(Clock::Stamps);
        m.add(q.clone());
        q.lock().unwrap().closed = true;
        m.next_block(0);
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn the_counts_of_a_source_that_left_stay_in_the_totals() {
        let mut m = Mixer::default();
        let (gone, live) = (queue(Clock::Stamps), queue(Clock::Stamps));
        m.add(gone.clone());
        m.add(live.clone());
        {
            let mut q = gone.lock().unwrap();
            (q.gaps, q.late, q.corrections, q.closed) = (1, 2, 3, true);
        }
        live.lock().unwrap().late = 5;
        m.next_block(0);
        assert_eq!(m.len(), 1);
        assert_eq!(m.counts(), Counts { gaps: 1, late: 7, corrections: 3 });
    }

    #[test]
    fn clock_emits_a_block_every_10_ms_without_any_source() {
        let (_tx, inputs) = std::sync::mpsc::channel();
        let (out, mut blocks) = tokio::sync::mpsc::channel(1000);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let t0 = Instant::now();
        let clock = std::thread::spawn(move || run_clock(Mixer::default(), inputs, out, s, t0));
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
        clock.join().unwrap();
        let mut n = 0;
        while let Ok(b) = blocks.try_recv() {
            assert_eq!(b.len(), BLOCK * 4);
            assert!(b.iter().all(|&x| x == 0));
            n += 1;
        }
        assert!((25..=35).contains(&n), "{n} blocks in 300 ms");
    }

    #[test]
    fn blocks_whose_deadline_passed_before_the_clock_started_go_out_at_once() {
        let (_tx, inputs) = std::sync::mpsc::channel();
        let (out, mut blocks) = tokio::sync::mpsc::channel(1000);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        // 10 s of blocks are due: they take milliseconds at once, 10 s if each waits its turn. A
        // thread that a busy machine starts late still ends far under the limit.
        let started = Instant::now();
        let clock = std::thread::spawn(move || run_clock(Mixer::default(), inputs, out, s, started - Duration::from_secs(10)));
        for n in 0..1000 {
            assert!(blocks.blocking_recv().is_some(), "the clock ended after {n} blocks");
        }
        let took = started.elapsed();
        stop.store(true, Ordering::Relaxed);
        clock.join().unwrap();
        assert!(took < Duration::from_secs(5), "{took:?}");
    }
}
