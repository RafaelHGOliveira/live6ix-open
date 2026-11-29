//! The transmitter's OS-free part: the restart and stats policy, and what the session loop gives a
//! transmitter and hears back from it (shared-core spec 4). Capture, FFmpeg and audio stay in each
//! app's `transmitter`.
pub mod policy;

use crate::protocol::{Codec, StreamConfig, Transport};
use crate::replay::{ClipSource, Replay};
use std::path::PathBuf;
use tokio_rustls::rustls::pki_types::CertificateDer;

pub const UPLOAD_WARNING: &str = "Upload can't keep up: frames are being dropped. Lower the bitrate.";
pub const CPU_WARNING: &str = "Encoding on the CPU (libx264): expect high CPU use.";
/// A struggling stream while the relay is not waiting on the network (live-diagnostics spec 3.3).
pub const ENCODER_WARNING: &str = "Encoder can't keep up: frames are being dropped. Lower the FPS or the resolution, or close what is using the GPU.";

pub struct Settings {
    pub ffmpeg: PathBuf,
    pub rtsps_host: String,
    pub rtsps_port: u16,
    /// Where the Stream goes, as the session resolved it (`Outputs::of`); None: Replay only, no
    /// relay and no connection to the VPS. The single source: a transmitter never reads `transmit`
    /// or `transport` from its config again.
    pub stream: Option<Publish>,
    pub pinned: CertificateDer<'static>,
    pub id: String,
    pub token: String,
    /// From the inventory; always true on the Mac.
    pub process_loopback: bool,
    /// Replay on at Start: each FFmpeg run feeds a new stretch of this buffer. None: today's chain.
    pub replay: Option<ReplayOutput>,
}

/// Where a Stream's FFmpeg publishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Publish {
    /// Server mode: the TLS relay on loopback, to the VPS.
    Relay,
    /// Direct mode: the local MediaMTX's RTSP port; no TLS relay runs.
    Direct { rtsp: u16 },
}

/// What one Start's FFmpeg feeds (issue #49): the Stream through a Transport, the Replay buffer,
/// or both. Resolved once from the config; the session builds `Settings` from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outputs {
    /// None: Replay only, nothing leaves the PC.
    pub stream: Option<Transport>,
    pub replay: bool,
}

impl Outputs {
    /// Both off has no outputs at all: the session refuses that Start before it gets here.
    pub fn of(config: &StreamConfig) -> Outputs {
        Outputs { stream: config.transmit.then_some(config.transport), replay: config.replay }
    }
}

pub struct ReplayOutput {
    pub buffer: Replay,
    pub source: ClipSource,
}

/// `Status::Error`'s text when the captured window or monitor went away (`Ended::WindowClosed`):
/// for a game source the session takes it as the cue to follow the game's next window (`app.rs`).
pub const CAPTURE_GONE: &str = "The captured window or monitor is gone. Pick another source.";

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Streaming(Codec),
    Restarting,
    Stopped,
    Error(String),
    Warnings(Vec<String>),
    /// The encoder on air and `StatsMeter`'s snapshot; sent to the page as `stats`, never a `state`.
    Stats { encoder: String, stats: policy::Stats },
    /// A `set_bitrate` went on the air: FFmpeg's encoder took this bitrate (live-bitrate spec 5.1).
    Bitrate(u32),
    /// A `set_bitrate` didn't (no answer in 5 s, or FFmpeg's `error`): the session Restarts and
    /// keeps this encoder off the "reconfigures" set until it ends.
    BitrateFailed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_follow_transmit_replay_and_the_transport() {
        use Transport::{Direct, Server};
        // (transmit, replay, transport) -> (stream, replay)
        let table = [
            (true, false, Server, Some(Server), false),
            (true, false, Direct, Some(Direct), false),
            (true, true, Server, Some(Server), true),
            (true, true, Direct, Some(Direct), true),
            // Replay only: no Stream, whatever the transport says (no relay, no MediaMTX).
            (false, true, Server, None, true),
            (false, true, Direct, None, true),
            // Both off: nothing; Start refuses it first.
            (false, false, Server, None, false),
            (false, false, Direct, None, false),
        ];
        for (transmit, replay, transport, stream, buffer) in table {
            let config = StreamConfig { transmit, replay, transport, ..crate::config::default_config(&[Codec::H264], &[]) };
            assert_eq!(Outputs::of(&config), Outputs { stream, replay: buffer }, "transmit={transmit} replay={replay} {transport:?}");
        }
    }
}
