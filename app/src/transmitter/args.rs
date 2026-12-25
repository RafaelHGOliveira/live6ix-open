//! FFmpeg command for a stream (spec 3.1). Pure: testable without a GPU.
use crate::encoders::{Chain, device, video_filter, video_flags};
use crate::protocol::{Codec, Encoder, Source, StreamConfig};

/// The media hub's two loopback UDP ports (issue #76): FFmpeg's `rtp` muxer carries one stream each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rtp {
    pub video: u16,
    pub audio: u16,
}

/// Where FFmpeg sends the Stream (the media hub's RTP ports, or none) and the Replay buffer's port; and
/// the loopback port FFmpeg's control channel connects to at start (live-bitrate spec 2).
pub struct Target {
    /// The ports of the media hub the Stream goes to; None: Replay only.
    pub stream: Option<Rtp>,
    pub control: u16,
    /// Replay on at Start: the loopback port the buffer's reader listens on (Windows's channel, RB1).
    pub replay: Option<u16>,
}

pub fn size(resolution: u32) -> (u32, u32) {
    match resolution {
        1440 => (2560, 1440),
        720 => (1280, 720),
        _ => (1920, 1080),
    }
}

/// The largest box with the source's shape inside the 16:9 one, even sides. gfxcapture snaps the
/// picture to the top-left corner of its box, so a box of another shape left the bars there.
pub fn fit(source: Option<(u32, u32)>, (bw, bh): (u32, u32)) -> (u32, u32) {
    let even = |n: u64| ((n / 2 * 2) as u32).max(2);
    match source {
        Some((sw, sh)) if sw > 0 && sh > 0 => {
            let (sw, sh, bw64, bh64) = (sw as u64, sh as u64, bw as u64, bh as u64);
            if sw * bh64 >= sh * bw64 { (bw, even(bw64 * sh / sw)) } else { (even(bh64 * sw / sh), bh) }
        }
        _ => (bw, bh),
    }
}

/// Monitor by index (same order as EnumDisplayMonitors); window by HWND in decimal.
pub fn selector(source: &Source) -> String {
    match source {
        Source::Monitor { index } => format!("monitor_idx={index}"),
        Source::Window { id } => {
            let hwnd = u64::from_str_radix(id.trim_start_matches("0x"), 16).unwrap_or(0);
            format!("hwnd={hwnd}")
        }
    }
}

/// `t0_wall_us`: this run's t0 on the wall clock, for the video's latch (spec 5.1). The audio
/// leaves the mixer D after its capture and `asetpts` moves it back by D (R8: `-itsoffset` does
/// nothing on the pipe). The audio pipe is a WAV stream (`mixer::wav_header`, then the mixer's f32
/// blocks) read with `-max_size` of one block: the raw `f32le` demuxer emits 85 ms packets and the
/// muxer holds each video frame until an audio packet with a later DTS arrives (R8.md, 2026-10-12);
/// `-probesize 32 -analyzeduration 0` keeps the WAV probe from waiting 0.5 s before the first frame.
/// `source_size` is the monitor or window in pixels when the stream starts (None: the plain 16:9 box).
pub fn args(config: &StreamConfig, encoder: &Encoder, target: &Target, t0_wall_us: i64, chain: Chain, source_size: Option<(u32, u32)>) -> Vec<String> {
    let (width, height) = fit(source_size, size(config.resolution));
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-stats_period", "0.5"].map(String::from).to_vec();
    a.extend(["-control".to_string(), format!("tcp://127.0.0.1:{}", target.control)]);
    a.extend([
        "-init_hw_device", device(chain),
        "-thread_queue_size", "1024", "-f", "wav", "-max_size", "3840",
        "-probesize", "32", "-analyzeduration", "0", "-i", "pipe:0", "-filter_complex",
    ]
    .map(String::from));
    a.push(video_filter(&selector(&config.source), width, height, config.fps, &encoder.encoder, chain.direct, Some(t0_wall_us)));
    a.extend(["-map", "[v]", "-map", "0:a"].map(String::from));
    a.extend(video_flags(&encoder.encoder, encoder.codec, config.fps, config.bitrate_kbps, chain.latency, &config.advanced.clone().unwrap_or_default()));
    a.extend(["-af".to_string(), format!("asetpts=PTS-{}/TB", crate::audio::mixer::D)]);
    a.extend(["-c:a", "libopus", "-b:a", "128k", "-ar", "48000", "-ac", "2"].map(String::from));
    if encoder.codec == Codec::Av1 {
        // FFmpeg only packetizes AV1 over RTP with this flag (R3).
        a.extend(["-strict", "experimental"].map(String::from));
    }
    // Replay only (issue #49): the buffer's pipe alone, nothing to hide from the detection and nothing
    // to contain. A closed pipe ends the run, and the transmitter retries.
    let Some(stream) = target.stream else {
        a.extend(["-f", "matroska", "-live", "1"].map(String::from));
        a.push(format!("tcp://127.0.0.1:{}", target.replay.unwrap_or_default()));
        return a;
    };
    // The `rtp` muxer carries one stream, so `tee` splits the one encode into two RTP outputs: the video
    // to the hub's first port and the Opus to its second (`pkt_size` keeps a packet under str0m's MTU
    // once it is SRTP). The hub forwards the payloads as they are.
    let mut slaves = Vec::new();
    // A Replay buffer needs the codec's headers once, in the stream's extradata (`+global_header`), which
    // takes them out of the keyframes (NVENC's H.264 and H.265; AV1's sequence header stays). This build
    // has no `dump_extra`, so the media hub puts them back before each Viewer's first keyframe, from the
    // Replay's Matroska header (`Status::ParameterSets`).
    // No RTCP (`skip_rtcp`): FFmpeg would send its sender reports to the RTP port plus one, which can be
    // the other stream's port. `localaddr`: without it FFmpeg's own sockets are bound to every address,
    // which asks the Windows Firewall about `ffmpeg.exe` and leaves them open to the network.
    let rtp = |select: &str, port: u16| format!("[f=rtp:select={select}:rtpflags=skip_rtcp]rtp://127.0.0.1:{port}?pkt_size={RTP_PACKET}&localaddr=127.0.0.1");
    slaves.push(rtp("v", stream.video));
    slaves.push(rtp("a", stream.audio));
    // RB1's chain: tee hides the outputs from FFmpeg's global-header detection; `onfail` contains a
    // closed pipe and only the `fifo` a stalled one. Two levels of escaping or `queue_size` lands
    // on Matroska and the slave is dropped in silence.
    if let Some(port) = target.replay {
        a.extend(["-flags", "+global_header"].map(String::from));
        slaves.push(format!("[f=matroska:live=1:onfail=ignore:use_fifo=1:fifo_options=drop_pkts_on_overflow=1\\\\:queue_size=2048]tcp://127.0.0.1:{port}"));
    }
    a.extend(["-f", "tee"].map(String::from));
    a.push(slaves.join("|"));
    a
}

/// The size of an RTP packet FFmpeg's muxer makes, headers included.
const RTP_PACKET: u32 = 1100;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Advanced, CodecChoice};

    fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
        let i = a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing in {a:?}"));
        &a[i + 1]
    }

    /// The Stream's two outputs for ports 50123 and 50127: no RTCP, and FFmpeg's sockets on loopback.
    const RTP_TEE: &str = "[f=rtp:select=v:rtpflags=skip_rtcp]rtp://127.0.0.1:50123?pkt_size=1100&localaddr=127.0.0.1|[f=rtp:select=a:rtpflags=skip_rtcp]rtp://127.0.0.1:50127?pkt_size=1100&localaddr=127.0.0.1";

    fn config(source: Source, resolution: u32, fps: u32, kbps: u32) -> StreamConfig {
        StreamConfig { source, codec: CodecChoice::Auto, encode_on: Default::default(), resolution, fps, bitrate_kbps: kbps, bitrate_from_table: false, lower_bitrate: true, microphone: false, microphone_device: None, exclusions: vec![], advanced: None, replay: false, replay_minutes: 5, replay_hotkey: crate::hotkey::DEFAULT.into(), transmit: true }
    }

    #[test]
    fn the_stream_goes_as_two_rtp_outputs_of_one_encode_and_replay_adds_rb1s_slave() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let mut target = Target { stream: Some(Rtp { video: 50123, audio: 50127 }), control: 50124, replay: None };
        let off = args(&config(Source::Monitor { index: 0 }, 1080, 60, 8000), &e, &target, 1, Chain::READBACK, None);
        assert_eq!(off[off.len() - 3..off.len() - 1], ["-f", "tee"]);
        assert_eq!(off.last().unwrap(), RTP_TEE, "the video to one port, the Opus to the other, no RTCP, on loopback only");
        assert!(!off.iter().any(|x| x == "-flags" || x.contains("matroska") || x.contains("rtsp")), "no Replay, no headers moved: {off:?}");
        target.replay = Some(50125);
        let on = args(&config(Source::Monitor { index: 0 }, 1080, 60, 8000), &e, &target, 1, Chain::READBACK, None);
        assert_eq!(on[on.len() - 5..on.len() - 1], ["-flags", "+global_header", "-f", "tee"]);
        assert_eq!(
            on.last().unwrap(),
            &format!(r"{RTP_TEE}|[f=matroska:live=1:onfail=ignore:use_fifo=1:fifo_options=drop_pkts_on_overflow=1\\:queue_size=2048]tcp://127.0.0.1:50125"),
            "the Replay slave rides the same encode; the headers it takes out of the keyframes come from its header"
        );
        let av1 = Encoder { codec: Codec::Av1, encoder: "av1_nvenc".into(), reconfigures: false, cpu: false };
        let on = args(&config(Source::Monitor { index: 0 }, 1080, 60, 8000), &av1, &target, 1, Chain::READBACK, None);
        assert!(on.contains(&"experimental".to_string()), "FFmpeg only packetizes AV1 with it");
    }

    #[test]
    fn replay_only_has_the_pipe_and_no_rtp() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let target = Target { stream: None, control: 50124, replay: Some(50125) };
        let only = StreamConfig { replay: true, transmit: false, ..config(Source::Monitor { index: 0 }, 1080, 60, 8000) };
        let a = args(&only, &e, &target, 1, Chain::READBACK, None);
        assert_eq!(a[a.len() - 5..], ["-f", "matroska", "-live", "1", "tcp://127.0.0.1:50125"]);
        assert!(!a.iter().any(|x| x.contains("rtp") || x == "tee"), "{a:?}");
    }

    #[test]
    fn selector_for_monitor_and_window() {
        assert_eq!(selector(&Source::Monitor { index: 1 }), "monitor_idx=1");
        assert_eq!(selector(&Source::Window { id: "0x000A12F4".into() }), "hwnd=660212");
    }

    #[test]
    fn every_combination_follows_the_spec() {
        let encoders = [
            ("av1_nvenc", Codec::Av1), ("hevc_nvenc", Codec::H265), ("h264_nvenc", Codec::H264),
            ("av1_amf", Codec::Av1), ("hevc_amf", Codec::H265), ("h264_amf", Codec::H264),
            ("av1_qsv", Codec::Av1), ("hevc_qsv", Codec::H265), ("h264_qsv", Codec::H264),
            ("libopenh264", Codec::H264),
        ];
        let sources = [Source::Monitor { index: 0 }, Source::Window { id: "0x00000010".into() }];
        let target = Target { stream: Some(Rtp { video: 50123, audio: 50127 }), control: 50124, replay: None };
        for (name, codec) in encoders {
            for (resolution, (w, h)) in [(1440, (2560, 1440)), (1080, (1920, 1080)), (720, (1280, 720))] {
                for fps in [120, 60, 30] {
                    for source in &sources {
                        let e = Encoder { codec, encoder: name.into(), reconfigures: false, cpu: name == "libopenh264" };
                        let a = args(&config(source.clone(), resolution, fps, 7500), &e, &target, 1_759_960_000_000_000, Chain::READBACK, None);
                        let filter = after(&a, "-filter_complex");
                        assert!(filter.starts_with(&format!("gfxcapture={}:", selector(source))), "{filter}");
                        assert!(filter.contains(&format!("resize_mode=scale_aspect:width={w}:height={h}")), "{filter}");
                        assert!(filter.contains(&format!(":max_framerate={}:", 2 * fps)), "{filter}");
                        assert!(filter.contains(":capture_cursor=1:dup_frames=1"), "{filter}");
                        let pace = format!(",fps={fps}");
                        let tail = match crate::encoders::vendor(name) {
                            "amf" => format!("{pace},hwdownload,format=bgra[v]"),
                            "qsv" => format!("{pace},hwdownload,format=bgra,format=nv12[v]"),
                            "cpu" => format!("{pace},hwdownload,format=bgra,format=yuv420p[v]"),
                            _ => format!("{pace}[v]"),
                        };
                        assert!(filter.ends_with(&tail), "{name}: {filter}");
                        assert_eq!(after(&a, "-c:v"), name);
                        assert_eq!(after(&a, "-bf"), "0");
                        assert_eq!(after(&a, "-g"), (fps * 2).to_string());
                        assert_eq!(after(&a, "-b:v"), "7500k");
                        assert_eq!(a.contains(&"experimental".to_string()), codec == Codec::Av1, "{name}");
                        if codec == Codec::H264 {
                            assert!(after(&a, "-profile:v").contains("baseline"), "{name}");
                        }
                        assert_eq!(after(&a, "-i"), "pipe:0");
                        assert_eq!(after(&a, "-f"), "wav");
                        assert_eq!(after(&a, "-max_size"), (crate::audio::mixer::BLOCK * 4).to_string(), "one 10 ms block per packet");
                        assert_eq!(after(&a, "-probesize"), "32");
                        assert_eq!(after(&a, "-analyzeduration"), "0");
                        assert_eq!(after(&a, "-c:a"), "libopus");
                        assert_eq!(a.last().unwrap(), RTP_TEE);
                        assert_eq!(after(&a, "-control"), "tcp://127.0.0.1:50124");
                        assert!(a.iter().position(|x| x == "-control") < a.iter().position(|x| x == "-i"), "a global option");
                        assert!(!a.contains(&"-itsoffset".to_string()));
                        assert_eq!(after(&a, "-af"), "asetpts=PTS-0.054/TB");
                        assert!(filter.contains("setpts='PTS+if(eq(N,0),st(0,RTCTIME-1759960000000000),ld(0))/(TB*1000000)'"), "{filter}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_box_takes_the_shape_of_the_source() {
        assert_eq!(fit(Some((2560, 1440)), (1920, 1080)), (1920, 1080));
        assert_eq!(fit(Some((1718, 1114)), (1920, 1080)), (1664, 1080), "a window narrower than 16:9");
        assert_eq!(fit(Some((3440, 1440)), (1920, 1080)), (1920, 802), "21:9");
        assert_eq!(fit(Some((1080, 1920)), (2560, 1440)), (810, 1440), "portrait monitor");
        assert_eq!(fit(Some((301, 101)), (1280, 720)), (1280, 428), "a small window is scaled up, even sides");
        assert_eq!(fit(None, (1920, 1080)), (1920, 1080));
        assert_eq!(fit(Some((0, 500)), (1920, 1080)), (1920, 1080));
    }

    #[test]
    fn a_window_streams_in_its_own_shape() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: 1, replay: None };
        let a = args(&config(Source::Window { id: "0x10".into() }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, Chain::READBACK, Some((1000, 1000)));
        assert!(after(&a, "-filter_complex").contains("width=1080:height=1080"), "{a:?}");
    }

    #[test]
    fn the_audio_moves_d_earlier_after_its_input_and_the_latch_takes_this_runs_t0() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: 1, replay: None };
        let a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 42_000_000, Chain::READBACK, None);
        let af = a.iter().position(|x| x == "-af").unwrap();
        let input = a.iter().position(|x| x == "pipe:0").unwrap();
        let codec = a.iter().position(|x| x == "-c:a").unwrap();
        assert!(input < af && af < codec, "-af is an output option of the audio, before its codec");
        assert!(!a.contains(&"-itsoffset".to_string()), "a no-op on the raw pipe (R8)");
        assert!(after(&a, "-filter_complex").contains("RTCTIME-42000000"));
    }

    #[test]
    fn the_hosts_advanced_section_reaches_the_flags() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: 1, replay: None };
        let mut c = config(Source::Monitor { index: 0 }, 1080, 60, 10000);
        c.advanced = Some(Advanced { preset: "p6".into(), tune: "ull".into(), spatial_aq: true, multipass: "qres".into(), keyframe_sec: 4 });
        let a = args(&c, &e, &target, 1, Chain::READBACK, None);
        assert_eq!(after(&a, "-preset"), "p6");
        assert_eq!(after(&a, "-tune"), "ull");
        assert_eq!(after(&a, "-g"), "240");
        c.advanced = None;
        let a = args(&c, &e, &target, 1, Chain::READBACK, None);
        assert_eq!(after(&a, "-preset"), "p4");
        assert_eq!(after(&a, "-g"), "120");
    }

    #[test]
    fn an_encoder_without_latency_flags_streams_without_them() {
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: 1, replay: None };
        let e = Encoder { codec: Codec::H264, encoder: "h264_qsv".into(), reconfigures: false, cpu: false };
        let a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, Chain::WITHOUT_LATENCY, None);
        assert!(!a.contains(&"-async_depth".to_string()), "{a:?}");
        let with = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, Chain::READBACK, None);
        assert_eq!(after(&with, "-async_depth"), "1");
    }

    #[test]
    fn amf_straight_from_the_gpu_has_no_readback_and_textures_it_can_bind() {
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: 1, replay: None };
        let e = Encoder { codec: Codec::Av1, encoder: "av1_amf".into(), reconfigures: true, cpu: false };
        let with = |chain| args(&config(Source::Monitor { index: 0 }, 1080, 60, 7000), &e, &target, 1, chain, None);
        let (direct, readback) = (with(Chain::DIRECT), with(Chain::READBACK));
        assert_eq!(after(&direct, "-init_hw_device"), "d3d11va=d3d:,SHADER=1");
        assert!(after(&direct, "-filter_complex").ends_with(",fps=60[v]"), "{direct:?}");
        assert_eq!(after(&readback, "-init_hw_device"), "d3d11va");
        let changed = direct.iter().zip(&readback).filter(|(a, b)| a != b).count();
        assert_eq!((direct.len(), changed), (readback.len(), 2), "the device and the filter, nothing else");
    }

    /// Proof F2 (spec 2026-10-14-own-ffmpeg-build 3): `F2_WINDOW=<inventory id of a window that stays
    /// still> cargo test --lib still_window_keeps_the_audio -- --ignored --nocapture`. The live chain
    /// with h264_nvenc, real-time WAV silence on stdin and `-f null` for 25 s, on tools\ffmpeg-app with
    /// `dup_frames=1`: the audio keeps FFmpeg's clock on the wall clock from the start. `F2_BASELINE=1`
    /// runs `dup_frames=0` and is expected to fail: that is the bug (obs-style-pipeline spec 5.5).
    #[test]
    #[ignore]
    fn still_window_keeps_the_audio() {
        use std::io::{BufRead, Write};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
        let window = std::env::var("F2_WINDOW").expect("F2_WINDOW: the inventory id of a still window");
        let dup = if std::env::var_os("F2_BASELINE").is_some() { "0" } else { "1" };
        let ffmpeg = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\ffmpeg-app\\ffmpeg.exe");
        let t0 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as i64;
        let control = control_listener();
        let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control: control.local_addr().unwrap().port(), replay: None };
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false, cpu: false };
        let mut a = args(&config(Source::Window { id: window }, 1080, 60, 6000), &e, &target, t0, Chain::READBACK, None);
        let rtsp = a.windows(2).position(|w| w[0] == "-f" && w[1] == "tee").unwrap();
        a.truncate(rtsp);
        a.extend(["-f", "null", "-"].map(String::from));
        let level = a.iter().position(|x| x == "-loglevel").unwrap() + 1;
        a[level] = "warning".into();
        // Whatever video_filter writes today, this run's dup_frames is the test's.
        let f = a.iter().position(|x| x == "-filter_complex").unwrap() + 1;
        a[f] = a[f].replace(":dup_frames=1", "").replace(":capture_cursor=1", &format!(":capture_cursor=1:dup_frames={dup}"));

        let start = Instant::now();
        let mut child = Command::new(ffmpeg).args(&a).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("tools\\ffmpeg-app\\ffmpeg.exe (app\\ffmpeg\\fetch.ps1)");
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            if stdin.write_all(&crate::audio::mixer::wav_header()).is_err() {
                return;
            }
            let start = Instant::now();
            for n in 1..=3000u64 {
                if stdin.write_all(&[0u8; 3840]).is_err() {
                    return;
                }
                if let Some(wait) = (start + Duration::from_millis(10 * n)).checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        });
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr).unwrap_or_default());
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut samples: Vec<(f64, f64)> = Vec::new();
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(Ok(us)) = line.strip_prefix("out_time_us=").map(str::parse::<i64>) {
                    samples.push((start.elapsed().as_secs_f64(), us as f64 / 1e6));
                }
            }
            samples
        });
        std::thread::sleep(Duration::from_secs(25));
        let _ = child.kill();
        let _ = child.wait();
        let samples = reader.join().unwrap();
        let log = log.join().unwrap();
        let _ = writer.join();

        eprintln!("dup_frames={dup}: {} progress reports, first {:?}, last {:?}", samples.len(), samples.first(), samples.last());
        // The stream starts with the live: the first out_time within 2 s of FFmpeg's start.
        let first = samples.first().map(|s| s.0);
        assert!(first.is_some_and(|w| w <= 2.0), "no out_time within 2 s (first at {first:?} s): {samples:?}\n{log}");
        // From then on, each second of wall clock moves out_time by 0.8 s or more.
        let settled: Vec<(f64, f64)> = samples.iter().copied().filter(|(wall, _)| *wall >= 2.0).collect();
        assert!(settled.len() >= 40, "progress stopped coming ({} reports after 2 s): {samples:?}\n{log}", settled.len());
        for w in settled.windows(3) {
            let ((w0, o0), (w2, o2)) = (w[0], w[2]);
            assert!(o2 - o0 >= 0.8 * (w2 - w0), "out_time stalled between {w0:.1} s and {w2:.1} s: {samples:?}");
        }
    }

    /// tools\\ffmpeg-app, or `SCREEN_SHARE_FFMPEG` pointing a run at another build.
    fn ffmpeg_app() -> String {
        std::env::var("SCREEN_SHARE_FFMPEG").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\ffmpeg-app\\ffmpeg.exe").into())
    }

    /// For a chain's `-control`: FFmpeg won't start without something listening there. Its connection
    /// waits in the backlog, never accepted.
    fn control_listener() -> std::net::TcpListener {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap()
    }

    /// FFmpeg's own words for a component or option this build lacks, or a chain that can't negotiate.
    fn broken(err: &str) -> bool {
        ["Unknown encoder", "Unknown decoder", "No such filter", "Unrecognized option", "Option not found", "not found", "not present", "Impossible to convert", "Error configuring", "Requested output format", "Protocol not found"]
            .iter()
            .any(|m| err.contains(m))
    }

    /// What AMF and QSV say on a machine without their GPU (E1, AGENTS.md).
    fn hardware_missing(err: &str) -> bool {
        err.contains("amfrt64.dll") || err.contains("MFX session")
    }

    /// Runs one chain (it carries `-progress pipe:1`) with WAV silence on stdin at real time; a chain
    /// still running `secs + 20` s in is killed. Judged by `-progress`, not the exit code: n9.0.2 can
    /// exit 0xC0000005 at teardown after `-t` (AGENTS.md). (reached progress=end with frames, stderr)
    fn run_chain(ffmpeg: &str, a: &[String], secs: u64) -> (bool, String) {
        use std::io::{BufRead, Write};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        assert!(a.windows(2).any(|w| w[0] == "-progress" && w[1] == "pipe:1"), "{a:?}");
        let mut child = Command::new(ffmpeg).args(a).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("tools\\ffmpeg-app\\ffmpeg.exe (app\\ffmpeg\\fetch.ps1)");
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            if stdin.write_all(&crate::audio::mixer::wav_header()).is_err() {
                return;
            }
            for _ in 0..(secs + 20) * 100 {
                if stdin.write_all(&[0u8; 3840]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let stdout = child.stdout.take().unwrap();
        let progress = std::thread::spawn(move || {
            let (mut frames, mut ended) = (0u64, false);
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(Ok(n)) = line.strip_prefix("frame=").map(str::parse::<u64>) {
                    frames = n;
                }
                ended |= line == "progress=end";
            }
            ended && frames > 0
        });
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr).unwrap_or_default());
        let deadline = Instant::now() + Duration::from_secs(secs + 20);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = writer.join();
        (progress.join().unwrap(), log.join().unwrap())
    }

    /// Proof F3 (spec 2026-10-14-own-ffmpeg-build 10): `cargo test --lib every_live_chain_runs -- --ignored
    /// --nocapture`. Every candidate's live chain against tools\ffmpeg-app:
    /// 3 s of monitor 0 to `-f null`, then the three NVENC codecs to two loopback UDP sockets over RTP
    /// (the media hub's ingest: opus and each codec's RTP packetizer), alone and with the Replay buffer's
    /// slave. NVENC and libopenh264 must run; AMF and QSV may only fail for want of their hardware.
    #[test]
    #[ignore]
    fn every_live_chain_runs() {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        let t0 = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as i64;
        let listener = control_listener();
        let control = listener.local_addr().unwrap().port();
        for c in crate::encoders::CANDIDATES.iter() {
            let target = Target { stream: Some(Rtp { video: 1, audio: 7 }), control, replay: None };
            let e = Encoder { codec: c.codec, encoder: c.encoder.into(), reconfigures: false, cpu: c.encoder == "libopenh264" };
            let mut a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 6000), &e, &target, t0(), Chain::READBACK, None);
            let rtsp = a.windows(2).position(|w| w[0] == "-f" && w[1] == "tee").unwrap();
            a.truncate(rtsp);
            a.extend(["-t", "3", "-f", "null", "-"].map(String::from));
            let (ran, err) = run_chain(&ffmpeg_app(), &a, 3);
            eprintln!("{}: ran={ran} {}", c.encoder, err.lines().next().unwrap_or(""));
            assert!(!broken(&err), "{}: {err}", c.encoder);
            match crate::encoders::vendor(c.encoder) {
                "amf" | "qsv" => assert!(ran || hardware_missing(&err), "{}: {err}", c.encoder),
                _ => assert!(ran, "{}: {err}", c.encoder),
            }
        }

        // The packets of each NVENC codec on two UDP sockets, as the hub reads them.
        let socket = || {
            let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            socket.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
            socket
        };
        let mut results = Vec::new();
        for (codec, encoder) in [(Codec::H264, "h264_nvenc"), (Codec::H265, "hevc_nvenc"), (Codec::Av1, "av1_nvenc")] {
            for replay in [false, true] {
                let (video, audio) = (socket(), socket());
                let pipe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let target = Target {
                    stream: Some(Rtp { video: video.local_addr().unwrap().port(), audio: audio.local_addr().unwrap().port() }),
                    control,
                    replay: replay.then(|| pipe.local_addr().unwrap().port()),
                };
                let e = Encoder { codec, encoder: encoder.into(), reconfigures: false, cpu: false };
                let mut a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 6000), &e, &target, t0(), Chain::READBACK, None);
                let at = a.iter().position(|x| x == "-flags").or_else(|| a.windows(2).position(|w| w[0] == "-f" && w[1] == "tee")).unwrap();
                a.insert(at, "3".into());
                a.insert(at, "-t".into());
                // What the hub would read: the packets of the video that start a keyframe, and the audio's.
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let count = |socket: std::net::UdpSocket, codec: Option<Codec>| {
                    let done = done.clone();
                    std::thread::spawn(move || {
                        let (mut packets, mut keys, mut params, mut rtcp, mut buf) = (0, 0, 0, 0, vec![0u8; 2048]);
                        // The sockets stay open until the chain is over, as the hub's do: a closed port would answer FFmpeg with ICMP errors.
                        loop {
                            match socket.recv(&mut buf) {
                                // FFmpeg's RTCP goes to the RTP port plus one, which may be the other socket's.
                                Ok(n) if screen_share_core::media::is_rtcp(&buf[..n]) => rtcp += 1,
                                Ok(n) => {
                                    packets += 1;
                                    if let Some(codec) = codec
                                        && let Some((_, _, payload)) = screen_share_core::media::rtp_payload(&buf[..n])
                                    {
                                        keys += usize::from(screen_share_core::media::key_start(codec, payload));
                                        params += usize::from(screen_share_core::media::carries_parameter_sets(codec, payload));
                                    }
                                }
                                Err(_) if done.load(std::sync::atomic::Ordering::Relaxed) => break,
                                Err(_) => {}
                            }
                        }
                        (packets, keys, params, rtcp)
                    })
                };
                let (video, audio) = (count(video, Some(codec)), count(audio, None));
                let pipe_reader = replay.then(|| {
                    let pipe = pipe;
                    std::thread::spawn(move || {
                        let (stream, _) = pipe.accept().unwrap();
                        use std::io::Read;
                        let (mut total, mut head, mut buf) = (0u64, Vec::new(), vec![0u8; 65536]);
                        let mut stream = &stream;
                        // What the App reads off the pipe: the header up to the first Cluster, then the parameter sets in it.
                        while let Ok(n @ 1..) = stream.read(&mut buf) {
                            if !head.windows(4).any(|w| w == [0x1F, 0x43, 0xB6, 0x75]) {
                                head.extend_from_slice(&buf[..n]);
                            }
                            total += n as u64;
                        }
                        (total, screen_share_core::media::parameter_sets_in(codec, &head).len())
                    })
                });
                let ran = run_chain(&ffmpeg_app(), &a, 3);
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                let (video, audio) = (video.join().unwrap(), audio.join().unwrap());
                // `onfail=ignore` would drop the Replay slave in silence (RB1): its reader must get bytes.
                let mut header_sets = None;
                if let Some(reader) = pipe_reader {
                    let (bytes, sets) = reader.join().unwrap();
                    assert!(bytes > 0, "{encoder}: no bytes on the Replay pipe: {}", ran.1);
                    header_sets = Some(sets);
                }
                results.push((encoder, replay, ran, video, audio, header_sets));
            }
        }
        for (encoder, replay, (ran, err), (video, keys, params, rtcp_v), (audio, _, _, rtcp_a), header_sets) in results {
            eprintln!("{encoder} replay={replay} over RTP: ran={ran} video {video} packets, {keys} keyframe starts, {params} with parameter sets in band, audio {audio} packets, RTCP {rtcp_v}+{rtcp_a}, Replay header sets {header_sets:?}");
            // The hub reads RTP only: FFmpeg's RTCP (which lands on the next port) must not come at all.
            assert_eq!(rtcp_v + rtcp_a, 0, "{encoder} replay={replay}: FFmpeg sent RTCP");
            // A Viewer joining at a keyframe needs the parameter sets: in band (no Replay; AV1 always) or, with
            // the Replay's global header, in its Matroska header, which the hub injects (issue #76).
            if replay && !encoder.starts_with("av1") {
                assert!(header_sets.is_some_and(|n| n >= 2), "{encoder} replay: the Replay header holds {header_sets:?} parameter sets");
            } else {
                assert!(params > 0, "{encoder} replay={replay}: no parameter sets in the RTP stream");
            }
            assert!(ran && !broken(&err), "{encoder} over RTP: {err}");
            assert!(video > 0 && keys > 0 && audio > 0, "{encoder} replay={replay}: video {video}, keyframe starts {keys}, audio {audio}");
        }
    }
}
