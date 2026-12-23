//! A still of the source for the Host page (spec 2026-10-09-host-thumbnail);
//! `server/public/thumbnail.js` decides what the page shows of it.
use crate::protocol::{Outgoing, Source};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::sync::Arc;

/// One capture of `source`, with the time it arrived; no JPEG when the window is minimized.
#[derive(Debug, Clone, PartialEq)]
pub struct Still {
    pub source: Source,
    pub jpeg: Option<Arc<Vec<u8>>>,
    pub at: u64,
}

/// What the server takes in a `thumbnail` (docs/protocol/LIMITS.md): 256 KiB of base64.
const MAX_BASE64: usize = 262_144;

/// The host page's `thumbnail` for a still, until the page goes (spec 3.1); none when its base64
/// is over what the server takes.
pub fn to_page(still: &Still) -> Option<Outgoing> {
    let Some(jpeg) = &still.jpeg else {
        return Some(Outgoing::Thumbnail { source: still.source.clone(), jpeg: None, minimized: Some(true) });
    };
    let text = STANDARD.encode(jpeg.as_slice());
    (text.len() <= MAX_BASE64).then(|| Outgoing::Thumbnail { source: still.source.clone(), jpeg: Some(text), minimized: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_becomes_the_pages_thumbnail_and_an_oversize_one_none() {
        let source = Source::Monitor { index: 0 };
        let still = |jpeg: Option<Vec<u8>>| Still { source: source.clone(), jpeg: jpeg.map(Arc::new), at: 0 };
        assert_eq!(to_page(&still(Some(vec![0xFF, 0xD8, 0xFF, 0xD9]))), Some(Outgoing::Thumbnail { source: source.clone(), jpeg: Some("/9j/2Q==".into()), minimized: None }));
        // 196 608 bytes are exactly 262 144 base64 characters, the server's limit.
        assert!(to_page(&still(Some(vec![0; 196_608]))).is_some());
        assert!(to_page(&still(Some(vec![0; 196_609]))).is_none());
        assert_eq!(to_page(&still(None)), Some(Outgoing::Thumbnail { source, jpeg: None, minimized: Some(true) }), "thumbnail-minimized.json's shape");
    }}
