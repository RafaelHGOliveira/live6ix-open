//! Auto bitrate (spec 3.1). Mirrors server/public/bitrate.js; a test compares both.
use crate::encoders;
use crate::protocol::{Codec, CodecChoice, EncodeOn, Encoder, Inventory, StreamConfig};

pub const MIN_KBPS: u32 = 1000;
pub const MAX_KBPS: u32 = 16000;

pub fn table(resolution: u32, fps: u32, codec: Codec) -> Option<u32> {
    let row = match (resolution, fps) {
        (1440, 120) => [16000, 16000, 16000],
        (1440, 90) => [13500, 15500, 16000],
        (1440, 60) => [10500, 12000, 16000],
        (1440, 30) => [7000, 8000, 10000],
        (1080, 120) => [11500, 14000, 16000],
        (1080, 90) => [9500, 10000, 13000],
        (1080, 60) => [7000, 8000, 10000],
        (1080, 30) => [6500, 7000, 9000],
        (720, 120) => [6500, 7000, 10000],
        (720, 90) => [5500, 6000, 8000],
        (720, 60) => [4000, 4500, 6000],
        (720, 30) => [3000, 3000, 4000],
        _ => return None,
    };
    Some(row[match codec {
        Codec::Av1 => 0,
        Codec::H265 => 1,
        Codec::H264 => 2,
    }])
}

/// Auto = AV1 → H.265 → H.264 among the approved encoders (H.265 by auto since 2026-10-13: a viewer
/// that can't decode it leaves it out of `audience`).
pub fn effective(choice: CodecChoice, approved: &[Codec]) -> Codec {
    choice.fixed().unwrap_or_else(|| {
        [Codec::Av1, Codec::H265, Codec::H264].into_iter().find(|c| approved.contains(c)).unwrap_or(Codec::H264)
    })
}

/// The choice as it counts among the codecs the side in use makes: one it can't make resolves as Auto
/// does, and is only kept in the config (GLOSSARY "Encode on").
fn counted(choice: CodecChoice, made: &[Codec]) -> CodecChoice {
    if choice.fixed().is_some_and(|c| !made.contains(&c)) { CodecChoice::Auto } else { choice }
}

/// Earlier in AV1 → H.265 → H.264.
pub fn better(a: Codec, b: Codec) -> bool {
    let rank = |c| [Codec::Av1, Codec::H265, Codec::H264].iter().position(|&x| x == c);
    rank(a) < rank(b)
}

/// What auto picks from: the approved encoders every viewer decodes, all of them with no audience
/// (spec 2026-10-08-auto-codec-by-audience 4).
pub fn allowed(approved: &[Codec], audience: Option<&[Codec]>) -> Vec<Codec> {
    approved.iter().copied().filter(|c| audience.is_none_or(|a| a.contains(c))).collect()
}

/// The codecs these encoders make, best first (codecs.js `codecsOf`).
pub fn codecs(encoders: &[Encoder]) -> Vec<Codec> {
    [Codec::Av1, Codec::H265, Codec::H264].into_iter().filter(|c| encoders.iter().any(|e| e.codec == *c)).collect()
}

/// The codecs the side in use makes (`encoders::in_use`), best first (codecs.js `codecsInUse`): what goes
/// on air and the Codec advice's best one come from these. `config::approved` has both sides'.
pub fn codecs_in_use(inventory: &Inventory, encode_on: EncodeOn) -> Vec<Codec> {
    codecs(&encoders::in_use(&inventory.encoders, encode_on))
}

/// The config's codec choice as it counts on the side in use (`counted`), and the codecs that side makes.
pub fn choice_in_use(config: &StreamConfig, inventory: &Inventory) -> (CodecChoice, Vec<Codec>) {
    let made = codecs_in_use(inventory, config.encode_on);
    (counted(config.codec, &made), made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_match_the_page_module() {
        let js = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/bitrate.js")).unwrap();
        assert!(js.contains(&format!("MIN_KBPS = {MIN_KBPS};")), "MIN_KBPS differs from bitrate.js");
        assert!(js.contains(&format!("MAX_KBPS = {MAX_KBPS};")), "MAX_KBPS differs from bitrate.js");
    }

    #[test]
    fn table_matches_the_page_module() {
        let js = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/bitrate.js")).unwrap();
        let start = js.find("TABLE = {").unwrap();
        let end = start + js[start..].find("};").unwrap();
        let body = js[start..end].replace("av1", "").replace("h265", "").replace("h264", "");
        let numbers: Vec<u32> = body
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().unwrap())
            .collect();
        // Each row: resolution, then per fps (120, 90, 60, 30): fps, av1, h265, h264.
        assert_eq!(numbers.len(), 3 * 17);
        for row in numbers.chunks(17) {
            for (j, fps) in [120, 90, 60, 30].into_iter().enumerate() {
                let cell = &row[1 + 4 * j..5 + 4 * j];
                assert_eq!(cell[0], fps);
                for (i, codec) in [Codec::Av1, Codec::H265, Codec::H264].into_iter().enumerate() {
                    assert_eq!(table(row[0], fps, codec), Some(cell[1 + i]), "{} {fps} {codec:?}", row[0]);
                }
            }
        }
    }

    #[test]
    fn auto_is_av1_then_h265_then_h264() {
        assert_eq!(effective(CodecChoice::Auto, &[Codec::Av1, Codec::H265, Codec::H264]), Codec::Av1);
        assert_eq!(effective(CodecChoice::Auto, &[Codec::H265, Codec::H264]), Codec::H265);
        assert_eq!(effective(CodecChoice::Auto, &[Codec::H264]), Codec::H264);
        assert_eq!(effective(CodecChoice::Auto, &[]), Codec::H264);
        assert_eq!(effective(CodecChoice::H265, &[Codec::H264]), Codec::H265);
    }

    #[test]
    fn auto_skips_what_the_audience_cannot_decode() {
        let approved = [Codec::Av1, Codec::H265, Codec::H264];
        assert_eq!(allowed(&approved, None), approved);
        assert_eq!(allowed(&approved, Some(&[Codec::H265, Codec::H264])), [Codec::H265, Codec::H264]);
        let auto = |audience: &[Codec]| effective(CodecChoice::Auto, &allowed(&approved, Some(audience)));
        assert_eq!(auto(&[Codec::Av1, Codec::H264]), Codec::Av1);
        assert_eq!(auto(&[Codec::H265, Codec::H264]), Codec::H265);
        assert_eq!(auto(&[Codec::H264]), Codec::H264, "a browser without H.265 (Firefox) holds auto on H.264");
        assert_eq!(auto(&[]), Codec::H264, "nothing common: H.264, the most universal");
        assert!(better(Codec::Av1, Codec::H264) && better(Codec::H265, Codec::H264) && !better(Codec::H264, Codec::H264));
    }

    #[test]
    fn unknown_combination_has_no_value() {
        assert_eq!(table(900, 60, Codec::Av1), None);
    }

    #[test]
    fn codecs_in_use_are_the_sides_best_first() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json");
        let mut inventory: Inventory = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(codecs_in_use(&inventory, EncodeOn::Gpu), [Codec::Av1, Codec::H265, Codec::H264]);
        assert_eq!(codecs_in_use(&inventory, EncodeOn::Cpu), [Codec::H264]);
        inventory.encoders.reverse();
        assert_eq!(codecs_in_use(&inventory, EncodeOn::Gpu), [Codec::Av1, Codec::H265, Codec::H264], "order is the codecs', not the encoders'");
        inventory.encoders.clear();
        assert!(codecs_in_use(&inventory, EncodeOn::Gpu).is_empty());
    }
}
