//! Transmitter (spec 3.1, 5): relay (Server mode) + FFmpeg + audio, supervised and restarted.
pub mod args;
pub mod control;
pub use screen_share_core::transmitter::{CAPTURE_GONE, Publish, Settings, Status, policy};
pub mod process;

use crate::audio::engine;
use crate::job::Job;
use crate::on_air::Sound;
use crate::protocol::{Encoder, StreamConfig};
use crate::tls_relay::{self, RelayError, Side};
use policy::{Action, Bottleneck, Ended, RestartPolicy, StatsMeter, UploadWatch, classify};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};

pub struct Transmitter {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    audio: watch::Sender<Sound>,
    /// The bitrate FFmpeg should have: the control channel sends each change, a retry starts with it.
    bitrate: watch::Sender<u32>,
    reconfigures: bool,
}

impl Transmitter {
    pub fn start(settings: Arc<Settings>, job: Arc<Job>, config: StreamConfig, sound: Sound, encoder: Encoder, status: mpsc::UnboundedSender<Status>) -> Transmitter {
        let (stop, stopped) = watch::channel(false);
        let (audio, choice) = watch::channel(sound);
        let (bitrate, kbps) = watch::channel(config.bitrate_kbps);
        let reconfigures = encoder.reconfigures; // the inventory's, from `encoders::reconfigures`
        let task = tokio::spawn(run(settings, job, config, encoder, choice, kbps, status, stopped));
        Transmitter { stop, task, audio, bitrate, reconfigures }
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

/// The relay task waits in `accept()` until FFmpeg connects; dropping a JoinHandle only detaches
/// it, so every early return would leave a loopback listener behind.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The relay's result once it ends; never, without a relay (Direct mode).
async fn relay_end(relay: &mut Option<AbortOnDrop<Result<Side, RelayError>>>) -> Result<Side, RelayError> {
    match relay {
        Some(r) => (&mut r.0).await.unwrap_or_else(|e| Err(RelayError::Network(std::io::Error::other(e)))),
        None => std::future::pending().await,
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
    mut bitrate: watch::Receiver<u32>,
    status: mpsc::UnboundedSender<Status>,
    mut stop: watch::Receiver<bool>,
) {
    let mut policy = RestartPolicy::default();
    loop {
        let started = Instant::now();
        let ended = once(&settings, &job, &config, &encoder, &choice, &mut bitrate, &status, &mut stop).await.unwrap_or_else(|e| Ended::Failed(e.to_string()));
        match policy.on_end(&ended, started.elapsed(), Instant::now()) {
            Action::Stop => {
                let _ = status.send(match ended {
                    Ended::Requested => Status::Stopped,
                    Ended::WindowClosed => Status::Error(CAPTURE_GONE.into()),
                    Ended::CertificateMismatch => Status::Error("VPS presented a different certificate than expected; update the app".into()),
                    Ended::NetworkDown => Status::Error("Network down.".into()),
                    Ended::Failed(tail) => Status::Error(truncate(&format!("FFmpeg failed: {tail}"), 1500)),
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

/// One FFmpeg run, from relay to exit.
#[allow(clippy::too_many_arguments)]
async fn once(
    s: &Settings,
    job: &Job,
    config: &StreamConfig,
    encoder: &Encoder,
    choice: &watch::Receiver<Sound>,
    bitrate: &mut watch::Receiver<u32>,
    status: &mpsc::UnboundedSender<Status>,
    stop: &mut watch::Receiver<bool>,
) -> std::io::Result<Ended> {
    if *stop.borrow() {
        return Ok(Ended::Requested);
    }
    // The latest bitrate: a retry starts with what the channel last set, or was about to.
    let kbps = *bitrate.borrow_and_update();
    let config = &StreamConfig { bitrate_kbps: kbps, ..config.clone() };
    let control = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    // Direct mode publishes to the local MediaMTX on loopback: no relay (spec 2026-10-08-direct-mode 3.1).
    // Replay only (issue #49) publishes nowhere: no relay, no connection to the VPS.
    let (stream, mut relay, relay_meter) = match s.stream {
        Some(Publish::Direct { rtsp }) => (Some(rtsp), None, None),
        None => (None, None, None),
        Some(Publish::Relay) => {
            let meter = Arc::new(tls_relay::RelayMeter::default());
            let (port, relay) = tls_relay::start_metered(s.rtsps_host.clone(), s.rtsps_port, s.pinned.clone(), tls_relay::Timeouts::default(), meter.clone()).await?;
            (Some(port), Some(AbortOnDrop(relay)), Some(meter))
        }
    };
    // The Replay buffer's pipe: a loopback socket, as `-control` (the channel RB1 left open for Windows).
    let replay = match &s.replay {
        Some(output) => Some((tokio::net::TcpListener::bind("127.0.0.1:0").await?, output)),
        None => None,
    };
    let replay_port = match &replay {
        Some((listener, _)) => Some(listener.local_addr()?.port()),
        None => None,
    };
    let target = args::Target { stream, id: s.id.clone(), token: s.token.clone(), control: control.local_addr()?.port(), replay: replay_port };
    let source_size = crate::inventory::source_size(&config.source);
    // The stream's zero (spec 5.1): one per FFmpeg run, before the spawn.
    let t0 = crate::audio::timeline::T0::now();
    let latency = crate::encoders::latency_flags(&encoder.encoder);
    let process::Running { mut child, mut stdin, mut progress, tail } =
        process::spawn(&s.ffmpeg, &args::args(config, encoder, &target, t0.wall_us, latency, source_size), job, &encoder.encoder)?;
    let _control = AbortOnDrop(tokio::spawn(control::serve(control, bitrate.clone(), status.clone(), control::WAIT)));
    // Each FFmpeg run is a stretch, this retry too. FFmpeg gone, the pipe ends and so does the task.
    let _replay = replay.map(|(listener, output)| {
        let feed = output.buffer.start_stretch(output.source.clone());
        AbortOnDrop(tokio::spawn(async move {
            if let Ok((pipe, _)) = listener.accept().await {
                crate::replay::read_into(pipe, feed).await;
            }
        }))
    });
    let _ = status.send(Status::Bitrate(kbps));

    // The GPU encoder's load and what else uses it (live-diagnostics spec 3.4).
    // libx264 never touches the GPU encoder: its number would only describe other programs.
    let gpu = if encoder.encoder == "libx264" { None } else { child.id().map(crate::gpu_use::GpuUse::start) };

    // FFmpeg opens its inputs (and only then starts gfxcapture) once audio arrives on stdin; the
    // mixer's blocks run from t0, so the ones due before it started go out at once. The WAV header
    // goes first, now: it fits the pipe, and FFmpeg parses it while the engine starts.
    // A failed write is the writer's case below: FFmpeg is gone, `child.wait()` says how.
    let _ = stdin.write_all(&crate::audio::mixer::wav_header()).await;
    let (audio_out, mut audio_in) = mpsc::channel::<Vec<u8>>(50);
    // Reading the process tree takes a while: off the async workers.
    let (choice, loopback) = (choice.clone(), s.process_loopback);
    let (audio, mut audio_warnings) = tokio::task::spawn_blocking(move || engine::start(choice, loopback, audio_out, t0))
        .await
        .map_err(std::io::Error::other)?;
    let mut audio = Some(audio);
    let writer = tokio::spawn(async move {
        while let Some(block) = audio_in.recv().await {
            if stdin.write_all(&block).await.is_err() {
                break;
            }
        }
        // stdin drops here: FFmpeg sees the end of the audio and finishes cleanly.
    });
    let cpu = encoder.encoder == "libx264";
    let warnings = |audio: &[String], struggling: Option<Bottleneck>| policy::warnings(audio, cpu, struggling);
    let _ = status.send(Status::Warnings(warnings(&audio_warnings.borrow_and_update(), None)));

    let mut upload = UploadWatch::default();
    let mut meter = StatsMeter::default();
    let (mut streaming, mut requested) = (false, false);
    // What holds the stream back while UploadWatch sees it struggle (live-diagnostics spec 3.3).
    let mut struggling: Option<Bottleneck> = None;
    let mut send_wait: Option<f64> = None;
    let mut relay_result: Option<Result<Side, RelayError>> = None;
    let exit = loop {
        tokio::select! {
            r = child.wait() => break r?,
            Some(p) = progress.recv() => {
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
                if let Some(mut st) = meter.update(Instant::now(), &p, relay_meter.as_ref().map(|m| m.sample())) {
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
            r = relay_end(&mut relay), if relay_result.is_none() => {
                // The VPS side ended: FFmpeg's side is already closed and it exits by itself.
                relay_result = Some(r);
            }
            _ = stop.changed() => {
                requested = true;
                audio.take();
                // Closing stdin does not end FFmpeg while gfxcapture keeps feeding video, so it is
                // killed; the relay then closes and MediaMTX drops the publisher at once.
                child.kill().await?;
                break child.wait().await?;
            }
        }
    };
    if relay_result.is_none()
        && let Some(r) = relay.as_mut()
        && let Ok(r) = tokio::time::timeout(Duration::from_secs(1), &mut r.0).await
    {
        relay_result = Some(r.unwrap_or_else(|e| Err(RelayError::Network(std::io::Error::other(e)))));
    }
    drop(audio);
    writer.abort();
    // The error tail reaches the host page: never with the publish token in it.
    let tail = tail.lock().unwrap().text().replace(&s.token, "***");
    Ok(classify(exit.code(), requested, &tail, relay_result.as_ref()))
}
