//! Encoder candidates and their FFmpeg flags (spec 3.1, "Encoder inventory" and "Encode").
use crate::protocol::{Advanced, Codec};
use std::collections::HashSet;

pub struct Candidate {
    pub codec: Codec,
    pub encoder: &'static str,
}

const fn c(codec: Codec, encoder: &'static str) -> Candidate {
    Candidate { codec, encoder }
}

/// Probe order: H.264 first for each vendor, so a vendor without hardware is skipped after one try.
pub const CANDIDATES: [Candidate; 10] = [
    c(Codec::H264, "h264_nvenc"), c(Codec::H265, "hevc_nvenc"), c(Codec::Av1, "av1_nvenc"),
    c(Codec::H264, "h264_amf"), c(Codec::H265, "hevc_amf"), c(Codec::Av1, "av1_amf"),
    c(Codec::H264, "h264_qsv"), c(Codec::H265, "hevc_qsv"), c(Codec::Av1, "av1_qsv"),
    c(Codec::H264, "libopenh264"),
];

/// `libopenh264` (Cisco's OpenH264, BSD) is the CPU encoder: no underscore, no vendor. Windows Media
/// Foundation's `h264_mf` was tried first and holds 16 frames before its first output (issue #75).
pub fn vendor(encoder: &str) -> &str {
    encoder.rsplit_once('_').map(|(_, v)| v).unwrap_or("cpu")
}

pub fn should_probe(candidate: &Candidate, failed_vendors: &HashSet<&str>) -> bool {
    !failed_vendors.contains(vendor(candidate.encoder))
}

/// Encoders the inventory approved only without their latency flags (spec 2026-10-07 4.2). Written
/// once by the inventory, read by the transmitter at every start.
static WITHOUT_LATENCY_FLAGS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn set_without_latency_flags(list: Vec<String>) {
    *WITHOUT_LATENCY_FLAGS.lock().unwrap() = list;
}

pub fn latency_flags(encoder: &str) -> bool {
    !WITHOUT_LATENCY_FLAGS.lock().unwrap().iter().any(|e| e == encoder)
}

/// AMF encoders whose probe passed with gfxcapture's frames handed over on the GPU (issue #123). Written
/// by the inventory; a run that fails takes its encoder out until the App closes.
static DIRECT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The tests that write `DIRECT`, one at a time.
#[cfg(test)]
pub static DIRECT_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn set_direct(list: Vec<String>) {
    *DIRECT.lock().unwrap() = list;
}

pub fn drop_direct(encoder: &str) {
    DIRECT.lock().unwrap().retain(|e| e != encoder);
}

/// How a chain treats an encoder that wouldn't take the plain one: `latency`, its latency flags
/// (`video_flags`); `direct`, the frame straight from the GPU instead of through memory (AMF only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chain {
    pub latency: bool,
    pub direct: bool,
}

impl Chain {
    pub const DIRECT: Chain = Chain { latency: true, direct: true };
    pub const READBACK: Chain = Chain { latency: true, direct: false };
    pub const WITHOUT_LATENCY: Chain = Chain { latency: false, direct: false };
}

/// The chain the inventory approved for `encoder`.
pub fn chain(encoder: &str) -> Chain {
    Chain { latency: latency_flags(encoder), direct: DIRECT.lock().unwrap().iter().any(|e| e == encoder) }
}

/// `-init_hw_device`'s value. AMF gets textures it can also bind as shader resources: gfxcapture's own
/// are render targets only, the likely reason AMF refused them (E1), and FFmpeg adds the device's bind
/// flags to every texture it makes. Not run on an AMD GPU yet: the probe decides on each PC.
pub fn device(chain: Chain) -> &'static str {
    if chain.direct { "d3d11va=d3d:,SHADER=1" } else { "d3d11va" }
}

/// The "reconfigures" set (live-bitrate spec 5.1): encoders whose bitrate changes inside the running
/// FFmpeg, per vendor. NVENC after proof B1; AMF and QSV by Rafael's ruling of 2026-11-20
/// (issue #65), without the friends' runs of `docs/proofs/b1-friends.md`. A vendor leaves again when
/// a live Restarts on `BitrateFailed` with it. libopenh264 is not in it (the `-control` patch knows
/// no OpenH264 encoder): a new bitrate Restarts the stream.
pub fn reconfigures(encoder: &str) -> bool {
    matches!(vendor(encoder), "nvenc" | "amf" | "qsv")
}

/// gfxcapture scales into the 16:9 box on the GPU (R2, R4); `fps` keeps the stream constant,
/// repeating the last picture on a slot no new one reached. WGC's MinUpdateInterval
/// (`max_framerate`) only hands a frame over on the monitor's next refresh: at 90 on a 240 Hz monitor
/// that is 12.5 ms, 80 fps at best (VF1: 77-80/s), so the chain asks for 2*fps and `fps` holds the
/// ceiling; asking for `fps` itself made `fps` pad with copies.
/// `dup_frames` (FFmpeg master since 2026-10-24, in our build; spec 2026-10-14-own-ffmpeg-build 4, 5): WGC
/// sends nothing while the picture is still, and FFmpeg then stopped reading the audio; gfxcapture now
/// repeats its last frame (black before the first) every 1/(2*fps), but no faster than the system
/// timer allows (~64/s from 2*fps = 120 up, F2), and `fps` fills its slots from the latest one.
/// `latch_us`: t0 on the wall clock in µs; the first frame's arrival anchors the video on it once
/// and gfxcapture's own (QPC) spacing follows (spec 2026-10-07 5.1, R8). The probe has none.
/// libopenh264 needs the frame in system memory as yuv420p, and AMF and QSV need it in memory too (E1):
/// AMF fails on gfxcapture's own textures but takes BGRA from memory and converts it itself; QSV's
/// H.264 and AV1 encoders take no BGRA, so QSV gets NV12. `direct`: AMF takes the texture itself, with
/// `device`'s flags (issue #123).
pub fn video_filter(selector: &str, width: u32, height: u32, fps: u32, encoder: &str, direct: bool, latch_us: Option<i64>) -> String {
    let latch = latch_us
        .map(|t0| format!(",setpts='PTS+if(eq(N,0),st(0,RTCTIME-{t0}),ld(0))/(TB*1000000)'"))
        .unwrap_or_default();
    let mut f = format!(
        "gfxcapture={selector}:max_framerate={}:resize_mode=scale_aspect:width={width}:height={height}:capture_cursor=1:dup_frames=1{latch},fps={fps}",
        2 * fps
    );
    f.push_str(match vendor(encoder) {
        "cpu" => ",hwdownload,format=bgra,format=yuv420p",
        "amf" if !direct => ",hwdownload,format=bgra",
        "qsv" => ",hwdownload,format=bgra,format=nv12",
        _ => "",
    });
    f.push_str("[v]");
    f
}

/// CBR, low latency, no B-frames, H.264 in constrained baseline. `latency`: AMF and QSV also get the
/// flags that stop them holding frames (spec 2026-10-07 4.2); NVENC always has its own. `advanced`:
/// the host's Advanced section (spec 2026-10-11-advanced-encoder 4): NVENC takes all of it, every
/// encoder the keyframe interval; the default is today's flags.
pub fn video_flags(encoder: &str, codec: Codec, fps: u32, kbps: u32, latency: bool, advanced: &Advanced) -> Vec<String> {
    let rate = format!("{kbps}k");
    let gop = (fps * advanced.keyframe_sec).to_string();
    // `-delay 0`: FFmpeg's default holds 2 frames (~33 ms at 60 fps) before output (R10).
    let mut nvenc = vec!["-preset", advanced.preset.as_str(), "-tune", advanced.tune.as_str(), "-rc", "cbr", "-delay", "0", "-zerolatency", "1"];
    if advanced.spatial_aq {
        nvenc.extend(["-spatial-aq", "1"]);
    }
    if advanced.multipass != "off" {
        nvenc.extend(["-multipass", advanced.multipass.as_str()]);
    }
    let tuning: &[&str] = match vendor(encoder) {
        "nvenc" => &nvenc,
        "amf" => &["-usage", "lowlatency", "-rc", "cbr"],
        "qsv" => &["-preset", "veryfast"],
        // libopenh264 has no lookahead (no `-delay`, no preset): its default rate control is `quality`,
        // which ignores the bitrate, so ask for `bitrate`. It encodes each slice on a thread of its own, and
        // one slice is FFmpeg's default: on a synthetic 1080p60 picture four gave 3 times the frame rate, eight no more (issue #86).
        _ => &["-rc_mode", "bitrate", "-slices", "4"],
    };
    let held: &[&str] = match (vendor(encoder), latency) {
        // `-latency` is a boolean on h264/hevc_amf and an enum on av1_amf (1 there is power_saving_real_time).
        ("amf", true) if codec == Codec::Av1 => &["-async_depth", "1", "-latency", "lowest_latency"],
        ("amf", true) => &["-async_depth", "1", "-latency", "1"],
        ("qsv", true) => &["-async_depth", "1"],
        _ => &[],
    };
    let mut a: Vec<String> = vec!["-c:v".into(), encoder.into()];
    a.extend(tuning.iter().chain(held).map(|s| s.to_string()));
    for s in ["-b:v", rate.as_str(), "-maxrate", rate.as_str(), "-bufsize", rate.as_str(), "-bf", "0", "-g", gop.as_str()] {
        a.push(s.to_string());
    }
    match codec {
        Codec::H264 => {
            // libopenh264 takes no `baseline`, only constrained_baseline, main and high.
            let profile = if matches!(vendor(encoder), "amf" | "cpu") { "constrained_baseline" } else { "baseline" };
            a.extend(["-profile:v".to_string(), profile.to_string()]);
        }
        Codec::H265 => a.extend(["-profile:v".to_string(), "main".to_string()]),
        Codec::Av1 => {}
    }
    a
}

/// Same chain as the stream (spec 3.1): 5 frames of the main monitor, 720p60, to nowhere. A failing
/// chain fails at its first frame (E1); 15 frames at 30 fps waited 0.4 s more per probe (#82).
pub fn probe_args(encoder: &str, codec: Codec, chain: Chain) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-init_hw_device", device(chain), "-filter_complex"]
        .map(String::from)
        .to_vec();
    a.push(video_filter("monitor_idx=0", 1280, 720, 60, encoder, chain.direct, None));
    a.extend(["-map", "[v]", "-frames:v", "5"].map(String::from));
    a.extend(video_flags(encoder, codec, 60, 2500, chain.latency, &Advanced::default()));
    a.extend(["-f", "null", "-"].map(String::from));
    a
}

pub use screen_share_core::encoders::pick;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors() {
        assert_eq!(vendor("h264_nvenc"), "nvenc");
        assert_eq!(vendor("av1_amf"), "amf");
        assert_eq!(vendor("hevc_qsv"), "qsv");
        assert_eq!(vendor("libopenh264"), "cpu");
    }

    #[test]
    fn a_vendor_whose_h264_failed_is_skipped() {
        let failed: HashSet<&str> = HashSet::from(["amf"]);
        let amf_av1 = CANDIDATES.iter().find(|c| c.encoder == "av1_amf").unwrap();
        let nvenc_av1 = CANDIDATES.iter().find(|c| c.encoder == "av1_nvenc").unwrap();
        assert!(!should_probe(amf_av1, &failed));
        assert!(should_probe(nvenc_av1, &failed));
    }

    #[test]
    fn h264_comes_first_for_each_vendor() {
        for v in ["nvenc", "amf", "qsv"] {
            let first = CANDIDATES.iter().find(|c| vendor(c.encoder) == v).unwrap();
            assert_eq!(first.codec, Codec::H264, "{v}");
        }
        assert_eq!(CANDIDATES.last().unwrap().encoder, "libopenh264");
    }

    #[test]
    fn filter_is_gfxcapture_box_then_the_latch_then_fps() {
        let f = video_filter("monitor_idx=1", 1920, 1080, 60, "h264_nvenc", false, None);
        assert_eq!(f, "gfxcapture=monitor_idx=1:max_framerate=120:resize_mode=scale_aspect:width=1920:height=1080:capture_cursor=1:dup_frames=1,fps=60[v]");
        let cpu = video_filter("hwnd=42", 1280, 720, 30, "libopenh264", false, None);
        assert!(cpu.ends_with(",fps=30,hwdownload,format=bgra,format=yuv420p[v]"), "{cpu}");
        let latched = video_filter("monitor_idx=0", 1920, 1080, 60, "h264_nvenc", false, Some(1_759_960_000_123_456));
        assert!(
            latched.contains("capture_cursor=1:dup_frames=1,setpts='PTS+if(eq(N,0),st(0,RTCTIME-1759960000123456),ld(0))/(TB*1000000)',fps=60[v]"),
            "{latched}"
        );
    }

    #[test]
    fn the_chains_repeat_frames_on_a_still_source() {
        for e in ["h264_nvenc", "av1_amf", "hevc_qsv", "libopenh264"] {
            let f = video_filter("hwnd=42", 1280, 720, 30, e, false, Some(1));
            assert!(
                f.starts_with("gfxcapture=hwnd=42:max_framerate=60:resize_mode=scale_aspect:width=1280:height=720:capture_cursor=1:dup_frames=1,"),
                "{e}: {f}"
            );
        }
        assert!(probe_args("h264_nvenc", Codec::H264, Chain::READBACK).iter().any(|a| a.contains(":capture_cursor=1:dup_frames=1,")));
    }

    #[test]
    fn amf_and_qsv_get_the_frame_in_system_memory_after_the_latch() {
        let tail = |e: &str| video_filter("monitor_idx=0", 1280, 720, 30, e, false, None);
        for e in ["h264_amf", "hevc_amf", "av1_amf"] {
            assert!(tail(e).ends_with(",fps=30,hwdownload,format=bgra[v]"), "{e}: {}", tail(e));
        }
        for e in ["h264_qsv", "hevc_qsv", "av1_qsv"] {
            assert!(tail(e).ends_with(",fps=30,hwdownload,format=bgra,format=nv12[v]"), "{e}: {}", tail(e));
        }
        for e in ["h264_nvenc", "hevc_nvenc", "av1_nvenc"] {
            assert!(tail(e).ends_with(",fps=30[v]") && !tail(e).contains("hwdownload"), "{e}: {}", tail(e));
        }
        let latched = video_filter("monitor_idx=0", 1920, 1080, 60, "h264_amf", false, Some(1_759_960_000_123_456));
        assert!(latched.ends_with("/(TB*1000000)',fps=60,hwdownload,format=bgra[v]"), "{latched}");
    }

    /// `cargo test -- --ignored every_probe_chain_builds`: each candidate's probe chain gets past
    /// format negotiation with the app's FFmpeg (`tools\ffmpeg-app`, app/ffmpeg/fetch.ps1), and libopenh264,
    /// which every machine has, encodes. A vendor this machine lacks fails later, at the encoder.
    #[test]
    #[ignore]
    fn every_probe_chain_builds() {
        let ffmpeg = std::env::var("SCREEN_SHARE_FFMPEG").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\ffmpeg-app\\ffmpeg.exe").into());
        // AMF's direct chain too; NVENC on the same textures shows here that FFmpeg takes the device's flag.
        let direct = CANDIDATES.iter().filter(|c| matches!(vendor(c.encoder), "amf" | "nvenc")).map(|c| (c, Chain::DIRECT));
        for (c, chain) in CANDIDATES.iter().map(|c| (c, Chain::READBACK)).chain(direct) {
            let out = std::process::Command::new(&ffmpeg).args(probe_args(c.encoder, c.codec, chain)).output().expect("ffmpeg from tools");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(!err.contains("Impossible to convert between the formats") && !err.contains("Error configuring filter graph"), "{}: {err}", c.encoder);
            if c.encoder == "libopenh264" {
                assert!(out.status.success(), "libopenh264 proves the capture itself ran: {err}");
            }
        }
    }

    #[test]
    fn flags_have_no_b_frames_gop_and_profile() {
        let f = video_flags("h264_nvenc", Codec::H264, 60, 10000, true, &Advanced::default());
        let joined = f.join(" ");
        assert!(joined.starts_with("-c:v h264_nvenc"), "{joined}");
        assert!(joined.contains("-b:v 10000k -maxrate 10000k -bufsize 10000k -bf 0 -g 120"), "{joined}");
        assert!(joined.ends_with("-profile:v baseline"), "{joined}");
        assert!(video_flags("h264_amf", Codec::H264, 30, 4000, true, &Advanced::default()).join(" ").ends_with("-profile:v constrained_baseline"));
        assert!(video_flags("hevc_nvenc", Codec::H265, 30, 5000, true, &Advanced::default()).join(" ").ends_with("-profile:v main"));
        assert!(!video_flags("av1_nvenc", Codec::Av1, 30, 4000, true, &Advanced::default()).contains(&"-profile:v".to_string()));
    }

    #[test]
    fn nvenc_outputs_each_frame_at_once_with_or_without_the_switch() {
        for (encoder, codec) in [("h264_nvenc", Codec::H264), ("hevc_nvenc", Codec::H265), ("av1_nvenc", Codec::Av1)] {
            for latency in [true, false] {
                let joined = video_flags(encoder, codec, 60, 10000, latency, &Advanced::default()).join(" ");
                assert!(joined.contains("-delay 0 -zerolatency 1"), "{joined}");
            }
        }
        for (encoder, codec) in [("h264_amf", Codec::H264), ("h264_qsv", Codec::H264), ("libopenh264", Codec::H264)] {
            assert!(!video_flags(encoder, codec, 60, 10000, true, &Advanced::default()).contains(&"-delay".to_string()), "{encoder}");
        }
    }

    #[test]
    fn amf_and_qsv_get_their_latency_flags_unless_told_not_to() {
        let flags = |e: &str, c: Codec, latency: bool| video_flags(e, c, 60, 10000, latency, &Advanced::default()).join(" ");
        assert!(flags("h264_amf", Codec::H264, true).contains("-async_depth 1 -latency 1"));
        assert!(flags("hevc_amf", Codec::H265, true).contains("-async_depth 1 -latency 1"));
        assert!(flags("av1_amf", Codec::Av1, true).contains("-async_depth 1 -latency lowest_latency"));
        for (e, c) in [("h264_qsv", Codec::H264), ("hevc_qsv", Codec::H265), ("av1_qsv", Codec::Av1)] {
            let f = flags(e, c, true);
            assert!(f.contains("-async_depth 1"), "{f}");
            assert!(!f.contains("-latency"), "{f}");
        }
        for (e, c) in [("h264_amf", Codec::H264), ("av1_amf", Codec::Av1), ("h264_qsv", Codec::H264)] {
            let f = flags(e, c, false);
            assert!(!f.contains("-async_depth") && !f.contains("-latency"), "{f}");
        }
    }

    #[test]
    fn probe_uses_the_real_path_to_null() {
        let a = probe_args("av1_nvenc", Codec::Av1, Chain::READBACK).join(" ");
        assert!(a.contains("-init_hw_device d3d11va -filter_complex gfxcapture=monitor_idx=0:"), "{a}");
        assert!(a.contains("-frames:v 5 "), "{a}");
        assert!(a.ends_with("-f null -"), "{a}");
        assert!(a.contains(":max_framerate=120:") && a.contains(",fps=60[v]") && a.contains(" -g 120"), "{a}");
        assert!(!probe_args("h264_qsv", Codec::H264, Chain::WITHOUT_LATENCY).contains(&"-async_depth".to_string()));
    }

    #[test]
    fn the_inventory_tells_which_encoders_go_without_latency_flags() {
        set_without_latency_flags(vec!["h264_qsv".into()]);
        assert!(!latency_flags("h264_qsv"));
        assert!(latency_flags("h264_amf"));
        assert!(latency_flags("h264_nvenc"));
        set_without_latency_flags(Vec::new());
        assert!(latency_flags("h264_qsv"));
    }

    #[tokio::test]
    async fn an_encoder_that_fails_straight_from_the_gpu_goes_back_to_the_readback() {
        let _alone = DIRECT_TESTS.lock().await;
        set_direct(vec!["hevc_amf".into(), "av1_amf".into()]);
        assert_eq!(chain("av1_amf"), Chain::DIRECT);
        assert_eq!(chain("h264_amf"), Chain::READBACK, "never approved that way");
        drop_direct("av1_amf");
        assert_eq!((chain("av1_amf"), chain("hevc_amf")), (Chain::READBACK, Chain::DIRECT));
        set_direct(Vec::new());
    }

    #[test]
    fn nvenc_amf_and_qsv_change_their_bitrate_on_the_air_for_every_codec_and_libopenh264_restarts() {
        let on_air: Vec<&str> = CANDIDATES.iter().map(|c| c.encoder).filter(|e| reconfigures(e)).collect();
        assert_eq!(on_air, [
            "h264_nvenc", "hevc_nvenc", "av1_nvenc",
            "h264_amf", "hevc_amf", "av1_amf",
            "h264_qsv", "hevc_qsv", "av1_qsv",
        ]);
        assert!(!reconfigures("libopenh264"), "a vendor outside the set Restarts");
        assert!(!reconfigures("h264_mf"), "a vendor outside the set Restarts");
    }

    #[test]
    fn libopenh264_asks_for_the_bitrate_in_constrained_baseline_without_x264_flags() {
        let f = video_flags("libopenh264", Codec::H264, 60, 8000, true, &Advanced::default()).join(" ");
        assert_eq!(f, "-c:v libopenh264 -rc_mode bitrate -slices 4 -b:v 8000k -maxrate 8000k -bufsize 8000k -bf 0 -g 120 -profile:v constrained_baseline");
        assert!(!f.contains("-preset") && !f.contains("-tune"), "{f}");
    }

    #[test]
    fn default_advanced_is_today_s_flags_exactly() {
        let today = "-c:v av1_nvenc -preset p4 -tune ll -rc cbr -delay 0 -zerolatency 1 -b:v 10000k -maxrate 10000k -bufsize 10000k -bf 0 -g 120";
        assert_eq!(video_flags("av1_nvenc", Codec::Av1, 60, 10000, true, &Advanced::default()).join(" "), today);
    }

    #[test]
    fn nvenc_takes_every_knob() {
        let a = Advanced { preset: "p6".into(), tune: "ull".into(), spatial_aq: true, multipass: "qres".into(), keyframe_sec: 4 };
        let f = video_flags("hevc_nvenc", Codec::H265, 60, 12000, true, &a).join(" ");
        assert!(f.contains("-preset p6 -tune ull -rc cbr -delay 0 -zerolatency 1 -spatial-aq 1 -multipass qres"), "{f}");
        assert!(f.contains("-bf 0 -g 240"), "{f}");
        let full = Advanced { multipass: "fullres".into(), spatial_aq: false, ..a };
        let f = video_flags("h264_nvenc", Codec::H264, 30, 6000, true, &full).join(" ");
        assert!(f.contains("-multipass fullres") && !f.contains("-spatial-aq"), "{f}");
    }

    #[test]
    fn other_encoders_take_only_the_keyframe_interval() {
        let a = Advanced { preset: "p7".into(), tune: "ull".into(), spatial_aq: true, multipass: "fullres".into(), keyframe_sec: 10 };
        for (e, c) in [("h264_amf", Codec::H264), ("av1_qsv", Codec::Av1), ("libopenh264", Codec::H264)] {
            let mine = video_flags(e, c, 120, 10000, true, &a).join(" ");
            let today = video_flags(e, c, 120, 10000, true, &Advanced::default()).join(" ");
            assert_eq!(mine, today.replace("-g 240", "-g 1200"), "{e}");
            assert!(!mine.contains("-spatial-aq") && !mine.contains("-multipass") && !mine.contains("p7"), "{e}");
        }
        let one = Advanced { keyframe_sec: 1, ..Advanced::default() };
        assert!(video_flags("libopenh264", Codec::H264, 30, 2500, true, &one).join(" ").contains("-g 30"));
    }
}
