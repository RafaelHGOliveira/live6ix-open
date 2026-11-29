//! FFmpeg child: audio PCM on stdin, `-progress` on stdout, stderr drained into a short tail.
use crate::job::Job;
use crate::transmitter::policy::{Progress, ProgressParser, StderrTail};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

/// Without it FFmpeg shares the console and gets Ctrl+C before the app can send `end`.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Running {
    pub child: Child,
    pub stdin: ChildStdin,
    pub progress: mpsc::UnboundedReceiver<Progress>,
    pub tail: Arc<Mutex<StderrTail>>,
}

pub fn spawn(ffmpeg: &Path, args: &[String], job: &Job, encoder: &str) -> std::io::Result<Running> {
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn()?;
    job.assign(&child).map_err(std::io::Error::other)?;
    if let Err(e) = crate::priority::cpu(&child, encoder) {
        eprintln!("priority: the CPU class was refused ({e})");
    }
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    let (sender, progress) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut parser = ProgressParser::default();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(p) = parser.line(&line)
                && sender.send(p).is_err()
            {
                break;
            }
        }
    });

    // Always drained: a full stderr pipe would block FFmpeg.
    let tail = Arc::new(Mutex::new(StderrTail::default()));
    let writer = tail.clone();
    tokio::spawn(async move {
        // Byte lines: a non-UTF-8 line (a window title in the local code page) must not end the drain.
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            writer.lock().unwrap().push(String::from_utf8_lossy(&line).trim_end().to_string());
            line.clear();
        }
    });
    Ok(Running { child, stdin, progress, tail })
}
