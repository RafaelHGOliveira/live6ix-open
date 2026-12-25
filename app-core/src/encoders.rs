//! What the OSes share of choosing an encoder (shared-core spec 3; phase 4 brings `vendor`,
//! `should_probe` and `Candidate`). Each OS keeps its candidates and flags.
use crate::protocol::{Codec, EncodeOn, Encoder};

/// The approved encoders of the side in use (GLOSSARY "Encode on"): the chosen side's, or the other's
/// when it has none. As the page's `encodersInUse` (server/public/codecs.js); both read
/// `docs/protocol/encode-on-cases.json`.
pub fn in_use(encoders: &[Encoder], encode_on: EncodeOn) -> Vec<Encoder> {
    let side = |cpu: bool| -> Vec<Encoder> { encoders.iter().filter(|e| e.cpu == cpu).cloned().collect() };
    let cpu = encode_on == EncodeOn::Cpu;
    let chosen = side(cpu);
    if chosen.is_empty() { side(!cpu) } else { chosen }
}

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
            Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false },
            Encoder { codec: Codec::H264, encoder: "libopenh264".into(), reconfigures: false, cpu: true },
        ];
        assert_eq!(pick(&list, Codec::H264).unwrap().encoder, "h264_nvenc");
        assert_eq!(pick(&list, Codec::Av1), None);
    }
}
