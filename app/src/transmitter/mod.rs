//! Transmitter (spec 3.1, 5): FFmpeg + audio, supervised and restarted.
pub mod args;
pub mod control;
pub use screen_share_core::transmitter::{CAPTURE_GONE, FFMPEG_FAILED, KILL_WAIT, Publish, Settings, Status, kill, policy};
pub mod process;
mod zero_copy;

use crate::audio::engine;
use crate::job::Job;
use crate::on_air::Sound;
use crate::protocol::{Encoder, Source, StreamConfig};
use policy::{Action, Bottleneck, Ended, RestartPolicy, StatsMeter, UploadWatch, classify, for_log};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};
use zero_copy::ZeroCopy;

pub struct Transmitter {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    audio: watch::Sender<Sound>,
    /// The bitrate FFmpeg should have: the control channel sends each change, a retry starts with it.
    bitrate: watch::Sender<u32>,
    /// How many keyframes were asked for: the control channel sends one per change.
    keyframes: watch::Sender<u64>,
    reconfigures: bool,
}

impl Transmitter {
    pub fn start(settings: Arc<Settings>, job: Arc<Job>, config: StreamConfig, sound: Sound, encoder: Encoder, status: mpsc::UnboundedSender<Status>) -> Transmitter {
        let (stop, stopped) = watch::channel(false);
        let (audio, choice) = watch::channel(sound);
        let (bitrate, kbps) = watch::channel(config.bitrate_kbps);
        let (keyframes, asked) = watch::channel(0);
        let reconfigures = encoder.reconfigures; // the inventory's, from `encoders::reconfigures`
        let task = tokio::spawn(run(settings, job, config, encoder, choice, (kbps, asked), status, stopped));
        Transmitter { stop, task, audio, bitrate, keyframes, reconfigures }
    }

    /// A keyframe on the air, asked through the control channel (the media hub's coalesced requests).
    /// An FFmpeg that doesn't know the command answers `error` and is not asked again; the GOP's
    /// keyframes serve the Viewers.
    pub fn request_keyframe(&self) -> bool {
        self.keyframes.send_modify(|asked| *asked += 1);
        true
    }

    /// The sound changes on the air (the app mixes it, FFmpeg only gets the PCM); a restart picks
    /// up the latest. True: applied without a restart.
    pub fn set_audio(&self, sound: &Sound) -> bool {
        self.audio.send_replace(sound.clone());
        true
    }

    /// The running FFmpeg takes it through the control channel, on an encoder in the "reconfigures"
    /// set; the outcome comes as `Status::Bitrate` or `Status::BitrateFailed`. False: the stream restarts.
    pub fn set_bitrate(&self, kbps: u32) -> bool {
        if !self.reconfigures {
            return false;
        }
        self.bitrate.send_replace(kbps);
        true
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// The control and Replay tasks wait in `accept()` until FFmpeg connects; dropping a JoinHandle
/// only detaches it, so every early return would leave a loopback listener behind.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn truncate(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[allow(clippy::too_many_arguments)]
async fn run(
    settings: Arc<Settings>,
    job: Arc<Job>,
    config: StreamConfig,
    encoder: Encoder,
    choice: watch::Receiver<Sound>,
    (mut bitrate, keyframes): (watch::Receiver<u32>, watch::Receiver<u64>),
    status: mpsc::UnboundedSender<Status>,
    mut stop: watch::Receiver<bool>,
) {
    let mut policy = RestartPolicy::default();
    loop {
        let ended = once(&settings, &job, &config, &encoder, &choice, (&mut bitrate, &keyframes), &status, &mut stop).await.unwrap_or_else(|e| Ended::Failed(e.to_string()));
        // Each one: a retry that works leaves nothing on the Card or the Host page.
        if let Ended::Failed(tail) = &ended {
            eprintln!("{FFMPEG_FAILED}: {}", for_log(tail));
        }
        match policy.on_end(&ended, Instant::now()) {
            Action::Stop => {
                let _ = status.send(match ended {
                    Ended::Requested => Status::Stopped,
                    Ended::WindowClosed => Status::Error(CAPTURE_GONE.into()),
                    Ended::Failed(tail) => Status::Error(truncate(&format!("{FFMPEG_FAILED}: {tail}"), 1500)),
                });
                return;
            }
            Action::Restart(wait) => {
                let _ = status.send(Status::Restarting);
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = stop.changed() => {}
                }
                if *stop.borrow() {
                    let _ = status.send(Status::Stopped);
                    return;
                }
            }
        }
    }
}

/// How long a run waits for its monitor before it opens FFmpeg: a driver reset or a wake takes every
/// monitor off the list for a moment, which isn't the monitor gone. One that goes while FFmpeg captures
/// it isn't waited for: the capture closes, FFmpeg exits 0 and the Stream ends (`Ended::WindowClosed`).
const MONITOR_WAIT: Duration = Duration::from_secs(8);

/// What gfxcapture captures now, looked up for every run: a retry after a monitor went must not air
/// the one that took its number. Without it for `limit` the source is gone, as a closed window.
async fn find_source(look: impl Fn() -> Option<Source>, limit: Duration, stop: &mut watch::Receiver<bool>) -> Result<Source, Ended> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(source) = look() {
            return Ok(source);
        }
        if Instant::now() >= deadline {
            return Err(Ended::WindowClosed);
        }
        tokio::select! {
            _ = tokio::time::sleep(limit / 16) => {}
            _ = stop.changed() => return Err(Ended::Requested),
        }
    }
}

/// One FFmpeg run, from spawn to exit.
#[allow(clippy::too_many_arguments)]
async fn once(
    s: &Settings,
    job: &Job,
    config: &StreamConfig,
    encoder: &Encoder,
    choice: &watch::Receiver<Sound>,
    (bitrate, keyframes): (&mut watch::Receiver<u32>, &watch::Receiver<u64>),
    status: &mpsc::UnboundedSender<Status>,
    stop: &mut watch::Receiver<bool>,
) -> std::io::Result<Ended> {
    if *stop.borrow() {
        return Ok(Ended::Requested);
    }
    let source = match find_source(|| crate::inventory::capture_source(&config.source), MONITOR_WAIT, stop).await {
        Ok(source) => source,
        Err(ended) => return Ok(ended),
    };
    let source_size = crate::inventory::source_size(&config.source);
    // The latest bitrate: a retry starts with what the channel last set, or was about to.
    let kbps = *bitrate.borrow_and_update();
    let config = &StreamConfig { source, bitrate_kbps: kbps, ..config.clone() };
    let control = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    // The media hub's ports on loopback (issue #76); Replay only (issue #49) sends the Stream nowhere.
    let stream = s.stream.map(|Publish { video, audio }| args::Rtp { video, audio });
    // The Replay buffer's pipe: a loopback socket, as `-control` (the channel RB1 left open for Windows).
    let replay = match &s.replay {
        Some(output) => Some((tokio::net::TcpListener::bind("127.0.0.1:0").await?, output)),
        None => None,
    };
    let replay_port = match &replay {
        Some((listener, _)) => Some(listener.local_addr()?.port()),
        None => None,
    };
    let target = args::Target { stream, control: control.local_addr()?.port(), replay: replay_port };
    // The stream's zero (spec 5.1): one per FFmpeg run, before the spawn.
    let t0 = crate::audio::timeline::T0::now();
    let chain = crate::encoders::chain(&encoder.encoder);
    let process::Running { mut child, mut stdin, mut progress, tail } =
        process::spawn(&s.ffmpeg, &args::args(config, encoder, &target, t0.wall_us, chain, source_size), job, &encoder.encoder)?;
    let mut zero_copy = chain.direct.then(|| ZeroCopy::new(&encoder.encoder));
    // Only the keyframes asked for from here on: those of an earlier run are no news to this one.
    let mut asked = keyframes.clone();
    asked.mark_unchanged();
    let _control = AbortOnDrop(tokio::spawn(control::serve(control, bitrate.clone(), asked, status.clone(), control::WAIT)));
    // Each FFmpeg run is a stretch, this retry too. FFmpeg gone, the pipe ends and so does the task.
    // The parameter sets: NVENC with the global header leaves them out of the RTP keyframes, the Replay's
    // Matroska header has them (issue #76). A run starts with none, so a retry's stale ones go.
    let _ = status.send(Status::ParameterSets(Vec::new()));
    let codec = encoder.codec;
    let sets = status.clone();
    let _replay = replay.map(|(listener, output)| {
        let feed = output.buffer.start_stretch(output.source.clone());
        AbortOnDrop(tokio::spawn(async move {
            if let Ok((pipe, _)) = listener.accept().await {
                let found = |header: &[u8]| {
                    let _ = sets.send(Status::ParameterSets(crate::media::parameter_sets_in(codec, header)));
                };
                crate::replay::read_into(pipe, feed, found).await;
            }
        }))
    });
    let _ = status.send(Status::Bitrate(kbps));

    // The GPU encoder's load and what else uses it (live-diagnostics spec 3.4).
    // The CPU's encoder never touches the GPU's: its number would only describe other programs.
    let gpu = if encoder.cpu { None } else { child.id().map(crate::gpu_use::GpuUse::start) };

    // FFmpeg opens its inputs (and only then starts gfxcapture) once audio arrives on stdin; the
    // mixer's blocks run from t0, so the ones due before it started go out at once. The WAV header
    // goes first, now: it fits the pipe, and FFmpeg parses it while the engine starts.
    // A failed write is the writer's case below: FFmpeg is gone, `child.wait()` says how.
    let _ = stdin.write_all(&crate::audio::mixer::wav_header()).await;
    let (audio_out, mut audio_in) = mpsc::channel::<Vec<u8>>(50);
    // Reading the process tree takes a while: off the async workers. tokio's error quotes a panic's
    // message, which the log must not have.
    let (choice, loopback) = (choice.clone(), s.process_loopback);
    let (audio, mut audio_warnings) = tokio::task::spawn_blocking(move || engine::start(choice, loopback, audio_out, t0))
        .await
        .map_err(|_| std::io::Error::other("the audio engine panicked"))?;
    let mut audio = Some(audio);
    let writer = tokio::spawn(async move {
        while let Some(block) = audio_in.recv().await {
            if stdin.write_all(&block).await.is_err() {
                break;
            }
        }
        // stdin drops here: FFmpeg sees the end of the audio and finishes cleanly.
    });
    let cpu = encoder.cpu; // chosen, or the only side approved: the warning is the same
    let warnings = |audio: &[String], struggling: Option<Bottleneck>| policy::warnings(audio, cpu, struggling);
    let _ = status.send(Status::Warnings(warnings(&audio_warnings.borrow_and_update(), None)));

    let mut upload = UploadWatch::default();
    let mut meter = StatsMeter::default();
    let (mut streaming, mut requested) = (false, false);
    // What holds the stream back while UploadWatch sees it struggle (live-diagnostics spec 3.3).
    let mut struggling: Option<Bottleneck> = None;
    let mut send_wait: Option<f64> = None;
    let exit = loop {
        tokio::select! {
            r = child.wait() => break Some(r?),
            _ = ZeroCopy::stalled(&mut zero_copy) => break kill(&mut child).await,
            Some(p) = progress.recv() => {
                if let Some(run) = &mut zero_copy {
                    run.progress(p.frame);
                }
                if !streaming && p.frame > 0 {
                    streaming = true;
                    let _ = status.send(Status::Streaming(encoder.codec));
                    let step = crate::audio::timeline::wall_step(&t0, crate::audio::timeline::wall_now_us(), Instant::now());
                    if step.abs() > 5_000 {
                        eprintln!("timeline: the wall clock moved {} ms before the first frame; the video is off by that much until a restart", step / 1000);
                    }
                    // FFmpeg's D3D context surely exists once a frame went out (R9).
                    match crate::priority::gpu(&child) {
                        Ok(class) => eprintln!("priority: GPU class {class}"),
                        Err(e) => eprintln!("priority: the GPU class was refused ({e})"),
                    }
                }
                if let Some(mut st) = meter.update(Instant::now(), &p) {
                    send_wait = st.send_wait;
                    if let Some(u) = gpu.as_ref().and_then(|g| g.latest()) {
                        st.encoder_use = Some(u.total);
                        st.encoder_others = Some(u.others);
                    }
                    let _ = status.send(Status::Stats { encoder: encoder.encoder.clone(), stats: st });
                }
                let now = upload.update(Instant::now(), &p, config.fps).then(|| policy::bottleneck(send_wait));
                if now != struggling {
                    struggling = now;
                    let _ = status.send(Status::Warnings(warnings(&audio_warnings.borrow(), struggling)));
                }
            }
            Ok(()) = audio_warnings.changed() => {
                let _ = status.send(Status::Warnings(warnings(&audio_warnings.borrow_and_update(), struggling)));
            }
            _ = stop.changed() => {
                requested = true;
                audio.take();
                // Closing stdin does not end FFmpeg while gfxcapture keeps feeding video, so it is
                // killed; the hub's ingest then goes quiet at once.
                break kill(&mut child).await;
            }
        }
    };
    drop(audio);
    writer.abort();
    let tail = tail.lock().unwrap().text();
    let ended = classify(exit.and_then(|e| e.code()), requested, &tail);
    Ok(match &zero_copy {
        Some(run) => run.ended(ended),
        None => ended,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_monitor_missing_for_a_moment_is_waited_for_and_a_stop_ends_the_wait() {
        let limit = Duration::from_millis(320);
        let (stop, mut stopped) = watch::channel(false);
        let looks = std::cell::Cell::new(0);
        let back_on_the_third = || {
            looks.set(looks.get() + 1);
            (looks.get() == 3).then_some(Source::Monitor { index: 1 })
        };
        assert_eq!(find_source(back_on_the_third, limit, &mut stopped).await, Ok(Source::Monitor { index: 1 }), "a driver reset");
        assert_eq!(find_source(|| None, limit, &mut stopped).await, Err(Ended::WindowClosed), "unplugged");
        stop.send(true).unwrap();
        let asked = Instant::now();
        assert_eq!(find_source(|| None, Duration::from_secs(60), &mut stopped).await, Err(Ended::Requested));
        assert!(asked.elapsed() < Duration::from_secs(1));
    }
}
