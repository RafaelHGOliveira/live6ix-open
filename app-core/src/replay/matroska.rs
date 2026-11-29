//! Walks the pipe's Matroska (`live=1`) block by block, in whatever chunks the pipe gives it. A
//! keyframe doesn't always open a Cluster and the stream's last block comes as a BlockGroup (RB1).
//! TimestampScale isn't read: FFmpeg always writes 1 ms.

const EBML_HEADER: u32 = 0x1A45DFA3;
const SEGMENT: u32 = 0x18538067;
const TRACKS: u32 = 0x1654AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_TYPE: u32 = 0x83;
const CLUSTER: u32 = 0x1F43B675;
const TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const REFERENCE_BLOCK: u32 = 0xFB;

const TRACK_TYPE_VIDEO: u64 = 1;
/// A frame is far below this; a bigger element means the bytes aren't what they should be.
const MAX_ELEMENT: u64 = 64 * 1024 * 1024;

pub(super) struct Block {
    pub cluster_ts: u64,
    pub relative: i16,
    #[cfg_attr(not(test), allow(dead_code))]
    pub track: u64,
    /// A video keyframe. Audio blocks carry the flag too, and don't count.
    pub key: bool,
    /// The whole SimpleBlock or BlockGroup element, as it came.
    pub bytes: Vec<u8>,
}

pub(super) enum Event {
    /// Everything before the first Cluster: what makes the blocks readable.
    Header(Vec<u8>),
    Block(Block),
}

#[derive(Default)]
pub(super) struct Walker {
    pending: Vec<u8>,
    header: Vec<u8>,
    in_clusters: bool,
    cluster_ts: u64,
    video_track: Option<u64>,
    broken: bool,
}

enum Head {
    Short,
    Bad,
    Ok { id: u32, size: Option<u64>, len: usize },
}

/// `Some((value, length, all value bits set))`, `None` when the bytes end first or it's too long.
fn vint(b: &[u8], keep_marker: bool) -> Option<(u64, usize, bool)> {
    let first = *b.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || b.len() < len {
        return None;
    }
    let mask = 0xFFu8.checked_shr(len as u32).unwrap_or(0);
    let mut value = if keep_marker { first as u64 } else { (first & mask) as u64 };
    let mut all_ones = first & mask == mask;
    for &byte in &b[1..len] {
        value = (value << 8) | byte as u64;
        all_ones &= byte == 0xFF;
    }
    Some((value, len, all_ones))
}

fn read_head(b: &[u8]) -> Head {
    let Some(&first) = b.first() else { return Head::Short };
    if first.leading_zeros() >= 4 {
        return Head::Bad;
    }
    let Some((id, id_len, _)) = vint(b, true) else { return Head::Short };
    let Some(&size_first) = b.get(id_len) else { return Head::Short };
    if size_first == 0 {
        return Head::Bad;
    }
    let Some((size, size_len, unknown)) = vint(&b[id_len..], false) else { return Head::Short };
    Head::Ok { id: id as u32, size: (!unknown).then_some(size), len: id_len + size_len }
}

/// The children of a complete element, `(id, body)`; stops at the first that doesn't fit.
fn children(mut b: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let Head::Ok { id, size: Some(size), len } = read_head(b) else { return None };
        let end = len.checked_add(usize::try_from(size).ok()?)?;
        let body = b.get(len..end)?;
        b = &b[end..];
        Some((id, body))
    })
}

fn uint(body: &[u8]) -> u64 {
    body.iter().take(8).fold(0, |value, &byte| (value << 8) | byte as u64)
}

fn video_track(tracks: &[u8]) -> Option<u64> {
    children(tracks).filter(|(id, _)| *id == TRACK_ENTRY).find_map(|(_, entry)| {
        let field = |wanted| children(entry).find(|(id, _)| *id == wanted).map(|(_, body)| uint(body));
        (field(TRACK_TYPE)? == TRACK_TYPE_VIDEO).then(|| field(TRACK_NUMBER))?
    })
}

/// `(track, relative, flags)` of a Block or SimpleBlock's body.
fn block_head(body: &[u8]) -> Option<(u64, i16, u8)> {
    let (track, len, _) = vint(body, false)?;
    let rest = body.get(len..len + 3)?;
    Some((track, i16::from_be_bytes([rest[0], rest[1]]), rest[2]))
}

impl Walker {
    /// Hands over each thing the bytes complete. Bytes that aren't Matroska stop the walk for good
    /// (FFmpeg writes these, so that isn't expected): what came before stays good.
    pub fn feed(&mut self, bytes: &[u8], out: &mut dyn FnMut(Event)) {
        if self.broken {
            return;
        }
        self.pending.extend_from_slice(bytes);
        let mut at = 0;
        while let Some(used) = self.step(at, out) {
            at += used;
        }
        self.pending.drain(..at);
        if self.broken {
            self.pending = Vec::new();
            eprintln!("replay: the pipe's bytes aren't Matroska, this stretch stops here");
        }
    }

    /// One element from `at`, returning the bytes it took; `None` to wait for more bytes (or broken).
    fn step(&mut self, at: usize, out: &mut dyn FnMut(Event)) -> Option<usize> {
        let (id, size, len) = match read_head(&self.pending[at..]) {
            Head::Short => return None,
            Head::Bad => {
                self.broken = true;
                return None;
            }
            Head::Ok { id, size, len } => (id, size, len),
        };
        if id == CLUSTER && !self.in_clusters {
            self.in_clusters = true;
            out(Event::Header(std::mem::take(&mut self.header)));
        }
        if id == SEGMENT || id == CLUSTER {
            if !self.in_clusters {
                self.header.extend_from_slice(&self.pending[at..at + len]);
            }
            return Some(len);
        }
        let Some(size) = size.filter(|size| *size <= MAX_ELEMENT) else {
            self.broken = true;
            return None;
        };
        let end = at + len + size as usize;
        if self.pending.len() < end {
            return None;
        }
        let body = &self.pending[at + len..end];
        if !self.in_clusters {
            if id == TRACKS {
                self.video_track = video_track(body);
            }
            if id == EBML_HEADER || !self.header.is_empty() {
                self.header.extend_from_slice(&self.pending[at..end]);
            }
            return Some(end - at);
        }
        let block = match id {
            TIMESTAMP => {
                self.cluster_ts = uint(body);
                None
            }
            SIMPLE_BLOCK => block_head(body).map(|(track, relative, flags)| (track, relative, flags & 0x80 != 0)),
            BLOCK_GROUP => {
                let referenced = children(body).any(|(child, _)| child == REFERENCE_BLOCK);
                let head = children(body).find(|(child, _)| *child == BLOCK).and_then(|(_, block)| block_head(block));
                head.map(|(track, relative, _)| (track, relative, !referenced))
            }
            _ => None,
        };
        if let Some((track, relative, key)) = block {
            let key = key && Some(track) == self.video_track;
            out(Event::Block(Block { cluster_ts: self.cluster_ts, relative, track, key, bytes: self.pending[at..end].to_vec() }));
        } else if id == SIMPLE_BLOCK || id == BLOCK_GROUP {
            self.broken = true;
            return None;
        }
        Some(end - at)
    }
}
