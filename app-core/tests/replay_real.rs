//! The Clip writer against real FFmpeg, Windows' `tools\` binaries: `cargo test --test replay_real -- --ignored`.
//! `ffmpeg-app` remuxes (the App's build, `app/ffmpeg/fetch.ps1`), BtbN's encodes, decodes and counts (`docs/proofs/RB1.md`).
#![cfg(windows)]
use screen_share_core::replay::{ClipSource, Folder, LocalTime, Remux, Replay, Saved, remux_args};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const SECONDS: u64 = 20;
const FPS: usize = 60;
const GOP: usize = 2 * FPS;
const AT: LocalTime = LocalTime { year: 2026, month: 10, day: 31, hour: 12, minute: 0, second: 0 };

fn tool(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools").join(path)
}

struct RealRemux;

impl Remux for RealRemux {
    fn remux(&mut self, matroska: &mut dyn Read, dest: &Path) -> Result<(), String> {
        let mut child = Command::new(std::env::var("SCREEN_SHARE_FFMPEG").map(PathBuf::from).unwrap_or_else(|_| tool("ffmpeg-app/ffmpeg.exe"))).args(remux_args(dest)).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        std::io::copy(matroska, &mut child.stdin.take().unwrap()).map_err(|e| e.to_string())?;
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
    }
}

/// 20 s through `tee`, as the App's chain writes the pipe: a keyframe every 2 s.
fn pipe_bytes(encoder: &[&str]) -> Vec<u8> {
    let out = Command::new(tool("ffmpeg/bin/ffmpeg.exe"))
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &format!("testsrc2=size=640x360:rate={FPS}"), "-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000", "-t", &SECONDS.to_string(), "-map", "0:v", "-map", "1:a"])
        .args(encoder)
        .args(["-bf", "0", "-g", &GOP.to_string(), "-c:a", "libopus", "-b:a", "128k", "-ar", "48000", "-ac", "2", "-flags", "+global_header", "-f", "tee", "[f=matroska:live=1]pipe:1"])
        .output()
        .unwrap();
    assert!(!out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    out.stdout
}

/// Each video packet's flags, oldest first.
fn video_packets(file: &Path) -> Vec<String> {
    let out = Command::new(tool("ffmpeg/bin/ffprobe.exe")).args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=flags", "-of", "csv=p=0"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect()
}

fn codecs(file: &Path) -> String {
    let out = Command::new(tool("ffmpeg/bin/ffprobe.exe")).args(["-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(file).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().collect::<Vec<_>>().join("+")
}

fn decode_errors(file: &Path) -> String {
    let out = Command::new(tool("ffmpeg/bin/ffmpeg.exe")).args(["-v", "error", "-i"]).arg(file).args(["-f", "null", "-"]).output().unwrap();
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn one_clip(saved: Saved) -> PathBuf {
    match saved {
        Saved::Clips(clips) if clips.len() == 1 => clips.into_iter().next().unwrap().path,
        other => panic!("{other:?}"),
    }
}

fn two_clips_cover_the_stream(name: &str, encoder: &[&str], video_codec: &str) {
    let bytes = pipe_bytes(encoder);
    let dir = std::env::temp_dir().join(format!("replay-real-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let replay = Replay::new(Duration::from_secs(60));
    let mut feed = replay.start_stretch(ClipSource::App(name.into()));
    let (first, rest) = bytes.split_at(bytes.len() * 3 / 5);
    for chunk in first.chunks(4096) {
        feed.push(chunk);
    }
    let clip1 = one_clip(replay.save(&Folder::Default(dir.clone()), AT, &mut RealRemux));
    for chunk in rest.chunks(4096) {
        feed.push(chunk);
    }
    let clip2 = one_clip(replay.save(&Folder::Default(dir.clone()), LocalTime { second: 30, ..AT }, &mut RealRemux));

    let (packets1, packets2) = (video_packets(&clip1), video_packets(&clip2));
    assert!(packets1[0].starts_with('K') && packets2[0].starts_with('K'), "{name}: a Clip starts on a keyframe");
    let total = packets1.len() + packets2.len();
    let repeat = total.checked_sub(SECONDS as usize * FPS).unwrap_or_else(|| panic!("{name}: {} + {} packets are fewer than the {SECONDS} s stream", packets1.len(), packets2.len()));
    assert!(repeat <= GOP, "{name}: {} + {} packets repeat {repeat}", packets1.len(), packets2.len());
    for clip in [&clip1, &clip2] {
        assert_eq!(codecs(clip), format!("{video_codec}+opus"), "{name}");
        assert_eq!(decode_errors(clip), "", "{name}: {}", clip.display());
    }
    println!("{name}: {} + {} video packets, {repeat} repeated", packets1.len(), packets2.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs tools\\ffmpeg and tools\\ffmpeg-app"]
fn clips_from_the_cut_bytes_remux_and_decode() {
    two_clips_cover_the_stream("h264", &["-c:v", "libopenh264", "-rc_mode", "bitrate", "-b:v", "2000k"], "h264");
    two_clips_cover_the_stream("h265", &["-c:v", "libx265", "-preset", "veryfast", "-b:v", "2000k"], "hevc");
    two_clips_cover_the_stream("av1", &["-c:v", "libsvtav1", "-preset", "10", "-pix_fmt", "yuv420p", "-b:v", "2000k"], "av1");
}
