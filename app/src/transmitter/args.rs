//! FFmpeg command for a stream (spec 3.1). Pure: testable without a GPU.
use crate::encoders::{video_filter, video_flags};
use crate::protocol::{Codec, Encoder, Source, StreamConfig};

/// Where FFmpeg publishes: the Stream's RTSP port (relay or Direct) or none, the session path and
/// its token, the Replay buffer's port; and the loopback
/// port FFmpeg's control channel connects to at start (live-bitrate spec 2).
pub struct Target {
    /// The RTSP port the Stream goes to (the relay's, or Direct's MediaMTX); None: Replay only.
    pub stream: Option<u16>,
    pub id: String,
    pub token: String,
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
        // The session hands FFmpeg a game's window, never the game (app-core `games`): no window.
        Source::Game { .. } => "hwnd=0".into(),
    }
}

/// `t0_wall_us`: this run's t0 on the wall clock, for the video's latch (spec 5.1). The audio
/// leaves the mixer D after its capture and `asetpts` moves it back by D (R8: `-itsoffset` does
/// nothing on the pipe). The audio pipe is a WAV stream (`mixer::wav_header`, then the mixer's f32
/// blocks) read with `-max_size` of one block: the raw `f32le` demuxer emits 85 ms packets and the
/// muxer holds each video frame until an audio packet with a later DTS arrives (R8.md, 2026-10-12);
/// `-probesize 32 -analyzeduration 0` keeps the WAV probe from waiting 0.5 s before the first frame.
/// `source_size` is the monitor or window in pixels when the stream starts (None: the plain 16:9 box).
pub fn args(config: &StreamConfig, encoder: &Encoder, target: &Target, t0_wall_us: i64, latency: bool, source_size: Option<(u32, u32)>) -> Vec<String> {
    let (width, height) = fit(source_size, size(config.resolution));
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-stats_period", "0.5"].map(String::from).to_vec();
    a.extend(["-control".to_string(), format!("tcp://127.0.0.1:{}", target.control)]);
    a.extend([
        "-init_hw_device", "d3d11va",
        "-thread_queue_size", "1024", "-f", "wav", "-max_size", "3840",
        "-probesize", "32", "-analyzeduration", "0", "-i", "pipe:0", "-filter_complex",
    ]
    .map(String::from));
    a.push(video_filter(&selector(&config.source), width, height, config.fps, &encoder.encoder, Some(t0_wall_us)));
    a.extend(["-map", "[v]", "-map", "0:a"].map(String::from));
    a.extend(video_flags(&encoder.encoder, encoder.codec, config.fps, config.bitrate_kbps, latency, &config.advanced.clone().unwrap_or_default()));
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
    let rtsp = format!("rtsp://app:{}@127.0.0.1:{}/{}", target.token, stream, target.id);
    match target.replay {
        None => {
            a.extend(["-f", "rtsp", "-rtsp_transport", "tcp"].map(String::from));
            a.push(rtsp);
        }
        // RB1's chain: tee hides the outputs from FFmpeg's global-header detection; `onfail` contains a
        // closed pipe and only the `fifo` a stalled one. Two levels of escaping or `queue_size` lands
        // on Matroska and the slave is dropped in silence.
        Some(port) => {
            a.extend(["-flags", "+global_header", "-f", "tee"].map(String::from));
            a.push(format!("[f=rtsp:rtsp_transport=tcp]{rtsp}|[f=matroska:live=1:onfail=ignore:use_fifo=1:fifo_options=drop_pkts_on_overflow=1\\\\:queue_size=2048]tcp://127.0.0.1:{port}"));
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Advanced, CodecChoice, Transport};

    fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
        let i = a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing in {a:?}"));
        &a[i + 1]
    }

    fn config(source: Source, resolution: u32, fps: u32, kbps: u32) -> StreamConfig {
        StreamConfig { source, codec: CodecChoice::Auto, resolution, fps, bitrate_kbps: kbps, bitrate_from_table: false, lower_bitrate: true, microphone: false, microphone_device: None, exclusions: vec![], transport: Transport::Server, advanced: None, replay: false, replay_minutes: 5, replay_hotkey: crate::hotkey::DEFAULT.into(), transmit: true }
    }

    #[test]
    fn replay_off_is_todays_chain_and_on_is_rb1s_tee() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let mut target = Target { stream: Some(50123), id: "abcdefghij".into(), token: "T".into(), control: 50124, replay: None };
        let off = args(&config(Source::Monitor { index: 0 }, 1080, 60, 8000), &e, &target, 1, true, None);
        assert_eq!(off[off.len() - 5..], ["-f", "rtsp", "-rtsp_transport", "tcp", "rtsp://app:T@127.0.0.1:50123/abcdefghij"]);
        assert!(!off.iter().any(|x| x == "tee" || x == "-flags"), "{off:?}");
        target.replay = Some(50125);
        let on = args(&config(Source::Monitor { index: 0 }, 1080, 60, 8000), &e, &target, 1, true, None);
        assert_eq!(on[on.len() - 5..on.len() - 1], ["-flags", "+global_header", "-f", "tee"]);
        assert_eq!(on.last().unwrap(), r"[f=rtsp:rtsp_transport=tcp]rtsp://app:T@127.0.0.1:50123/abcdefghij|[f=matroska:live=1:onfail=ignore:use_fifo=1:fifo_options=drop_pkts_on_overflow=1\\:queue_size=2048]tcp://127.0.0.1:50125");
    }

    #[test]
    fn replay_only_has_the_pipe_and_no_rtsp() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let target = Target { stream: None, id: "abcdefghij".into(), token: "T".into(), control: 50124, replay: Some(50125) };
        let only = StreamConfig { replay: true, transmit: false, ..config(Source::Monitor { index: 0 }, 1080, 60, 8000) };
        let a = args(&only, &e, &target, 1, true, None);
        assert_eq!(a[a.len() - 5..], ["-f", "matroska", "-live", "1", "tcp://127.0.0.1:50125"]);
        assert!(!a.iter().any(|x| x.contains("rtsp") || x == "tee"), "{a:?}");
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
            ("libx264", Codec::H264),
        ];
        let sources = [Source::Monitor { index: 0 }, Source::Window { id: "0x00000010".into() }];
        let target = Target { stream: Some(50123), id: "abcdefghij".into(), token: "TOKEN_x-1".into(), control: 50124, replay: None };
        for (name, codec) in encoders {
            for (resolution, (w, h)) in [(1440, (2560, 1440)), (1080, (1920, 1080)), (720, (1280, 720))] {
                for fps in [120, 60, 30] {
                    for source in &sources {
                        let e = Encoder { codec, encoder: name.into(), reconfigures: false };
                        let a = args(&config(source.clone(), resolution, fps, 7500), &e, &target, 1_759_960_000_000_000, true, None);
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
                        assert_eq!(a.last().unwrap(), "rtsp://app:TOKEN_x-1@127.0.0.1:50123/abcdefghij");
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
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let target = Target { stream: Some(1), id: "abcdefghij".into(), token: "t".into(), control: 1, replay: None };
        let a = args(&config(Source::Window { id: "0x10".into() }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, true, Some((1000, 1000)));
        assert!(after(&a, "-filter_complex").contains("width=1080:height=1080"), "{a:?}");
    }

    #[test]
    fn the_audio_moves_d_earlier_after_its_input_and_the_latch_takes_this_runs_t0() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let target = Target { stream: Some(1), id: "abcdefghij".into(), token: "t".into(), control: 1, replay: None };
        let a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 42_000_000, true, None);
        let af = a.iter().position(|x| x == "-af").unwrap();
        let input = a.iter().position(|x| x == "pipe:0").unwrap();
        let codec = a.iter().position(|x| x == "-c:a").unwrap();
        assert!(input < af && af < codec, "-af is an output option of the audio, before its codec");
        assert!(!a.contains(&"-itsoffset".to_string()), "a no-op on the raw pipe (R8)");
        assert!(after(&a, "-filter_complex").contains("RTCTIME-42000000"));
    }

    #[test]
    fn the_hosts_advanced_section_reaches_the_flags() {
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let target = Target { stream: Some(1), id: "abcdefghij".into(), token: "t".into(), control: 1, replay: None };
        let mut c = config(Source::Monitor { index: 0 }, 1080, 60, 10000);
        c.advanced = Some(Advanced { preset: "p6".into(), tune: "ull".into(), spatial_aq: true, multipass: "qres".into(), keyframe_sec: 4 });
        let a = args(&c, &e, &target, 1, true, None);
        assert_eq!(after(&a, "-preset"), "p6");
        assert_eq!(after(&a, "-tune"), "ull");
        assert_eq!(after(&a, "-g"), "240");
        c.advanced = None;
        let a = args(&c, &e, &target, 1, true, None);
        assert_eq!(after(&a, "-preset"), "p4");
        assert_eq!(after(&a, "-g"), "120");
    }

    #[test]
    fn an_encoder_without_latency_flags_streams_without_them() {
        let target = Target { stream: Some(1), id: "abcdefghij".into(), token: "t".into(), control: 1, replay: None };
        let e = Encoder { codec: Codec::H264, encoder: "h264_qsv".into(), reconfigures: false };
        let a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, false, None);
        assert!(!a.contains(&"-async_depth".to_string()), "{a:?}");
        let with = args(&config(Source::Monitor { index: 0 }, 1080, 60, 10000), &e, &target, 1_759_960_000_000_000, true, None);
        assert_eq!(after(&with, "-async_depth"), "1");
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
        let target = Target { stream: Some(1), id: "f2".into(), token: "t".into(), control: control.local_addr().unwrap().port(), replay: None };
        let e = Encoder { codec: Codec::H264, encoder: "h264_nvenc".into(), reconfigures: false };
        let mut a = args(&config(Source::Window { id: window }, 1080, 60, 6000), &e, &target, t0, true, None);
        let rtsp = a.windows(2).position(|w| w[0] == "-f" && w[1] == "rtsp").unwrap();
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
    /// 3 s of monitor 0 to `-f null`, then the three NVENC codecs to a real MediaMTX over RTSP (opus and
    /// each codec's RTP packetizer). NVENC and libx264 must run; AMF and QSV may only fail for want of
    /// their hardware.
    #[test]
    #[ignore]
    fn every_live_chain_runs() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        let t0 = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as i64;
        let listener = control_listener();
        let control = listener.local_addr().unwrap().port();
        for c in crate::encoders::CANDIDATES.iter() {
            let target = Target { stream: Some(1), id: "f3".into(), token: "t".into(), control, replay: None };
            let e = Encoder { codec: c.codec, encoder: c.encoder.into(), reconfigures: false };
            let mut a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 6000), &e, &target, t0(), true, None);
            let rtsp = a.windows(2).position(|w| w[0] == "-f" && w[1] == "rtsp").unwrap();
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

        let dir = std::env::temp_dir().join(format!("f3-mediamtx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let yml = format!(
            "logLevel: warn\nauthMethod: internal\nauthInternalUsers:\n  - user: app\n    pass: \"t\"\n    permissions: [{{action: publish}}]\n\
             api: no\nmetrics: no\npprof: no\nplayback: no\nrtsp: yes\nrtspTransports: [tcp]\nrtspEncryption: \"no\"\nrtspAddress: 127.0.0.1:{port}\n\
             rtmp: no\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\npaths:\n  all_others:\n"
        );
        std::fs::write(dir.join("mediamtx.yml"), yml).unwrap();
        let mut mtx = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\mediamtx\\mediamtx.exe"))
            .arg(dir.join("mediamtx.yml"))
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("tools\\mediamtx\\mediamtx.exe");
        std::thread::sleep(Duration::from_secs(1));
        let mut results = Vec::new();
        for (codec, encoder) in [(Codec::H264, "h264_nvenc"), (Codec::H265, "hevc_nvenc"), (Codec::Av1, "av1_nvenc")] {
            let target = Target { stream: Some(port), id: format!("f3-{encoder}"), token: "t".into(), control, replay: None };
            let e = Encoder { codec, encoder: encoder.into(), reconfigures: false };
            let mut a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 6000), &e, &target, t0(), true, None);
            let rtsp = a.windows(2).position(|w| w[0] == "-f" && w[1] == "rtsp").unwrap();
            a.insert(rtsp, "3".into());
            a.insert(rtsp, "-t".into());
            results.push((encoder, run_chain(&ffmpeg_app(), &a, 3)));
            // The same through `tee`, with the buffer's reader on the pipe: it must get bytes, or
            // `onfail=ignore` dropped the slave in silence (RB1).
            let pipe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port_pipe = pipe.local_addr().unwrap().port();
            let reader = std::thread::spawn(move || {
                let (stream, _) = pipe.accept().unwrap();
                std::io::copy(&mut &stream, &mut std::io::sink()).unwrap_or(0)
            });
            let target = Target { stream: Some(port), id: format!("f3-tee-{encoder}"), token: "t".into(), control, replay: Some(port_pipe) };
            let mut a = args(&config(Source::Monitor { index: 0 }, 1080, 60, 6000), &e, &target, t0(), true, None);
            let flags = a.iter().position(|x| x == "-flags").unwrap();
            a.insert(flags, "3".into());
            a.insert(flags, "-t".into());
            let tee = run_chain(&ffmpeg_app(), &a, 3);
            let bytes = reader.join().unwrap();
            assert!(bytes > 0, "{encoder}: no bytes on the Replay pipe: {}", tee.1);
            results.push((encoder, tee));
        }
        let _ = mtx.kill();
        let _ = mtx.wait();
        let _ = std::fs::remove_dir_all(&dir);
        for (encoder, (ran, err)) in results {
            eprintln!("{encoder} over RTSP: ran={ran}");
            assert!(ran && !broken(&err), "{encoder} over RTSP: {err}");
        }
    }
}
