//! FFmpeg child: audio on stdin, progress on stdout, stderr drained; closing the job kills it.
use screen_share::job::Job;
use screen_share::transmitter::process::{Running, spawn};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

/// tools/ffmpeg (gitignored); None, with a note, on a machine without it (CI), and the test is skipped.
fn ffmpeg() -> Option<PathBuf> {
    let path = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/ffmpeg/bin/ffmpeg.exe"));
    if !path.exists() {
        eprintln!("skipped: no {}", path.display());
        return None;
    }
    Some(path)
}

#[tokio::test]
async fn pipes_audio_reports_progress_and_ends_when_stdin_closes() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let job = Job::new().unwrap();
    let args: Vec<String> = [
        "-hide_banner", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-stats_period", "0.2",
        "-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "pipe:0",
        "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30",
        "-map", "1:v", "-map", "0:a", "-c:v", "mpeg4", "-c:a", "libopus", "-shortest", "-f", "null", "-",
    ]
    .map(String::from)
    .to_vec();
    let Running { mut child, mut stdin, mut progress, tail: _ } = spawn(&ffmpeg, &args, &job, "libopenh264").unwrap();
    let writer = tokio::spawn(async move {
        let block = vec![0u8; 480 * 2 * 4]; // 10 ms of silence
        for _ in 0..200 {
            stdin.write_all(&block).await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // stdin drops here: FFmpeg sees the end of the audio and finishes.
    });
    let mut saw_frames = false;
    let mut saw_end = false;
    while let Ok(Some(p)) = timeout(Duration::from_secs(10), progress.recv()).await {
        saw_frames |= p.frame > 0;
        if p.end {
            saw_end = true;
            break;
        }
    }
    writer.await.unwrap();
    let status = timeout(Duration::from_secs(10), child.wait()).await.unwrap().unwrap();
    assert!(saw_frames, "progress reported frames");
    assert!(saw_end, "progress=end arrived");
    assert!(status.success(), "{status:?}");
}

#[tokio::test]
async fn closing_the_job_kills_ffmpeg() {
    let Some(ffmpeg) = ffmpeg() else { return };
    let job = Job::new().unwrap();
    let mut child = tokio::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-re", "-f", "lavfi", "-i", "nullsrc", "-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    job.assign(&child).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(child.try_wait().unwrap().is_none(), "still running before the job closes");
    drop(job);
    // Windows ends a job's processes with exit code 0, so the proof is the timing: alive at
    // 500 ms, gone within 5 s of closing the job (nullsrc with -re never ends by itself).
    timeout(Duration::from_secs(5), child.wait()).await.expect("killed with the job").unwrap();
}
