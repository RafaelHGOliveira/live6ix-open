//! A run that hands AMF its frames straight from the GPU (issue #123), watched for what its probe, 5
//! frames at 720p, can't tell. FFmpeg's AMF encoder waits without a limit for the texture it holds
//! (`amfenc.c`, `hwsurfaces_in_queue`), so a driver that stops answering freezes the live with FFmpeg
//! still there. Whatever goes wrong, the next run goes through memory.
use super::policy::Ended;
use crate::encoders::drop_direct;
use std::time::Duration;
use tokio::time::Instant;

/// No new frame for this long is a stall: gfxcapture repeats the last one of a still picture.
const STALL: Duration = Duration::from_secs(10);
/// The first frame waits for FFmpeg and the sound too.
const FIRST: Duration = Duration::from_secs(25);

pub struct ZeroCopy {
    encoder: String,
    frame: u64,
    deadline: Instant,
    stalled: bool,
}

impl ZeroCopy {
    pub fn new(encoder: &str) -> ZeroCopy {
        ZeroCopy { encoder: encoder.into(), frame: 0, deadline: Instant::now() + FIRST, stalled: false }
    }

    /// FFmpeg's frame count, at each of its reports.
    pub fn progress(&mut self, frame: u64) {
        if frame > self.frame {
            self.frame = frame;
            self.deadline = Instant::now() + STALL;
        }
    }

    /// Resolves once the frames stopped: FFmpeg is then killed. Never, for a run through memory.
    pub async fn stalled(run: &mut Option<ZeroCopy>) {
        match run {
            Some(run) => {
                tokio::time::sleep_until(run.deadline).await;
                run.stalled = true;
            }
            None => std::future::pending().await,
        }
    }

    /// Why the run ended, given what `policy::classify` says of it.
    pub fn ended(&self, ended: Ended) -> Ended {
        let ended = match ended {
            Ended::Requested => return ended,
            _ if self.stalled => Ended::Failed("the encoder stopped giving frames".into()),
            other => other,
        };
        if matches!(ended, Ended::Failed(_)) {
            eprintln!("encoders: {} failed straight from the GPU; through memory from here on", self.encoder);
            drop_direct(&self.encoder);
        }
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::{Chain, DIRECT_TESTS, chain, set_direct};

    const LONG: Duration = Duration::from_secs(3600);

    #[tokio::test(start_paused = true)]
    async fn only_frames_that_stop_are_a_stall() {
        let mut run = Some(ZeroCopy::new("av1_amf"));
        let started = Instant::now();
        assert!(tokio::time::timeout(FIRST - Duration::from_secs(1), ZeroCopy::stalled(&mut run)).await.is_err(), "a slow start");
        for frame in 1..=100 {
            run.as_mut().unwrap().progress(frame);
            assert!(tokio::time::timeout(Duration::from_secs(5), ZeroCopy::stalled(&mut run)).await.is_err(), "frame {frame} came");
        }
        assert!(started.elapsed() > STALL * 10);
        // Reports go on coming with the same count.
        run.as_mut().unwrap().progress(100);
        let stopped = Instant::now();
        assert!(tokio::time::timeout(LONG, ZeroCopy::stalled(&mut run)).await.is_ok());
        assert!(stopped.elapsed() <= STALL);
        assert!(tokio::time::timeout(LONG, ZeroCopy::stalled(&mut None)).await.is_err(), "a run through memory is left alone");
    }

    #[tokio::test(start_paused = true)]
    async fn an_end_that_may_be_the_encoder_s_sends_the_next_run_through_memory() {
        let _alone = DIRECT_TESTS.lock().await;
        let after = |run: &Option<ZeroCopy>, ended: Ended| {
            set_direct(vec!["av1_amf".into()]);
            let ended = run.as_ref().unwrap().ended(ended);
            let direct = chain("av1_amf") == Chain::DIRECT;
            set_direct(Vec::new());
            (ended, direct)
        };
        let mut run = Some(ZeroCopy::new("av1_amf"));
        assert_eq!(after(&run, Ended::Failed("x".into())), (Ended::Failed("x".into()), false));
        assert_eq!(after(&run, Ended::WindowClosed), (Ended::WindowClosed, true));
        assert_eq!(after(&run, Ended::Requested), (Ended::Requested, true));
        ZeroCopy::stalled(&mut run).await;
        let stall = Ended::Failed("the encoder stopped giving frames".into());
        assert_eq!(after(&run, Ended::Failed("FFmpeg exited with None".into())), (stall, false));
        assert_eq!(after(&run, Ended::Requested), (Ended::Requested, true), "a Stop is a Stop");
    }
}
