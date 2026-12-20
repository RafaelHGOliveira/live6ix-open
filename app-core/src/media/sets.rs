//! The parameter sets of an H.264 or H.265 stream (SPS and PPS; VPS too), read from the Matroska
//! header FFmpeg writes for the Replay buffer. With the Replay on, FFmpeg runs with
//! `+global_header` (its Matroska slave needs the codec's headers once, in the track's
//! `CodecPrivate`), and NVENC then leaves them out of the keyframes: the RTP stream carries none, and
//! a Viewer joining at a keyframe couldn't decode it. The hub puts these in front of the keyframe each
//! Viewer starts at (`peer::Peer::forward`). The FFmpeg of this build has no bitstream filter that
//! would put them back in the stream (`dump_extra`).
use crate::protocol::Codec;

/// The `CodecPrivate` element's id.
const CODEC_PRIVATE: [u8; 2] = [0x63, 0xA2];
/// The `Tracks` element's id: what follows it is the track entries.
const TRACKS: [u8; 4] = [0x16, 0x54, 0xAE, 0x6B];

/// The NAL units (without start codes) `header`'s video track holds for `codec`: SPS and PPS for
/// H.264, VPS, SPS and PPS for H.265, in the order the codec's decoders want them. None for AV1 (its
/// sequence header stays in the stream) and for a header with no such track.
pub fn from_header(codec: Codec, header: &[u8]) -> Vec<Vec<u8>> {
    let Some(tracks) = header.windows(TRACKS.len()).position(|w| w == TRACKS) else { return Vec::new() };
    let mut at = tracks + TRACKS.len();
    while let Some(found) = header[at..].windows(2).position(|w| w == CODEC_PRIVATE) {
        let start = at + found + 2;
        let Some((size, used)) = vint(&header[start..]) else { return Vec::new() };
        let Some(data) = header.get(start + used..start + used + size) else { return Vec::new() };
        let sets = match codec {
            Codec::H264 => avcc(data),
            Codec::H265 => hvcc(data),
            Codec::Av1 => None,
        };
        if let Some(sets) = sets {
            return sets;
        }
        // The audio track's (`OpusHead`), or a false match: the next one.
        at = start + used;
    }
    Vec::new()
}

/// An EBML variable-length size: its value and how many bytes it took.
fn vint(b: &[u8]) -> Option<(usize, usize)> {
    let first = *b.first()?;
    let used = first.leading_zeros() as usize + 1;
    if used > 8 {
        return None;
    }
    let mut value = u64::from(first) & (0xff >> used);
    for byte in b.get(1..used)? {
        value = value << 8 | u64::from(*byte);
    }
    Some((usize::try_from(value).ok()?, used))
}

/// Length-prefixed NAL units: a count, then each as a 16-bit size and its bytes.
fn units(d: &[u8], count: usize, at: &mut usize) -> Option<Vec<Vec<u8>>> {
    let mut all = Vec::new();
    for _ in 0..count {
        let size = usize::from(u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]));
        all.push(d.get(*at + 2..*at + 2 + size)?.to_vec());
        *at += 2 + size;
    }
    Some(all)
}

/// ISO 14496-15's AVCDecoderConfigurationRecord: the SPS units, then the PPS units.
fn avcc(d: &[u8]) -> Option<Vec<Vec<u8>>> {
    if *d.first()? != 1 {
        return None;
    }
    let mut at = 6;
    let mut all = units(d, usize::from(d.get(5)? & 0x1f), &mut at)?;
    let pps = usize::from(*d.get(at)?);
    at += 1;
    all.extend(units(d, pps, &mut at)?);
    (!all.is_empty()).then_some(all)
}

/// ISO 14496-15's HEVCDecoderConfigurationRecord: arrays of VPS, SPS and PPS (and SEI) units.
fn hvcc(d: &[u8]) -> Option<Vec<Vec<u8>>> {
    if *d.first()? != 1 || d.len() < 23 {
        return None;
    }
    let (arrays, mut at) = (usize::from(d[22]), 23);
    let mut all = Vec::new();
    for _ in 0..arrays {
        let kind = d.get(at)? & 0x3f;
        let count = usize::from(u16::from_be_bytes([*d.get(at + 1)?, *d.get(at + 2)?]));
        at += 3;
        let found = units(d, count, &mut at)?;
        if matches!(kind, 32..=34) {
            all.extend(found);
        }
    }
    (!all.is_empty()).then_some(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: [u8; 4] = [0x67, 0x64, 0x00, 0x1f];
    const PPS: [u8; 3] = [0x68, 0xee, 0x3c];

    fn avcc_record() -> Vec<u8> {
        let mut r = vec![1, 0x64, 0, 0x1f, 0xff, 0xe1, 0, SPS.len() as u8];
        r.extend(SPS);
        r.extend([1, 0, PPS.len() as u8]);
        r.extend(PPS);
        r
    }

    /// A Matroska header's tail: Tracks, an audio entry with `OpusHead` as its private data, then the video's.
    fn header(video: &[u8]) -> Vec<u8> {
        let mut h = vec![0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 0x01, 0xff];
        h.extend(TRACKS);
        h.extend([0x40, 0x00]);
        h.extend([0xae, 0x80]);
        h.extend(CODEC_PRIVATE);
        h.extend([0x88]);
        h.extend(b"OpusHead");
        h.extend([0xae, 0x80]);
        h.extend(CODEC_PRIVATE);
        h.extend([0x40 | (video.len() >> 8) as u8, video.len() as u8]);
        h.extend(video);
        h
    }

    #[test]
    fn h264_sets_come_out_of_the_avc_record_in_the_header_past_the_opus_track() {
        assert_eq!(from_header(Codec::H264, &header(&avcc_record())), vec![SPS.to_vec(), PPS.to_vec()]);
    }

    #[test]
    fn h265_sets_come_out_of_the_hevc_record_and_only_vps_sps_pps() {
        let (vps, sps, pps, sei) = ([0x40u8, 1, 0x0c], [0x42u8, 1, 1], [0x44u8, 1, 0xc1], [0x4eu8, 1, 5]);
        let mut r = vec![1; 22];
        r.push(4);
        for (kind, unit) in [(32u8, &vps[..]), (33, &sps[..]), (34, &pps[..]), (39, &sei[..])] {
            r.extend([0x80 | kind, 0, 1, 0, unit.len() as u8]);
            r.extend(unit);
        }
        assert_eq!(from_header(Codec::H265, &header(&r)), vec![vps.to_vec(), sps.to_vec(), pps.to_vec()]);
    }

    #[test]
    fn av1_has_none_and_a_header_without_a_video_track_or_with_a_broken_record_gives_none() {
        assert!(from_header(Codec::Av1, &header(&avcc_record())).is_empty());
        assert!(from_header(Codec::H264, &[]).is_empty());
        assert!(from_header(Codec::H264, &header(b"OpusHead")).is_empty());
        let mut cut = avcc_record();
        cut.truncate(cut.len() - 2);
        assert!(from_header(Codec::H264, &header(&cut)).is_empty(), "a record that runs out");
        assert!(from_header(Codec::H265, &header(&avcc_record())).is_empty(), "the other codec's record");
    }

    #[test]
    fn sizes_are_ebml_variable_length_integers() {
        assert_eq!(vint(&[0x88]), Some((8, 1)));
        assert_eq!(vint(&[0x40, 0x10]), Some((16, 2)));
        assert_eq!(vint(&[0x20, 0x01, 0x00]), Some((256, 3)));
        assert_eq!(vint(&[0x00]), None);
        assert_eq!(vint(&[0x40]), None);
    }
}
