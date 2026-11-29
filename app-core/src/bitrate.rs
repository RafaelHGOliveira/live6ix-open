//! Auto bitrate (spec 3.1). Mirrors server/public/bitrate.js; a test compares both.
use crate::protocol::{Codec, CodecChoice, Inventory, StreamConfig};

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

/// Codec names as the page wrote them (server/public/codecs.js CODEC_NAMES).
pub fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::Av1 => "AV1",
        Codec::H265 => "H.265",
        Codec::H264 => "H.264",
    }
}

/// The codecs the inventory's encoders passed, best first (codecs.js `inventoryCodecs`).
pub fn inventory_codecs(inventory: &Inventory) -> Vec<Codec> {
    [Codec::Av1, Codec::H265, Codec::H264].into_iter().filter(|c| inventory.encoders.iter().any(|e| e.codec == *c)).collect()
}

pub fn validate(kbps: u32) -> bool {
    (MIN_KBPS..=MAX_KBPS).contains(&kbps)
}

/// A form change refills the bitrate from the table: the effective codec, resolution or fps changed.
pub fn refills(before: &StreamConfig, after: &StreamConfig, approved: &[Codec]) -> bool {
    effective(before.codec, approved) != effective(after.codec, approved) || before.resolution != after.resolution || before.fps != after.fps
}

/// The bitrate after a form change (bitrate.js `nextBitrate`): a refill, or one from the table
/// (the audience may have moved what auto picks), follows the table; a typed one stays.
pub fn next_bitrate(before: &StreamConfig, after: &StreamConfig, current_kbps: u32, approved: &[Codec]) -> u32 {
    if !refills(before, after, approved) && !before.bitrate_from_table {
        return current_kbps;
    }
    table(after.resolution, after.fps, effective(after.codec, approved)).unwrap_or(current_kbps)
}

/// `bitrate_from_table` after a form change (spec 2026-10-08-auto-codec-by-audience 5): typed is the
/// broadcaster's, even on a table value; a refill is the table's; anything else keeps it.
pub fn next_from_table(before: &StreamConfig, after: &StreamConfig, typed: bool, approved: &[Codec]) -> bool {
    !typed && (refills(before, after, approved) || before.bitrate_from_table)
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

    use crate::protocol::{Inventory, Source, StreamConfig, Transport};

    fn config(codec: CodecChoice, resolution: u32, fps: u32, from_table: bool) -> StreamConfig {
        StreamConfig {
            source: Source::Monitor { index: 0 }, codec, resolution, fps, bitrate_kbps: 7300, bitrate_from_table: from_table, lower_bitrate: true,
            microphone: false, microphone_device: None, exclusions: Vec::new(), transport: Transport::Server, advanced: None, replay: false, replay_minutes: 5, replay_hotkey: crate::hotkey::DEFAULT.into(), transmit: true,
        }
    }
    const APPROVED: [Codec; 2] = [Codec::Av1, Codec::H264];

    #[test]
    fn codec_names_match_the_page_module() {
        let js = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../server/public/codecs.js")).unwrap();
        for (key, codec) in [("av1", Codec::Av1), ("h265", Codec::H265), ("h264", Codec::H264)] {
            assert!(js.contains(&format!("{key}: '{}'", codec_name(codec))), "{key}");
        }
    }

    #[test]
    fn inventory_codecs_are_best_first() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/protocol/inventory.json");
        let mut inventory: Inventory = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(inventory_codecs(&inventory), [Codec::Av1, Codec::H265, Codec::H264]);
        inventory.encoders.reverse();
        assert_eq!(inventory_codecs(&inventory), [Codec::Av1, Codec::H265, Codec::H264], "order is the codecs', not the encoders'");
        inventory.encoders.clear();
        assert!(inventory_codecs(&inventory).is_empty());
    }

    #[test]
    fn manual_bitrate_limits() {
        assert!(validate(MIN_KBPS) && validate(MAX_KBPS));
        assert!(!validate(999) && !validate(20001));
    }

    #[test]
    fn manual_is_kept_until_codec_resolution_or_fps_change() {
        let base = config(CodecChoice::Auto, 1080, 60, false);
        assert_eq!(next_bitrate(&base, &base.clone(), 7300, &APPROVED), 7300);
        assert_eq!(next_bitrate(&base, &config(CodecChoice::Auto, 720, 60, false), 7300, &APPROVED), 4000);
        assert_eq!(next_bitrate(&base, &config(CodecChoice::Auto, 1080, 30, false), 7300, &APPROVED), 6500);
        assert_eq!(next_bitrate(&base, &config(CodecChoice::H264, 1080, 60, false), 7300, &APPROVED), 10000);
        assert_eq!(next_bitrate(&base, &config(CodecChoice::Av1, 1080, 60, false), 7300, &APPROVED), 7300, "auto already is AV1");
    }

    #[test]
    fn refills_on_effective_codec_resolution_or_fps() {
        let base = config(CodecChoice::Auto, 1080, 60, false);
        assert!(!refills(&base, &base.clone(), &APPROVED));
        assert!(!refills(&base, &config(CodecChoice::Av1, 1080, 60, false), &APPROVED), "auto already is AV1");
        assert!(refills(&base, &config(CodecChoice::H264, 1080, 60, false), &APPROVED));
        assert!(refills(&base, &config(CodecChoice::Auto, 1080, 30, false), &APPROVED));
    }

    #[test]
    fn next_from_table_typed_is_the_broadcasters_a_refill_is_the_tables() {
        let from_table = config(CodecChoice::Auto, 1080, 60, true);
        let typed = config(CodecChoice::Auto, 1080, 60, false);
        let mic = StreamConfig { microphone: true, ..typed.clone() };
        assert!(!next_from_table(&from_table, &typed, true, &APPROVED), "typed 6, AV1 1080p60's own value");
        assert!(next_from_table(&typed, &config(CodecChoice::Auto, 720, 60, false), false, &APPROVED), "resolution refilled it");
        assert!(!next_from_table(&typed, &mic, false, &APPROVED), "other fields keep it");
        assert!(!next_from_table(&typed, &typed.clone(), false, &APPROVED), "nothing changed, not from the table");
        assert!(next_from_table(&from_table, &mic, false, &APPROVED));
    }

    #[test]
    fn a_table_bitrate_follows_the_table_on_any_change() {
        let filled = config(CodecChoice::Auto, 1080, 60, true);
        let h264 = [Codec::H264];
        assert_eq!(next_bitrate(&filled, &config(CodecChoice::H264, 1080, 60, false), 6000, &h264), 10000, "an H.264 viewer joined, then H.264 by hand");
        assert_eq!(next_bitrate(&filled, &StreamConfig { microphone: true, ..filled.clone() }, 6000, &h264), 10000, "auto is H.264 now");
        assert_eq!(next_bitrate(&config(CodecChoice::Auto, 1080, 60, false), &config(CodecChoice::H264, 1080, 60, false), 6000, &h264), 6000, "typed stays");
    }
}
