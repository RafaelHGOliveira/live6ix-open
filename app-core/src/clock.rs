//! One monotonic millisecond clock for the session's events and the window's checks: the stats,
//! still and presence freshness rules compare times taken on both sides.
use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();

/// Milliseconds since the first call in this process.
pub fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
