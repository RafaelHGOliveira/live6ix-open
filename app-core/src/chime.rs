//! The join/leave chime (spec 2026-10-10-app-host-window 5.7), ported from `page.js` `playChime`:
//! two notes 0.12 s apart, rising (660 → 880 Hz) when someone joins and falling when someone
//! leaves. Each note ramps linearly to its peak in 10 ms, then exponentially to 0.0001 at 0.25 s,
//! and stops at 0.26 s. The peak is 0.3 × volume² (squared: the slider feels even to the ear).
//! Samples only: each OS plays them on its default output (Windows: `app/src/chime.rs`, the Mac
//! `app-macos/src/chime.rs` from `wav`).

/// Sample rate and channels of `samples` (interleaved stereo, f32).
pub const RATE: usize = 48_000;
pub const CHANNELS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Rising,
    Falling,
    /// A Clip saved (issue #48): higher than a join, so it can't pass for one.
    Saved,
    /// A save that failed or had nothing new.
    Failed,
}

impl Tone {
    fn notes(self) -> [f64; 2] {
        match self {
            Tone::Rising => [660.0, 880.0],
            Tone::Falling => [880.0, 660.0],
            Tone::Saved => [880.0, 1320.0],
            Tone::Failed => [330.0, 220.0],
        }
    }
}

const SPACING: f64 = 0.12;
const ATTACK: f64 = 0.01;
const DECAY_END: f64 = 0.25;
const STOP: f64 = 0.26;
const FLOOR: f64 = 0.0001;

/// A note's peak for a volume in 0–1 (outside it, clamped; NaN plays nothing).
fn peak(volume: f32) -> f64 {
    if volume.is_nan() {
        return 0.0;
    }
    let v = f64::from(volume.clamp(0.0, 1.0));
    0.3 * v * v
}

/// A note's gain `t` seconds after it starts: Web Audio's linear ramp, then its exponential one,
/// then the value it reached until the oscillator stops.
fn envelope(t: f64, peak: f64) -> f64 {
    if !(0.0..STOP).contains(&t) {
        0.0
    } else if t < ATTACK {
        peak * t / ATTACK
    } else if t < DECAY_END {
        peak * (FLOOR / peak).powf((t - ATTACK) / (DECAY_END - ATTACK))
    } else {
        FLOOR
    }
}

/// The whole chime, interleaved stereo at `RATE`. Empty at volume 0 (the page's `volume <= 0`).
pub fn samples(tone: Tone, volume: f32) -> Vec<f32> {
    let peak = peak(volume);
    if peak <= 0.0 {
        return Vec::new();
    }
    let frames = ((SPACING + STOP) * RATE as f64).round() as usize;
    let mut out = Vec::with_capacity(frames * CHANNELS);
    for i in 0..frames {
        let t = i as f64 / RATE as f64;
        let v: f64 = tone
            .notes()
            .iter()
            .enumerate()
            .map(|(n, f)| {
                let local = t - n as f64 * SPACING;
                envelope(local, peak) * (std::f64::consts::TAU * f * local).sin()
            })
            .sum();
        out.extend([v as f32; CHANNELS]);
    }
    out
}

/// `samples` as a whole WAV file (16-bit PCM, sizes filled in), for a player that takes a file.
/// PCM, not float: a float WAV wants an 18-byte `fmt ` and a `fact` chunk, and every parser takes
/// the 16-byte PCM header.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let frame = (CHANNELS * 2) as u16;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend(b"RIFF");
    w.extend((36 + data).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend((CHANNELS as u16).to_le_bytes());
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * u32::from(frame)).to_le_bytes());
    w.extend(frame.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data.to_le_bytes());
    for s in samples {
        w.extend(pcm(*s).to_le_bytes());
    }
    w
}

/// One sample as 16-bit PCM, clamped to full scale.
fn pcm(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// When a `count` rings the chime (`page.js`): while live, on a change against the last count
/// seen, rising if it went up. Every count, live or not, becomes the one the next is compared to,
/// so a stop (everyone leaves at once) and the first count are no news.
#[derive(Debug, Default)]
pub struct Cue {
    watching: Option<u32>,
}

impl Cue {
    pub fn count(&mut self, watching: u32, live: bool) -> Option<Tone> {
        let before = self.watching.replace(watching)?;
        (live && before != watching).then_some(if watching > before { Tone::Rising } else { Tone::Falling })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Power of `f` in the left channel between `from` and `to` seconds (Goertzel).
    fn power(s: &[f32], f: f64, from: f64, to: f64) -> f64 {
        let (a, b) = ((from * RATE as f64) as usize, (to * RATE as f64) as usize);
        let k = 2.0 * (std::f64::consts::TAU * f / RATE as f64).cos();
        let (mut s1, mut s2) = (0.0, 0.0);
        for i in a..b {
            let s0 = f64::from(s[i * CHANNELS]) + k * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        s1 * s1 + s2 * s2 - k * s1 * s2
    }

    #[test]
    fn the_wav_holds_the_samples_with_their_sizes() {
        let s = samples(Tone::Saved, 0.5);
        let w = wav(&s);
        let u32_at = |i: usize| u32::from_le_bytes(w[i..i + 4].try_into().unwrap());
        let u16_at = |i: usize| u16::from_le_bytes([w[i], w[i + 1]]);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(16), 16, "the PCM-sized fmt chunk");
        assert_eq!(&w[36..40], b"data");
        assert_eq!(u32_at(4) as usize, w.len() - 8);
        assert_eq!(u32_at(40) as usize, s.len() * 2);
        assert_eq!(w.len(), 44 + s.len() * 2);
        assert_eq!(u16_at(20), 1, "PCM");
        assert_eq!(u16_at(22) as usize, CHANNELS);
        assert_eq!(u32_at(24) as usize, RATE);
        assert_eq!(u32_at(28), 192_000, "byte rate");
        assert_eq!(u16_at(32), 4, "block align");
        assert_eq!(u16_at(34), 16, "bits per sample");
        assert_eq!(i16::from_le_bytes([w[44 + 2 * 1000], w[44 + 2 * 1000 + 1]]), (s[1000] * 32767.0).round() as i16);
        assert_eq!(pcm(2.0), i16::MAX);
        assert_eq!(pcm(-2.0), -i16::MAX);
    }

    fn loudest(s: &[f32]) -> f64 {
        s.iter().map(|x| f64::from(x.abs())).fold(0.0, f64::max)
    }

    #[test]
    fn rising_plays_660_then_880_and_falling_the_reverse() {
        let up = samples(Tone::Rising, 0.5);
        assert!(power(&up, 660.0, 0.0, 0.12) > 10.0 * power(&up, 880.0, 0.0, 0.12));
        assert!(power(&up, 880.0, 0.26, 0.38) > 10.0 * power(&up, 660.0, 0.26, 0.38));
        let down = samples(Tone::Falling, 0.5);
        assert!(power(&down, 880.0, 0.0, 0.12) > 10.0 * power(&down, 660.0, 0.0, 0.12));
        assert!(power(&down, 660.0, 0.26, 0.38) > 10.0 * power(&down, 880.0, 0.26, 0.38));
    }

    #[test]
    fn the_peak_is_0_3_times_the_volume_squared() {
        for v in [1.0f32, 0.5, 0.05] {
            let p = 0.3 * f64::from(v) * f64::from(v);
            // The first note alone (the second starts at 0.12 s and overlaps the first's tail).
            let first = &samples(Tone::Rising, v)[..(0.12 * RATE as f64) as usize * CHANNELS];
            let m = loudest(first);
            assert!((0.95 * p..=1.05 * p).contains(&m), "volume {v}: loudest {m}, peak {p}");
        }
    }

    #[test]
    fn nothing_plays_at_volume_zero_and_the_volume_is_clamped() {
        assert!(samples(Tone::Rising, 0.0).is_empty());
        assert!(samples(Tone::Falling, -0.5).is_empty());
        assert!(samples(Tone::Rising, f32::NAN).is_empty());
        assert_eq!(peak(2.0), peak(1.0));
        assert!(loudest(&samples(Tone::Rising, 7.0)) < 0.32, "never above the page's 0.3 peak (+ the overlap)");
    }

    #[test]
    fn both_notes_last_0_38_s_in_stereo() {
        let s = samples(Tone::Rising, 0.5);
        assert_eq!(s.len(), 18_240 * CHANNELS);
        assert!(s.chunks(CHANNELS).all(|f| f[0] == f[1]));
        assert!(s.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn a_count_rings_only_while_live_and_only_on_a_change() {
        let mut cue = Cue::default();
        assert_eq!(cue.count(0, true), None, "the first count is the baseline");
        assert_eq!(cue.count(1, true), Some(Tone::Rising));
        assert_eq!(cue.count(1, true), None);
        assert_eq!(cue.count(3, true), Some(Tone::Rising));
        assert_eq!(cue.count(2, true), Some(Tone::Falling));
        assert_eq!(cue.count(0, false), None, "stopping drops everyone at once: no news");
        assert_eq!(cue.count(1, true), Some(Tone::Rising), "compared with the count seen while stopped");
    }
}
