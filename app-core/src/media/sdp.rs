//! What the hub does with a Viewer's SDP before and after str0m: the offer cleaned, the AV1
//! parameters it carries, the codecs str0m is set up with, and which codecs an answer holds.
use crate::protocol::Codec;
use std::sync::Arc;
use std::time::Instant;
use str0m::Rtc;
use str0m::change::SdpOffer;
use str0m::format::{Codec as Format, FormatParams};
use str0m::media::Frequency;

/// An offer without its mDNS candidates (`….local`), which only the Viewer's own LAN could
/// resolve (the server-reflexive ones and the peer-reflexive one its checks reveal are what get
/// through), and with every line ended by CRLF.
pub fn clean(sdp: &str) -> String {
    sdp.lines()
        .filter(|line| !(line.starts_with("a=candidate:") && line.split(' ').nth(4).is_some_and(|host| host.ends_with(".local"))))
        .map(|line| format!("{line}\r\n"))
        .collect()
}

pub fn offer(sdp: &str) -> Option<SdpOffer> {
    SdpOffer::from_sdp_string(&clean(sdp)).ok()
}

/// `profile`, `level-idx` and `tier` of the first AV1 payload type of an offer (the RFC's defaults
/// are 0, 5 and 0). str0m 0.26 matches the level exactly (its own TODO says "less or equal") and
/// registers 5, while Firefox offers 9: its AV1 m-line would be refused. So AV1 is registered
/// with what each offer says.
pub fn av1_params(sdp: &str) -> (u8, u8, u8) {
    let lines: Vec<&str> = sdp.lines().map(str::trim).collect();
    let Some(pt) = lines.iter().find_map(|l| l.strip_prefix("a=rtpmap:").filter(|r| r.contains(" AV1/")).and_then(|r| r.split(' ').next())) else { return (0, 5, 0) };
    let fmtp = lines.iter().find_map(|l| l.strip_prefix("a=fmtp:").and_then(|r| r.strip_prefix(pt)).map(|r| r.trim().to_string())).unwrap_or_default();
    let get = |key: &str, default: u8| fmtp.split(';').find_map(|kv| kv.trim().strip_prefix(key).and_then(|v| v.strip_prefix('=')).and_then(|v| v.parse().ok())).unwrap_or(default);
    (get("profile", 0), get("level-idx", 5), get("tier", 0))
}

/// A Viewer's `Rtc`: RTP mode (FFmpeg's payloads go out as they are), Opus and the three video
/// codecs the App can send, all of them, so the answer holds every one the browser offers and the
/// payload type follows the codec on air (a Restart that switches codec needs no new
/// negotiation). No bandwidth estimation: in the spike (#74) its pacer held every Viewer at 7 to 8
/// fps on a 10 Mbps stream.
pub fn rtc(offer: &str, now: Instant) -> Rtc {
    let (profile, level_idx, tier) = av1_params(offer);
    let mut config = Rtc::builder().set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags())).set_rtp_mode(true).clear_codecs().enable_opus(true, false).enable_h264(true).enable_h265(true);
    config.codec_config().add_config(45.into(), Some(46.into()), Format::Av1, Frequency::NINETY_KHZ, None, FormatParams { profile: Some(profile), level_idx: Some(level_idx), tier: Some(tier), ..Default::default() });
    config.build(now)
}

pub fn format(codec: Codec) -> Format {
    match codec {
        Codec::Av1 => Format::Av1,
        Codec::H265 => Format::H265,
        Codec::H264 => Format::H264,
    }
}

/// Whether the answer's video m-line carries `codec`: the Viewer's browser can decode what is on air.
pub fn answers(answer: &str, codec: Codec) -> bool {
    let name = match codec {
        Codec::Av1 => "AV1/90000",
        Codec::H265 => "H265/90000",
        Codec::H264 => "H264/90000",
    };
    let mut in_video = false;
    for line in answer.lines() {
        if let Some(m) = line.strip_prefix("m=") {
            in_video = m.starts_with("video ") && !m.starts_with("video 0 ");
        } else if in_video && line.strip_prefix("a=rtpmap:").is_some_and(|r| r.split_once(' ').is_some_and(|(_, c)| c.trim().eq_ignore_ascii_case(name))) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_candidates_are_dropped_from_an_offer() {
        let sdp = "v=0\r\na=candidate:1 1 udp 2113937151 0b4c1a2e-1111-2222-3333-444455556666.local 54321 typ host\r\na=candidate:2 1 udp 1677729535 198.51.100.4 54321 typ srflx raddr 0.0.0.0 rport 0\r\na=end-of-candidates\r\n";
        assert_eq!(clean(sdp), "v=0\r\na=candidate:2 1 udp 1677729535 198.51.100.4 54321 typ srflx raddr 0.0.0.0 rport 0\r\na=end-of-candidates\r\n");
        assert_eq!(clean("v=0\na=mid:0\n"), "v=0\r\na=mid:0\r\n", "ended by CRLF whatever it came with");
    }

    #[test]
    fn av1_takes_its_parameters_from_the_offer() {
        let firefox = "m=video 9 UDP/TLS/RTP/SAVPF 126 45\r\na=rtpmap:126 H264/90000\r\na=fmtp:126 profile-level-id=42e01f;packetization-mode=1\r\na=rtpmap:45 AV1/90000\r\na=fmtp:45 profile=0;level-idx=9;tier=0\r\n";
        assert_eq!(av1_params(firefox), (0, 9, 0));
        let chromium = "a=rtpmap:41 AV1/90000\r\na=rtcp-fb:41 nack\r\na=fmtp:41 level-idx=5;profile=0;tier=0\r\n";
        assert_eq!(av1_params(chromium), (0, 5, 0));
        assert_eq!(av1_params("a=rtpmap:41 AV1/90000\r\na=fmtp:99 level-idx=13\r\n"), (0, 5, 0), "another payload type's fmtp isn't AV1's");
        assert_eq!(av1_params("a=rtpmap:96 H264/90000\r\n"), (0, 5, 0), "no AV1: the defaults");
        assert_eq!(av1_params("a=rtpmap:7 AV1/90000\r\na=fmtp:7 profile=1;level-idx=12;tier=1\r\n"), (1, 12, 1));
    }

    #[test]
    fn an_answer_holds_the_codec_only_in_its_live_video_line() {
        let answer = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\nm=video 9 UDP/TLS/RTP/SAVPF 102 45\r\na=rtpmap:102 H264/90000\r\na=rtpmap:45 AV1/90000\r\n";
        assert!(answers(answer, Codec::H264) && answers(answer, Codec::Av1));
        assert!(!answers(answer, Codec::H265));
        let refused = "m=video 0 UDP/TLS/RTP/SAVPF 102\r\na=rtpmap:102 H264/90000\r\n";
        assert!(!answers(refused, Codec::H264), "a video line with port 0 is refused");
        assert!(!answers("m=audio 9 UDP/TLS/RTP/SAVPF 102\r\na=rtpmap:102 H264/90000\r\n", Codec::H264), "not in an audio line");
    }
}
