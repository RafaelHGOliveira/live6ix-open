//! The transmitter's OS-free part: the restart and stats policy, and what the session loop gives a
//! transmitter and hears back from it (shared-core spec 4). Capture, FFmpeg and audio stay in each
//! app's `transmitter`.
pub mod policy;

use crate::protocol::{Codec, StreamConfig};
use crate::replay::{ClipSource, Replay};
use std::path::PathBuf;

pub const UPLOAD_WARNING: &str = "Upload can't keep up: frames are being dropped. Lower the bitrate.";
pub const CPU_WARNING: &str = "Encoding on the CPU (libopenh264): expect high CPU use.";
/// A struggling stream while the upload is not waiting (live-diagnostics spec 3.3).
pub const ENCODER_WARNING: &str = "Encoder can't keep up: frames are being dropped. Lower the FPS or the resolution, or close what is using the GPU.";

pub struct Settings {
    pub ffmpeg: PathBuf,
    /// Where the Stream goes, as the session resolved it (`Outputs::of`); None: Replay only, nothing
    /// published. The single source: a transmitter never reads `transmit` from its config again.
    pub stream: Option<Publish>,
    /// From the inventory.
    pub process_loopback: bool,
    /// Replay on at Start: each FFmpeg run feeds a new stretch of this buffer. None: today's chain.
    pub replay: Option<ReplayOutput>,
}

/// Where a Stream's FFmpeg publishes: the media hub's two UDP ports on loopback (`media::Ingest`),
/// one for the RTP video and one for the RTP Opus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Publish {
    pub video: u16,
    pub audio: u16,
}

/// What one Start's FFmpeg feeds (issue #49): the Stream, the Replay buffer, or both. Resolved
/// once from the config; the session builds `Settings` from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outputs {
    /// False: Replay only, nothing leaves the PC.
    pub stream: bool,
    pub replay: bool,
}

impl Outputs {
    /// Both off has no outputs at all: the session refuses that Start before it gets here.
    pub fn of(config: &StreamConfig) -> Outputs {
        Outputs { stream: config.transmit, replay: config.replay }
    }
}

pub struct ReplayOutput {
    pub buffer: Replay,
    pub source: ClipSource,
}

/// `Status::Error`'s text when FFmpeg ends in an error, before ": <its last output lines>".
pub const FFMPEG_FAILED: &str = "FFmpeg failed";

/// `Status::Error`'s text when the captured window or monitor went away (`Ended::WindowClosed`).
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
    /// The parameter sets (SPS, PPS; VPS) of the run now starting, read from its Replay header, when its
    /// RTP keyframes don't carry them (`media::parameter_sets_in`); empty at the start of each run.
    ParameterSets(Vec<Vec<u8>>),
    /// A `set_bitrate` didn't (no answer in 5 s, or FFmpeg's `error`): the session Restarts and
    /// keeps this encoder off the "reconfigures" set until it ends.
    BitrateFailed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_follow_transmit_and_replay() {
        // (transmit, replay) -> (stream, replay)
        let table = [(true, false, true, false), (true, true, true, true), (false, true, false, true), (false, false, false, false)];
        for (transmit, replay, stream, buffer) in table {
            let config = StreamConfig { transmit, replay, ..crate::config::default_config(&[Codec::H264], &[]) };
            assert_eq!(Outputs::of(&config), Outputs { stream, replay: buffer }, "transmit={transmit} replay={replay}");
        }
    }
}
