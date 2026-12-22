//! The Replay buffer and the Clip writer (#47, parent #45): the last minutes of what FFmpeg's `tee`
//! sends to the pipe, in memory, saved as one MP4 per stretch. Plain core: the app gives it the pipe's
//! bytes, the local time and how to run the remux (`Remux`, `remux_args`).
mod matroska;
mod ffmpeg;

pub use ffmpeg::FfmpegRemux;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Read;
use std::iter::once;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// A stretch with less new content than this (its Overlap not counted) gets no Clip, and a save
/// with no stretch above it is ignored ("Nothing new to save").
const MIN_SAVE_MS: u64 = 5000;
/// The duration field: what a fresh config holds, and the most it can.
pub const DEFAULT_MINUTES: u32 = 5;
pub const MAX_MINUTES: u32 = 10;
/// The longest folder the app keeps, in UTF-16 units: its own guard, nothing on the wire carries it.
pub const MAX_FOLDER: usize = 1024;
/// The longest result line the page takes, in UTF-16 units (`replay_result`, LIMITS.md).
const MAX_RESULT: usize = 300;
/// A chosen folder missing at save time (a drive unplugged, the folder deleted).
const FOLDER_GONE: &str = "the Clips folder is gone";
/// Blocks further apart than this have a hole between them (a stalled pipe, RB1), which holds nothing:
/// audio and video together come every few tens of ms.
const HOLE_MS: i64 = 1000;
/// How long closing the App waits for a save in flight: ten minutes at 16 Mbit/s is about 1.2 GB,
/// some 12 s on a hard disk.
pub const SAVE_WAIT: Duration = Duration::from_secs(30);

/// The saves in flight in this process: one outlives the session that asked for it, and whatever
/// closes the App has to wait for it.
static IN_FLIGHT: Mutex<usize> = Mutex::new(0);
static ENDED: Condvar = Condvar::new();

/// A save in flight, from the request to its result.
pub struct InFlight(());

impl InFlight {
    pub fn new() -> Self {
        *in_flight() += 1;
        InFlight(())
    }
}

impl Default for InFlight {
    fn default() -> Self {
        InFlight::new()
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        *in_flight() -= 1;
        ENDED.notify_all();
    }
}

fn in_flight() -> MutexGuard<'static, usize> {
    IN_FLIGHT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Before the process goes: a save's remux needs the runtime and its FFmpeg dies with the App, which
/// left half a Clip. Blocks until none is in flight, `SAVE_WAIT` at most.
pub fn wait_for_saves() {
    let _ = ENDED.wait_timeout_while(in_flight(), SAVE_WAIT, |saves| *saves > 0);
}

/// `wait_for_saves`, off the async workers.
pub async fn finish_saves() {
    let saving = *in_flight() > 0;
    if saving {
        let _ = tokio::task::spawn_blocking(wait_for_saves).await;
    }
}

/// What a stretch's Clip is named after.
#[derive(Debug, Clone, PartialEq)]
pub enum ClipSource {
    Monitor,
    /// A window Source: the name of the app that owns it.
    App(String),
}

impl ClipSource {
    pub fn name(&self) -> String {
        match self {
            ClipSource::Monitor => "Monitor".into(),
            ClipSource::App(name) => name.clone(),
        }
    }
}

/// Where a save writes.
#[derive(Debug, Clone, PartialEq)]
pub enum Folder {
    /// The Broadcaster's: gone is a failed save, never a new empty folder where an unplugged drive was.
    Chosen(PathBuf),
    /// Created if missing.
    Default(PathBuf),
}

impl Folder {
    pub fn path(&self) -> &Path {
        match self {
            Folder::Chosen(path) | Folder::Default(path) => path,
        }
    }

    fn ready(&self) -> Result<(), String> {
        match self {
            Folder::Default(path) => std::fs::create_dir_all(path).map_err(|e| e.to_string()),
            Folder::Chosen(path) if path.is_dir() => Ok(()),
            Folder::Chosen(_) => Err(FOLDER_GONE.into()),
        }
    }
}

/// The moment of a save on the Broadcaster's clock, which only the app can read.
#[derive(Debug, Clone, Copy)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

#[derive(Debug)]
pub struct Clip {
    pub path: PathBuf,
    /// `ClipSource::name`, as it came, for the message.
    pub source: String,
    /// What the file plays, a hole in time included.
    pub length: Duration,
}

#[derive(Debug)]
pub enum Saved {
    /// Oldest stretch first. The buffer now holds only the running stretch's Overlap and what came during the save.
    Clips(Vec<Clip>),
    /// No stretch has 5 s of new content, its Overlap not counted: nothing written, nothing dropped.
    NothingNew,
    /// A save is running: this one is ignored.
    AlreadySaving,
    /// No file left behind and the buffer untouched, so the Broadcaster can retry.
    Failed(String),
}

/// Turns a stretch's Matroska into the MP4 at `dest`. An error may leave a partial file there: the
/// Clip writer removes it. The app's implementation runs the bundled FFmpeg with `remux_args` and
/// copies `matroska` to its stdin.
pub trait Remux {
    fn remux(&mut self, matroska: &mut dyn Read, dest: &Path) -> Result<(), String>;
}

/// FFmpeg's arguments for the remux: video and Opus copied. `-n`: a Clip never replaces a file.
pub fn remux_args(dest: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-n", "-f", "matroska", "-i", "pipe:0", "-map", "0", "-c", "copy", "-f", "mp4"].map(OsString::from).to_vec();
    args.push(dest.into());
    args
}

/// What a save tells the Broadcaster: whether it went well and the line for the Card and the Host page.
/// None for a save that was ignored, a save running already says how it went. No path in it: the line
/// passes through the VPS.
pub fn result_line(saved: &Saved, dir: &Path) -> Option<(bool, String)> {
    let (ok, line) = match saved {
        Saved::AlreadySaving => return None,
        Saved::NothingNew => (false, "Nothing new to save".into()),
        Saved::Failed(why) => (false, format!("Failed: {}", failure(why, dir))),
        Saved::Clips(clips) => {
            let word = if clips.len() > 1 { "Clips" } else { "Clip" };
            let list = clips.iter().map(|c| format!("{}, {}", if c.source.is_empty() { "Clip" } else { &c.source }, minutes_seconds(c.length))).collect::<Vec<_>>().join("; ");
            (true, format!("{word} saved: {list}"))
        }
    };
    Some((ok, within_limit(line)))
}

/// live-control drops a longer line silently, and the page would never hear how the save went.
fn within_limit(line: String) -> String {
    if line.encode_utf16().count() <= MAX_RESULT {
        return line;
    }
    let mut units = 0;
    let end = line.char_indices().find(|(_, c)| {
        units += c.len_utf16();
        units >= MAX_RESULT
    });
    format!("{}…", &line[..end.map_or(line.len(), |(at, _)| at)])
}

fn minutes_seconds(length: Duration) -> String {
    let seconds = (length.as_millis() as u64 + 500) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// FFmpeg's or the OS's words, short and without the folder.
fn failure(why: &str, dir: &Path) -> String {
    if why.contains("No space left") || why.contains("os error 112") || why.contains("os error 28") {
        return "disk full".into();
    }
    let last = why.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("unknown error");
    let dir = dir.to_string_lossy();
    let mut line = last.to_string();
    for folder in [dir.to_string(), dir.replace('\\', "/"), dir.replace('/', "\\")] {
        let folder = folder.trim_end_matches(['/', '\\']);
        if folder.is_empty() {
            continue;
        }
        for sep in ["/", "\\", ""] {
            line = line.replace(&format!("{folder}{sep}"), "");
        }
    }
    line.trim().chars().take(200).collect()
}

/// `<Source>_<date>_<time>.mp4`, and `_<part>` when a save gives several Clips.
pub fn clip_file_name(source: &str, at: LocalTime, part: Option<usize>) -> String {
    let source: String = source.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let source = if source.is_empty() { "Clip" } else { &source };
    let LocalTime { year, month, day, hour, minute, second } = at;
    let part = part.map(|n| format!("_{n}")).unwrap_or_default();
    format!("{source}_{year:04}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}{part}.mp4")
}

struct Block {
    /// Counts up by one inside a stretch.
    seq: u64,
    cluster_ts: u64,
    /// Time held in the stretch up to this block, holes left out.
    played_ms: u64,
    /// The stretch's latest timestamp up to this block: where the file is at it, holes included.
    file_ms: i64,
    bytes: Vec<u8>,
}

/// One FFmpeg run: a Restart starts the next. Always starts on a keyframe, however it's trimmed.
struct Stretch {
    id: u64,
    source: ClipSource,
    header: Arc<[u8]>,
    blocks: VecDeque<Arc<Block>>,
    /// The `seq` of each keyframe in `blocks`.
    keys: VecDeque<u64>,
    next_seq: u64,
    played_ms: u64,
    last_ts: Option<i64>,
    /// The `seq` of the last block a successful save wrote.
    saved_through: Option<u64>,
}

impl Stretch {
    fn held_ms(&self) -> u64 {
        match (self.blocks.front(), self.blocks.back()) {
            (Some(first), Some(last)) => last.played_ms - first.played_ms,
            _ => 0,
        }
    }

    /// How much of what's held a save already wrote: the Overlap.
    fn overlap_ms(&self) -> u64 {
        let (Some(first), Some(through)) = (self.blocks.front(), self.saved_through) else { return 0 };
        let last = through.checked_sub(first.seq).and_then(|at| self.blocks.get(at as usize));
        last.map_or(0, |block| block.played_ms - first.played_ms)
    }

    /// What's held minus the Overlap: the only part that counts toward `MIN_SAVE_MS`.
    fn new_ms(&self) -> u64 {
        self.held_ms() - self.overlap_ms()
    }

    /// Only what a save already wrote is left (the Overlap), or nothing at all.
    fn nothing_new(&self) -> bool {
        match self.blocks.back() {
            Some(last) => self.saved_through.is_some_and(|through| last.seq <= through),
            None => true,
        }
    }

    fn add(&mut self, block: matroska::Block) {
        if self.blocks.is_empty() && !block.key {
            return;
        }
        let ts = block.cluster_ts as i64 + block.relative as i64;
        let last_ts = self.last_ts.unwrap_or(ts);
        if ts > last_ts && ts - last_ts <= HOLE_MS {
            self.played_ms += (ts - last_ts) as u64;
        }
        let file_ms = ts.max(last_ts);
        self.last_ts = Some(file_ms);
        let seq = self.next_seq;
        self.next_seq += 1;
        if block.key {
            self.keys.push_back(seq);
        }
        self.blocks.push_back(Arc::new(Block { seq, cluster_ts: block.cluster_ts, played_ms: self.played_ms, file_ms, bytes: block.bytes }));
    }

    fn drop_before(&mut self, seq: u64) {
        while self.blocks.front().is_some_and(|block| block.seq < seq) {
            self.blocks.pop_front();
        }
        while self.keys.front().is_some_and(|key| *key < seq) {
            self.keys.pop_front();
        }
    }

    /// What dropping the oldest keyframe's blocks frees, with the keyframe that would then lead.
    fn oldest_gop(&self) -> Option<(u64, u64)> {
        let next = *self.keys.get(1)?;
        let first = self.blocks.front()?;
        let block = self.blocks.get((next - first.seq) as usize)?;
        Some((next, block.played_ms - first.played_ms))
    }
}

struct Inner {
    window_ms: u64,
    stretches: Vec<Stretch>,
    next_id: u64,
    /// The stretch a `Feed` may still add to.
    current: Option<u64>,
    saving: bool,
}

impl Inner {
    fn held_ms(&self) -> u64 {
        self.stretches.iter().map(Stretch::held_ms).sum()
    }

    /// Drops the oldest whole keyframe intervals while the rest still fills the window.
    fn trim(&mut self) {
        let mut held = self.held_ms();
        loop {
            let Some(oldest) = self.stretches.first() else { return };
            let gop = oldest.oldest_gop();
            let freed = match gop {
                Some((_, freed)) => freed,
                None if self.stretches.len() > 1 => oldest.held_ms(),
                None => return,
            };
            if held - freed < self.window_ms {
                return;
            }
            held -= freed;
            match gop {
                Some((next, _)) => self.stretches[0].drop_before(next),
                None => {
                    self.stretches.remove(0);
                }
            }
        }
    }

    /// What a save writes, the stretches with `MIN_SAVE_MS` of new content: shared with the buffer, so
    /// the reader goes on while it's written.
    fn snapshot(&self) -> Vec<StretchCopy> {
        let stretches = self.stretches.iter().filter(|s| s.new_ms() >= MIN_SAVE_MS);
        stretches
            .map(|s| StretchCopy {
                id: s.id,
                source: s.source.name(),
                header: s.header.clone(),
                blocks: s.blocks.iter().cloned().collect(),
                last_key: s.keys.back().copied().unwrap_or(0),
            })
            .collect()
    }

    /// A save worked: what it wrote goes, except from the last keyframe on, which the next Clip of a
    /// running stretch overlaps. The ended stretches below `MIN_SAVE_MS` (ids under `seen_below`, those
    /// that existed when the save began) go too. Whatever came or was trimmed during the save stays as
    /// it is. Choice (for Rafael, #47): a stretch that was the running one when the save began but a
    /// Restart ended before it finished counts as ended and short, so it goes; only `current` at the
    /// end is exempt.
    fn saved(&mut self, copies: &[StretchCopy], seen_below: u64) {
        let current = self.current;
        for copy in copies {
            let Some(stretch) = self.stretches.iter_mut().find(|s| s.id == copy.id) else { continue };
            stretch.drop_before(copy.last_key);
            stretch.saved_through = copy.blocks.last().map(|block| block.seq);
        }
        self.stretches.retain(|s| {
            let written = copies.iter().any(|copy| copy.id == s.id);
            let ended_short = s.id < seen_below && !written && s.new_ms() < MIN_SAVE_MS;
            Some(s.id) == current || !(ended_short || (written && s.nothing_new()))
        });
    }
}

struct StretchCopy {
    id: u64,
    source: String,
    header: Arc<[u8]>,
    blocks: Vec<Arc<Block>>,
    last_key: u64,
}

impl StretchCopy {
    fn length(&self) -> Duration {
        match (self.blocks.first(), self.blocks.last()) {
            (Some(first), Some(last)) => Duration::from_millis((last.file_ms - first.file_ms) as u64),
            _ => Duration::ZERO,
        }
    }
}

/// A stretch as Matroska: its header, then its blocks under Clusters of the same timestamps, so a cut
/// in the middle of a Cluster leaves each block's relative time right.
struct ClipBytes<'a> {
    pieces: Box<dyn Iterator<Item = Cow<'a, [u8]>> + 'a>,
    piece: Cow<'a, [u8]>,
    at: usize,
}

impl<'a> ClipBytes<'a> {
    fn new(copy: &'a StretchCopy) -> Self {
        let mut cluster = None;
        let blocks = copy.blocks.iter().flat_map(move |block| {
            let head = (cluster != Some(block.cluster_ts)).then(|| cluster_head(block.cluster_ts));
            cluster = Some(block.cluster_ts);
            head.map(Cow::Owned).into_iter().chain(once(Cow::Borrowed(&block.bytes[..])))
        });
        ClipBytes { pieces: Box::new(blocks), piece: Cow::Borrowed(&copy.header[..]), at: 0 }
    }
}

impl Read for ClipBytes<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.piece.len() {
            let Some(next) = self.pieces.next() else { return Ok(0) };
            self.piece = next;
            self.at = 0;
        }
        let n = (self.piece.len() - self.at).min(out.len());
        out[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// A Cluster of unknown size, as `live=1` writes them: it ends where the next one starts.
fn cluster_head(ts: u64) -> Vec<u8> {
    let mut head = vec![0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xE7, 0x88];
    head.extend_from_slice(&ts.to_be_bytes());
    head
}

/// The buffer. Cheap to clone: the pipe's reader, the save and the page's commands share one. No call
/// holds its lock longer than a copy of the blocks' pointers, a save's remux included.
#[derive(Clone)]
pub struct Replay {
    inner: Arc<Mutex<Inner>>,
}

/// What the pipe's reader pushes one FFmpeg run's bytes into. Once its stretch has ended (a Restart, a
/// Stop) it adds nothing, so a reader finishing late can't leak into the next one.
pub struct Feed {
    inner: Arc<Mutex<Inner>>,
    id: u64,
    source: ClipSource,
    header: Option<Arc<[u8]>>,
    walker: matroska::Walker,
}

fn lock(inner: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Feed {
    /// Takes the bytes as the pipe splits them. The walk happens outside the buffer's lock.
    pub fn push(&mut self, bytes: &[u8]) {
        let mut blocks = Vec::new();
        let header = &mut self.header;
        self.walker.feed(bytes, &mut |event| match event {
            matroska::Event::Header(bytes) => *header = Some(bytes.into()),
            matroska::Event::Block(block) => blocks.push(block),
        });
        let (Some(header), false) = (&self.header, blocks.is_empty()) else { return };
        let mut inner = lock(&self.inner);
        if inner.current != Some(self.id) {
            return;
        }
        if inner.stretches.last().is_none_or(|s| s.id != self.id) {
            inner.stretches.push(Stretch { id: self.id, source: self.source.clone(), header: header.clone(), blocks: VecDeque::new(), keys: VecDeque::new(), next_seq: 0, played_ms: 0, last_ts: None, saved_through: None });
        }
        let stretch = inner.stretches.last_mut().expect("just pushed");
        for block in blocks {
            stretch.add(block);
        }
        inner.trim();
    }
}

impl Replay {
    pub fn new(window: Duration) -> Self {
        let inner = Inner { window_ms: window.as_millis() as u64, stretches: Vec::new(), next_id: 0, current: None, saving: false };
        Replay { inner: Arc::new(Mutex::new(inner)) }
    }

    /// More grows from here on, less drops the excess now. No Restart either way.
    pub fn set_window(&self, window: Duration) {
        let mut inner = lock(&self.inner);
        inner.window_ms = window.as_millis() as u64;
        inner.trim();
    }

    /// A new FFmpeg run (a Start or a Restart). The stretches before it stay.
    pub fn start_stretch(&self, source: ClipSource) -> Feed {
        let mut inner = lock(&self.inner);
        // A stretch with only the Overlap left would become a Clip of what's already saved.
        if inner.stretches.last().is_some_and(Stretch::nothing_new) {
            inner.stretches.pop();
        }
        let id = inner.next_id;
        inner.next_id += 1;
        inner.current = Some(id);
        Feed { inner: self.inner.clone(), id, source, header: None, walker: matroska::Walker::default() }
    }

    /// What's held across stretches, holes not counted. Trimming works in whole keyframe intervals, so
    /// it can run up to one above the window.
    pub fn held(&self) -> Duration {
        Duration::from_millis(lock(&self.inner).held_ms())
    }

    pub fn held_bytes(&self) -> usize {
        let inner = lock(&self.inner);
        inner.stretches.iter().map(|s| s.header.len() + s.blocks.iter().map(|b| b.bytes.len()).sum::<usize>()).sum()
    }

    /// Stop or closing the App: the memory goes, and the last `Feed` adds nothing more. A save running
    /// now still finishes its files.
    pub fn clear(&self) {
        let mut inner = lock(&self.inner);
        inner.stretches = Vec::new();
        inner.current = None;
    }

    /// Writes one MP4 per stretch into `folder`, named for `at`. Blocks for as long as the remux runs,
    /// so the app calls it off its reader; the buffer stays free meanwhile.
    pub fn save(&self, folder: &Folder, at: LocalTime, remux: &mut dyn Remux) -> Saved {
        let (copies, seen_below) = {
            let mut inner = lock(&self.inner);
            if inner.saving {
                return Saved::AlreadySaving;
            }
            let copies = inner.snapshot();
            if copies.is_empty() {
                return Saved::NothingNew;
            }
            inner.saving = true;
            (copies, inner.next_id)
        };
        let written = folder.ready().and_then(|()| write_clips(&copies, folder.path(), at, remux));
        let mut inner = lock(&self.inner);
        inner.saving = false;
        match written {
            Ok(clips) => {
                inner.saved(&copies, seen_below);
                Saved::Clips(clips)
            }
            Err(message) => Saved::Failed(message),
        }
    }
}

/// Reads one FFmpeg run's pipe into its stretch until FFmpeg closes it. Never waits on the buffer for
/// longer than a push: a reader that fell behind would only make the `fifo` drop packets (RB1).
/// `on_header` gets the Matroska header (everything before the first Cluster, 64 KiB at most) once,
/// as soon as it is whole: the Tracks hold the video's parameter sets (issue #76).
pub async fn read_into(mut pipe: impl tokio::io::AsyncRead + Unpin, mut feed: Feed, on_header: impl FnOnce(&[u8])) {
    use tokio::io::AsyncReadExt;
    const CLUSTER: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];
    let mut on_header = Some(on_header);
    let mut head: Vec<u8> = Vec::new();
    let mut bytes = vec![0u8; 1 << 16];
    while let Ok(n @ 1..) = pipe.read(&mut bytes).await {
        feed.push(&bytes[..n]);
        if on_header.is_some() {
            head.extend_from_slice(&bytes[..n]);
            let end = head.windows(CLUSTER.len()).position(|w| w == CLUSTER).or((head.len() >= 1 << 16).then_some(head.len()));
            if let Some(end) = end
                && let Some(call) = on_header.take()
            {
                call(&head[..end]);
            }
        }
    }
}

/// All the stretches or none: on an error the Clips already written go too, or a retry would write
/// them again under another name.
fn write_clips(copies: &[StretchCopy], dir: &Path, at: LocalTime, remux: &mut dyn Remux) -> Result<Vec<Clip>, String> {
    let mut clips: Vec<Clip> = Vec::new();
    for (i, copy) in copies.iter().enumerate() {
        let part = (copies.len() > 1).then_some(i + 1);
        let path = dir.join(clip_file_name(&copy.source, at, part));
        let result = if path.exists() {
            Err(format!("{} already exists", path.file_name().unwrap_or_default().to_string_lossy()))
        } else {
            remux.remux(&mut ClipBytes::new(copy), &path).inspect_err(|_| {
                let _ = std::fs::remove_file(&path);
            })
        };
        if let Err(message) = result {
            for clip in &clips {
                let _ = std::fs::remove_file(&clip.path);
            }
            return Err(message);
        }
        clips.push(Clip { path, source: copy.source.clone(), length: copy.length() });
    }
    Ok(clips)
}

/// A `live=1` Matroska stream of `ms` with a keyframe every 2 s, for the session loop's tests.
#[cfg(test)]
pub(crate) fn test_stream(ms: u64) -> Vec<u8> {
    let mut bytes = tests::head();
    bytes.extend(tests::media(0, ms));
    bytes
}

#[cfg(test)]
mod tests;
