//! Keyframe requests, coalesced. A Viewer joining, a PLI and a FIR each want a keyframe, and all the
//! Viewers share one encoder: a keyframe asked for one reaches every Viewer and costs a burst of
//! bitrate. So at most one is asked per `MIN_INTERVAL`, and the ones that come sooner become one,
//! asked when the interval is over.
use std::time::{Duration, Instant};

pub const MIN_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct Keyframes {
    /// When the last one was asked.
    last: Option<Instant>,
    /// A request came within the interval and waits for it to end.
    pending: bool,
}

impl Keyframes {
    /// A request at `now`: true when the keyframe is to be asked now; false when it waits for the
    /// end of the interval (`due`, `tick`).
    pub fn request(&mut self, now: Instant) -> bool {
        match self.last {
            Some(last) if now < last + MIN_INTERVAL => {
                self.pending = true;
                false
            }
            _ => {
                self.last = Some(now);
                self.pending = false;
                true
            }
        }
    }

    /// When a waiting request is to be asked; none when nothing waits.
    pub fn due(&self) -> Option<Instant> {
        self.pending.then(|| self.last.map_or_else(Instant::now, |last| last + MIN_INTERVAL))
    }

    /// True when a waiting request is to be asked at `now`.
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.due() {
            Some(due) if now >= due => {
                self.last = Some(now);
                self.pending = false;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_request_is_asked_at_once() {
        let mut k = Keyframes::default();
        assert!(k.request(Instant::now()));
        assert_eq!(k.due(), None);
    }

    #[test]
    fn requests_within_the_interval_become_one_asked_when_it_ends() {
        let t0 = Instant::now();
        let mut k = Keyframes::default();
        assert!(k.request(t0));
        // Five Viewers' PLIs in the next half second: nothing now, one at t0 + 1 s.
        for ms in [100, 200, 300, 400, 500] {
            assert!(!k.request(t0 + Duration::from_millis(ms)));
        }
        assert_eq!(k.due(), Some(t0 + MIN_INTERVAL));
        assert!(!k.tick(t0 + Duration::from_millis(999)));
        assert!(k.tick(t0 + MIN_INTERVAL));
        assert_eq!(k.due(), None, "asked once for all of them");
        assert!(!k.tick(t0 + Duration::from_secs(5)), "and not again");
    }

    #[test]
    fn a_request_after_the_interval_is_asked_at_once_and_starts_a_new_one() {
        let t0 = Instant::now();
        let mut k = Keyframes::default();
        assert!(k.request(t0));
        assert!(k.request(t0 + Duration::from_millis(1500)));
        assert!(!k.request(t0 + Duration::from_millis(2000)), "the interval runs from the last one asked");
        assert_eq!(k.due(), Some(t0 + Duration::from_millis(2500)));
    }

    #[test]
    fn a_waiting_request_is_asked_late_when_the_loop_wakes_late() {
        let t0 = Instant::now();
        let mut k = Keyframes::default();
        k.request(t0);
        k.request(t0 + Duration::from_millis(10));
        assert!(k.tick(t0 + Duration::from_secs(3)));
        assert!(!k.request(t0 + Duration::from_millis(3500)), "the interval restarts from when it was asked");
    }
}
