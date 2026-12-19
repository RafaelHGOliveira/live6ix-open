//! What the OSes share of choosing an encoder (shared-core spec 3; phase 4 brings `vendor`,
//! `should_probe` and `Candidate`). Each OS keeps its candidates and flags.
use crate::protocol::{Codec, Encoder};

/// First approved encoder for the codec; the inventory keeps hardware before libopenh264.
pub fn pick(encoders: &[Encoder], codec: Codec) -> Option<Encoder> {
    encoders.iter().find(|e| e.codec == codec).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_prefers_hardware() {
        let list = vec![
            Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false },
            Encoder { codec: Codec::H264, encoder: "libopenh264".into(), reconfigures: false },
        ];
        assert_eq!(pick(&list, Codec::H264).unwrap().encoder, "h264_nvenc");
        assert_eq!(pick(&list, Codec::Av1), None);
    }
}
