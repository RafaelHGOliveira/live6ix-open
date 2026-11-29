//! The remux of a save, by the FFmpeg the app already runs: every OS's `Job` keeps the child in line.
use super::{Remux, remux_args};
use crate::platform::{Job, Platform};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct FfmpegRemux<P: Platform> {
    ffmpeg: PathBuf,
    job: Arc<P::Job>,
}

impl<P: Platform> FfmpegRemux<P> {
    pub fn new(ffmpeg: PathBuf, job: Arc<P::Job>) -> Self {
        FfmpegRemux { ffmpeg, job }
    }
}

impl<P: Platform> Remux for FfmpegRemux<P> {
    /// Runs on a blocking thread of the runtime (`Replay::save` blocks): the child and its pipes are
    /// tokio's, as every OS's `Job::prepare` wants them.
    fn remux(&mut self, matroska: &mut dyn Read, dest: &Path) -> Result<(), String> {
        let runtime = tokio::runtime::Handle::current();
        let mut command = tokio::process::Command::new(&self.ffmpeg);
        command.args(remux_args(dest)).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
        <P::Job as Job>::prepare(&mut command);
        let mut child = runtime.block_on(async { command.spawn() }).map_err(|e| e.to_string())?;
        self.job.assign(&child).map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let errors = runtime.spawn(async move {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text).await;
            String::from_utf8_lossy(&text).into_owned()
        });
        let mut chunk = vec![0u8; 1 << 20];
        loop {
            let n = matroska.read(&mut chunk).map_err(|e| e.to_string())?;
            // A write that fails is FFmpeg gone: its exit and its words say why.
            if n == 0 || runtime.block_on(stdin.write_all(&chunk[..n])).is_err() {
                break;
            }
        }
        drop(stdin);
        let status = runtime.block_on(child.wait()).map_err(|e| e.to_string())?;
        let errors = runtime.block_on(errors).unwrap_or_default();
        if status.success() { Ok(()) } else { Err(if errors.trim().is_empty() { format!("FFmpeg exited with {status}") } else { errors }) }
    }
}
