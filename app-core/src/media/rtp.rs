//! What the hub reads of FFmpeg's `rtp` muxer output: the header's marker and timestamp, whether a
//! video packet starts a keyframe a Viewer can join at, and the wall clock each packet stands for
//! (the sender reports' mapping, hence the Viewers' audio and video sync).
use crate::protocol::Codec;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// One RTP packet of FFmpeg's: header parsed, payload kept as it came.
pub struct Packet {
    pub video: bool,
    pub ts: u32,
    pub marker: bool,
    pub payload: std::sync::Arc<[u8]>,
    /// First packet of a keyframe (parameter sets or IRAP start, or an AV1 new coded video sequence),
    /// not a later one of a keyframe whose start the ingest saw.
    pub key: bool,
    /// The wall clock this timestamp stands for (`Clock`), not the packet's arrival.
    pub at: Instant,
}

/// Whether this is an RTCP packet (version 2, packet type 200 to 204: SR, RR, SDES, BYE, APP), which
/// has the shape of an RTP header with the marker bit set and a payload type of 72 to 76.
pub fn is_rtcp(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] >> 6 == 2 && matches!(b[1] & 0x7f, 72..=76)
}

/// The payload type and the SSRC of an RTP packet's header.
pub fn pt_and_ssrc(b: &[u8]) -> Option<(u8, u32)> {
    (b.len() >= 12).then(|| (b[1] & 0x7f, u32::from_be_bytes([b[8], b[9], b[10], b[11]])))
}

/// The marker bit, the timestamp and the payload of an RTP packet; none when it isn't one (version 2,
/// not RTCP, at least a byte of payload once the CSRCs, the extension and the padding are out).
pub fn parse(b: &[u8]) -> Option<(bool, u32, &[u8])> {
    if b.len() < 12 || b[0] >> 6 != 2 || is_rtcp(b) {
        return None;
    }
    let mut off = 12 + 4 * (b[0] & 0x0f) as usize;
    if b[0] & 0x10 != 0 {
        let words = u16::from_be_bytes([*b.get(off + 2)?, *b.get(off + 3)?]) as usize;
        off += 4 + 4 * words;
    }
    let mut end = b.len();
    if b[0] & 0x20 != 0 {
        end = end.checked_sub(*b.last()? as usize)?;
    }
    if off >= end {
        return None;
    }
    Some((b[1] & 0x80 != 0, u32::from_be_bytes([b[4], b[5], b[6], b[7]]), &b[off..end]))
}

/// Whether this payload starts a keyframe a new Viewer can join at: H.264 an SPS or IDR (type 7 or
/// 5, alone, in a STAP-A or as the start of a FU-A), H.265 a VPS or IRAP (32, 16 to 21; in an AP or
/// as the start of an FU), AV1 the N bit of the aggregation header (a new coded video sequence).
pub fn key_start(codec: Codec, p: &[u8]) -> bool {
    let Some(&first) = p.first() else { return false };
    let be16 = |i: usize| p.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as usize);
    match codec {
        Codec::H264 => match first & 0x1f {
            24 => {
                let mut i = 1;
                while let Some(size) = be16(i) {
                    if p.get(i + 2).is_some_and(|n| matches!(n & 0x1f, 5 | 7)) {
                        return true;
                    }
                    i += 2 + size;
                }
                false
            }
            28 => p.get(1).is_some_and(|f| f & 0x80 != 0 && f & 0x1f == 5),
            n => matches!(n, 5 | 7),
        },
        Codec::H265 => match (first >> 1) & 0x3f {
            48 => {
                let mut i = 2;
                while let Some(size) = be16(i) {
                    if p.get(i + 2).is_some_and(|n| matches!((n >> 1) & 0x3f, 32 | 16..=21)) {
                        return true;
                    }
                    i += 2 + size;
                }
                false
            }
            49 => p.get(2).is_some_and(|f| f & 0x80 != 0 && matches!(f & 0x3f, 16..=21)),
            t => matches!(t, 32 | 16..=21),
        },
        Codec::Av1 => first & 0x08 != 0,
    }
}

/// Whether this payload holds a parameter set: H.264's SPS or H.265's VPS, alone or aggregated; for AV1,
/// the sequence header (its coded video sequence's first packet).
pub fn carries_parameter_sets(codec: Codec, p: &[u8]) -> bool {
    let Some(&first) = p.first() else { return false };
    let inside = |header: usize, kind: &dyn Fn(u8) -> bool| {
        let mut i = header;
        while let Some(size) = p.get(i..i + 2).map(|s| usize::from(u16::from_be_bytes([s[0], s[1]]))) {
            if p.get(i + 2).is_some_and(|n| kind(*n)) {
                return true;
            }
            i += 2 + size;
        }
        false
    };
    match codec {
        Codec::H264 => first & 0x1f == 7 || (first & 0x1f == 24 && inside(1, &|n| n & 0x1f == 7)),
        Codec::H265 => (first >> 1) & 0x3f == 32 || ((first >> 1) & 0x3f == 48 && inside(2, &|n| (n >> 1) & 0x3f == 32)),
        Codec::Av1 => first & 0x08 != 0,
    }
}

/// How long the shortest transit time is remembered: it follows the clocks' drift, and forgets a
/// burst that arrived early once it is over.
const WINDOW: Duration = Duration::from_secs(10);
const BUCKET: Duration = Duration::from_secs(1);

/// One stream's mapping from its RTP timestamps to the wall clock. FFmpeg's timestamps start at a
/// random offset per stream, so the only wall clock there is, is when the packets came; but a
/// keyframe's packets arrive late and bunched (the frame takes time to encode), which would make
/// the sender reports jump. The shortest `arrival - media time` over the last `WINDOW` is the
/// stream's steady transit instead: it ignores the bursts and follows a slow drift.
pub struct Clock {
    hz: u64,
    /// The first packet: its timestamp, unwrapped, and when it came.
    origin: Option<(u64, Instant)>,
    last: u32,
    wraps: u64,
    /// `arrival - media time`, in nanoseconds, the smallest of each second of the window.
    buckets: VecDeque<(Instant, i64)>,
}

impl Clock {
    pub fn new(hz: u32) -> Clock {
        Clock { hz: u64::from(hz), origin: None, last: 0, wraps: 0, buckets: VecDeque::new() }
    }

    /// The wall clock of `ts`, given the packet came at `arrival`.
    pub fn at(&mut self, ts: u32, arrival: Instant) -> Instant {
        if self.origin.is_some() && ts < self.last && self.last - ts > u32::MAX / 2 {
            self.wraps += 1;
        }
        self.last = ts;
        let unwrapped = (self.wraps << 32) | u64::from(ts);
        let &mut (first, first_at) = self.origin.get_or_insert((unwrapped, arrival));
        let media_ns = ((unwrapped as i128 - first as i128) * 1_000_000_000 / self.hz as i128) as i64;
        let transit = signed_ns(arrival, first_at) - media_ns;
        match self.buckets.back_mut() {
            Some((started, shortest)) if arrival.duration_since(*started) < BUCKET => *shortest = (*shortest).min(transit),
            _ => self.buckets.push_back((arrival, transit)),
        }
        while self.buckets.front().is_some_and(|(started, _)| arrival.duration_since(*started) > WINDOW) {
            self.buckets.pop_front();
        }
        let shortest = self.buckets.iter().map(|(_, t)| *t).min().unwrap_or(transit);
        shift(first_at, media_ns + shortest)
    }
}

/// `a - b` in nanoseconds, negative when `a` is the earlier.
fn signed_ns(a: Instant, b: Instant) -> i64 {
    match a.checked_duration_since(b) {
        Some(d) => d.as_nanos() as i64,
        None => -(b.duration_since(a).as_nanos() as i64),
    }
}

fn shift(at: Instant, ns: i64) -> Instant {
    if ns >= 0 { at + Duration::from_nanos(ns as u64) } else { at.checked_sub(Duration::from_nanos(ns.unsigned_abs())).unwrap_or(at) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An RTP packet with `extra` bytes between the fixed header and the payload.
    fn rtp(first: u8, marker: bool, ts: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![first, if marker { 0x80 | 96 } else { 96 }, 0, 1];
        p.extend(ts.to_be_bytes());
        p.extend([0, 0, 0, 7]);
        p.extend(payload);
        p
    }

    #[test]
    fn a_plain_packet_gives_its_marker_timestamp_and_payload() {
        let p = rtp(0x80, true, 90_000, &[1, 2, 3]);
        assert_eq!(parse(&p), Some((true, 90_000, &[1u8, 2, 3][..])));
        assert_eq!(parse(&rtp(0x80, false, 5, &[9])), Some((false, 5, &[9u8][..])));
    }

    #[test]
    fn csrcs_the_extension_and_padding_are_skipped() {
        // Two CSRCs, an extension of one word, three bytes of padding.
        let mut p = vec![0x80 | 0x20 | 0x10 | 2, 96, 0, 1, 0, 0, 0, 9, 0, 0, 0, 7];
        p.extend([0u8; 8]);
        p.extend([0xbe, 0xde, 0, 1, 1, 2, 3, 4]);
        p.extend([0xaa, 0xbb]);
        p.extend([0, 0, 3]);
        assert_eq!(parse(&p), Some((false, 9, &[0xaau8, 0xbb][..])));
    }

    #[test]
    fn what_is_not_rtp_is_refused() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[0x80; 11]), None);
        assert_eq!(parse(&rtp(0x40, false, 1, &[1])), None, "version 1");
        assert_eq!(parse(&rtp(0x80, false, 1, &[])), None, "no payload");
        assert_eq!(parse(&rtp(0x80 | 0x20, false, 1, &[1, 9])), None, "padding longer than the payload");
        assert_eq!(parse(&rtp(0x80 | 0x10, false, 1, &[0xbe, 0xde])), None, "an extension that runs out");
    }

    #[test]
    fn h264_starts_at_an_sps_or_an_idr_however_packetized() {
        assert!(key_start(Codec::H264, &[0x67, 1, 2]), "SPS");
        assert!(key_start(Codec::H264, &[0x65, 1, 2]), "IDR slice");
        assert!(!key_start(Codec::H264, &[0x41, 1, 2]), "a P slice");
        assert!(!key_start(Codec::H264, &[0x68, 1]), "a PPS alone");
        // STAP-A: SPS, PPS; and one with only a P slice.
        assert!(key_start(Codec::H264, &[24, 0, 2, 0x67, 1, 0, 2, 0x68, 2]));
        assert!(!key_start(Codec::H264, &[24, 0, 2, 0x41, 1]));
        // FU-A: the start of an IDR, the middle of one, the start of a P slice.
        assert!(key_start(Codec::H264, &[28, 0x85, 1]));
        assert!(!key_start(Codec::H264, &[28, 0x05, 1]));
        assert!(!key_start(Codec::H264, &[28, 0x81, 1]));
        assert!(!key_start(Codec::H264, &[]));
    }

    #[test]
    fn h265_starts_at_a_vps_or_an_irap() {
        let header = |t: u8| t << 1;
        assert!(key_start(Codec::H265, &[header(32), 1, 0]), "VPS");
        assert!(key_start(Codec::H265, &[header(19), 1, 0]), "IDR_W_RADL");
        assert!(key_start(Codec::H265, &[header(21), 1, 0]), "CRA");
        assert!(!key_start(Codec::H265, &[header(1), 1, 0]), "a trailing picture");
        // AP holding a VPS; FU starting an IDR, FU in the middle of it.
        assert!(key_start(Codec::H265, &[header(48), 1, 0, 3, header(32), 1, 0]));
        assert!(!key_start(Codec::H265, &[header(48), 1, 0, 3, header(1), 1, 0]));
        assert!(key_start(Codec::H265, &[header(49), 1, 0x80 | 19]));
        assert!(!key_start(Codec::H265, &[header(49), 1, 19]));
    }

    #[test]
    fn parameter_sets_are_told_from_the_slices_that_need_them() {
        assert!(carries_parameter_sets(Codec::H264, &[0x67, 1]));
        assert!(carries_parameter_sets(Codec::H264, &[24, 0, 2, 0x67, 1, 0, 2, 0x68, 2]), "in a STAP-A");
        assert!(!carries_parameter_sets(Codec::H264, &[0x65, 1, 2]), "an IDR slice alone");
        assert!(!carries_parameter_sets(Codec::H264, &[28, 0x85, 1]), "the start of an IDR in FU-A");
        assert!(carries_parameter_sets(Codec::H265, &[32 << 1, 1, 9]));
        assert!(carries_parameter_sets(Codec::H265, &[48 << 1, 1, 0, 3, 32 << 1, 1, 9]), "in an AP");
        assert!(!carries_parameter_sets(Codec::H265, &[19 << 1, 1, 9]), "an IDR alone");
        assert!(carries_parameter_sets(Codec::Av1, &[0x18, 1]) && !carries_parameter_sets(Codec::Av1, &[0x10, 1]));
        assert!(!carries_parameter_sets(Codec::H264, &[]));
    }

    #[test]
    fn av1_starts_at_a_new_coded_video_sequence() {
        assert!(key_start(Codec::Av1, &[0b0001_1000, 1]), "the N bit");
        assert!(!key_start(Codec::Av1, &[0b0001_0000, 1]));
    }

    #[test]
    fn a_clock_ignores_a_burst_of_late_packets() {
        let t0 = Instant::now();
        let mut clock = Clock::new(90_000);
        // 30 fps: a frame every 3000 ticks. The first frame comes on time, the keyframe's packets
        // (ts 90_000) arrive 40 ms late.
        let first = clock.at(0, t0);
        assert_eq!(first, t0);
        let on_time = clock.at(3000, t0 + Duration::from_millis(33));
        assert_eq!(on_time, t0 + Duration::from_millis(33), "the frame's own arrival: the shortest transit so far");
        let late = clock.at(90_000, t0 + Duration::from_millis(1040));
        assert_eq!(late, t0 + Duration::from_secs(1) - Duration::from_nanos(333_333), "the late arrival doesn't move the mapping");
    }

    #[test]
    fn a_clock_follows_a_stream_that_settles_later_than_it_began() {
        let t0 = Instant::now();
        let mut clock = Clock::new(48_000);
        // The first packet came 30 ms late; the next ones are on time, and the shortest transit wins.
        clock.at(0, t0 + Duration::from_millis(30));
        let at = clock.at(48_000, t0 + Duration::from_millis(1030));
        assert_eq!(at, t0 + Duration::from_millis(1030));
        let at = clock.at(96_000 + 480, t0 + Duration::from_millis(2010));
        assert_eq!(at, t0 + Duration::from_millis(2010), "now 20 ms earlier than the first packet's pace");
    }

    #[test]
    fn a_clock_keeps_counting_through_a_timestamp_wrap() {
        let t0 = Instant::now();
        let mut clock = Clock::new(90_000);
        let start = u32::MAX - 89_999;
        clock.at(start, t0);
        let at = clock.at(start.wrapping_add(180_000), t0 + Duration::from_secs(2));
        assert_eq!(at, t0 + Duration::from_secs(2));
    }

    #[test]
    fn a_clock_forgets_what_is_past_its_window() {
        let t0 = Instant::now();
        let mut clock = Clock::new(1000);
        clock.at(0, t0);
        // The stream's path got 100 ms slower; after the window the clock has moved with it.
        let mut at = t0;
        for second in 1..=30u32 {
            at = clock.at(second * 1000, t0 + Duration::from_millis(u64::from(second) * 1000 + 100));
        }
        assert_eq!(at, t0 + Duration::from_millis(30_100));
    }
}
