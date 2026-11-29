//! The host window's still of the source (spec 2026-10-10-app-host-window 5.4; was
//! server/public/thumbnail.js). Local now: it shows on and off air.
use crate::protocol::{Outgoing, Source};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::sync::Arc;

/// Three missed images (the capture runs at 1 fps).
pub const THUMB_FRESH_MS: u64 = 3000;

/// One capture of `source`, with the time it arrived; no JPEG when the window is minimized.
#[derive(Debug, Clone, PartialEq)]
pub struct Still {
    pub source: Source,
    pub jpeg: Option<Arc<Vec<u8>>>,
    pub at: u64,
}

/// What the preview box shows.
#[derive(Debug, Clone, PartialEq)]
pub enum StillView {
    Jpeg(Arc<Vec<u8>>),
    Minimized,
}

/// A fresh still of the source the window shows; None leaves the box empty.
pub fn still_view(still: Option<&Still>, source: Option<&Source>, now: u64) -> Option<StillView> {
    let s = still?;
    if now.saturating_sub(s.at) >= THUMB_FRESH_MS || Some(&s.source) != source {
        return None;
    }
    Some(match &s.jpeg {
        Some(jpeg) => StillView::Jpeg(jpeg.clone()),
        None => StillView::Minimized,
    })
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

    fn monitor() -> Source {
        Source::Monitor { index: 0 }
    }
    fn window() -> Source {
        Source::Window { id: "0x000A12F4".into() }
    }
    fn image(source: Source) -> Still {
        Still { source, jpeg: Some(Arc::new(vec![0xFF, 0xD8])), at: 1000 }
    }

    #[test]
    fn sources_match_by_type_and_index_or_id() {
        assert_eq!(monitor(), Source::Monitor { index: 0 });
        assert_ne!(monitor(), Source::Monitor { index: 1 });
        assert_ne!(window(), Source::Window { id: "0x000A12F5".into() });
        assert_ne!(monitor(), window());
    }

    #[test]
    fn a_fresh_still_of_the_shown_source_shows_whatever_the_state() {
        let jpeg = Arc::new(vec![0xFF, 0xD8]);
        assert_eq!(still_view(Some(&image(monitor())), Some(&monitor()), 1000), Some(StillView::Jpeg(jpeg.clone())));
        assert_eq!(still_view(Some(&image(monitor())), Some(&monitor()), 1000 + THUMB_FRESH_MS - 1), Some(StillView::Jpeg(jpeg)));
        assert_eq!(still_view(Some(&image(monitor())), Some(&monitor()), 1000 + THUMB_FRESH_MS), None, "three images missed");
    }

    #[test]
    fn never_another_source_and_nothing_without_a_still_or_a_source() {
        assert_eq!(still_view(Some(&image(monitor())), Some(&window()), 1000), None, "the previous source, still in flight");
        assert_eq!(still_view(None, Some(&monitor()), 1000), None);
        assert_eq!(still_view(Some(&image(monitor())), None, 1000), None, "no form yet");
    }

    #[test]
    fn a_still_becomes_the_pages_thumbnail_and_an_oversize_one_none() {
        let source = Source::Monitor { index: 0 };
        let still = |jpeg: Option<Vec<u8>>| Still { source: source.clone(), jpeg: jpeg.map(Arc::new), at: 0 };
        assert_eq!(to_page(&still(Some(vec![0xFF, 0xD8, 0xFF, 0xD9]))), Some(Outgoing::Thumbnail { source: source.clone(), jpeg: Some("/9j/2Q==".into()), minimized: None }));
        // 196 608 bytes are exactly 262 144 base64 characters, the server's limit.
        assert!(to_page(&still(Some(vec![0; 196_608]))).is_some());
        assert!(to_page(&still(Some(vec![0; 196_609]))).is_none());
        assert_eq!(to_page(&still(None)), Some(Outgoing::Thumbnail { source, jpeg: None, minimized: Some(true) }), "thumbnail-minimized.json's shape");
    }

    #[test]
    fn a_minimized_window_shows_the_note() {
        let minimized = Still { source: window(), jpeg: None, at: 1000 };
        assert_eq!(still_view(Some(&minimized), Some(&window()), 1500), Some(StillView::Minimized));
    }
}
