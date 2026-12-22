//! Keyframe requests, coalesced. A Viewer joining, a PLI and a FIR each want a keyframe, and all the
//! Viewers share one encoder: a keyframe asked for one reaches every Viewer and costs a burst of
//! bitrate. So at most one is asked per `MIN_INTERVAL`, and the ones that come sooner become one,
//! asked when the interval is over. `Asks` keeps one Viewer from taking all of those for itself.
use std::time::{Duration, Instant};

pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// The longest wait between two keyframes one Viewer's requests get (`Asks`).
const MAX_WAIT: Duration = Duration::from_secs(8);
/// A Viewer that got none for this long starts over from `MIN_INTERVAL`.
const CALM: Duration = Duration::from_secs(16);

/// One Viewer's PLIs and FIRs: the first is passed on at once, and each one passed on doubles how long
/// the next waits, up to `MAX_WAIT`. A lost keyframe is soon asked for again, but a Viewer that asks
/// without pause (its network loses every one, or it means to) doesn't impose one a second on
/// everybody. The requests in between are dropped, not kept: a browser with no picture asks again, and
/// the stream has keyframes of its own (`advanced.keyframeSec`). A Viewer's first keyframe isn't asked
/// for here (`Peer::look`).
#[derive(Debug, Default)]
pub struct Asks {
    /// When the last one was passed on, and how long the next waits from then.
    last: Option<(Instant, Duration)>,
}

impl Asks {
    /// Whether a request at `now` is passed on to `Keyframes`.
    pub fn allow(&mut self, now: Instant) -> bool {
        let wait = match self.last {
            Some((at, wait)) if now < at + wait => return false,
            Some((at, wait)) if now < at + CALM => (wait * 2).min(MAX_WAIT),
            _ => MIN_INTERVAL,
        };
        self.last = Some((now, wait));
        true
    }
}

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

    /// The seconds, from `t0`, at which a Viewer asking every 100 ms for `secs` has a request passed on.
    fn passed(asks: &mut Asks, t0: Instant, secs: u64) -> Vec<f64> {
        (0..secs * 10).map(|n| Duration::from_millis(n * 100)).filter(|at| asks.allow(t0 + *at)).map(|at| at.as_secs_f64()).collect()
    }

    #[test]
    fn a_viewer_asking_without_pause_gets_fewer_and_fewer() {
        assert_eq!(passed(&mut Asks::default(), Instant::now(), 40), [0.0, 1.0, 3.0, 7.0, 15.0, 23.0, 31.0, 39.0]);
    }

    #[test]
    fn a_viewer_that_was_calm_starts_over_and_one_viewer_s_wait_isn_t_another_s() {
        let t0 = Instant::now();
        let mut asks = Asks::default();
        passed(&mut asks, t0, 10);
        assert!(!asks.allow(t0 + Duration::from_secs(14)), "its next is at 15 s");
        assert!(Asks::default().allow(t0 + Duration::from_secs(14)), "another Viewer's first goes at once");
        // Its last was passed on at 7 s.
        let calm = t0 + Duration::from_secs(7) + CALM;
        assert_eq!(passed(&mut asks, calm, 5), [0.0, 1.0, 3.0]);
    }
}
