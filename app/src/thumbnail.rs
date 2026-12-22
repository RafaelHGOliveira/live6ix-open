//! The preview's still (spec 2026-10-09-host-thumbnail 5.1, 2026-10-10-app-host-window 5.4): one FFmpeg at 1 fps per
//! source, its MJPEG cut into images; the latest waits in a slot the session loop takes from (the window's preview, an open host page).
use crate::inventory;
use crate::job::Job;
use crate::protocol::Source;
use crate::transmitter::args;
use crate::transmitter::policy::{StderrTail, drain, for_log};
use crate::transmitter::process::CREATE_NO_WINDOW;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use screen_share_core::clock;
use screen_share_core::preview::Still;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

pub type Slot = watch::Receiver<Option<Still>>;

/// Bytes kept while looking for an image's end; past this the search starts over.
const MAX_BUFFER: usize = 512 * 1024;
/// The stream's 16:9 box, scaled down; `args::fit` gives the source's shape inside it.
const BOX: (u32, u32) = (640, 360);
/// No first image for this long: FFmpeg is stuck (gfxcapture waits forever on some windows). After
/// the first image a quiet FFmpeg is a still source (gfxcapture sends a frame only when the content
/// changes, R2/R4/R8, T1), not a stuck one. That needs `dup_frames=0`: upstream's default is 1, whose
/// black frames would hide a stuck capture.
const STALL: Duration = Duration::from_secs(5);
/// A still source: the last image goes out again, stamped now, after this long without a new one,
/// so the preview keeps it fresh.
const RESEND: Duration = Duration::from_secs(1);
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LAST_WAIT: Duration = Duration::from_secs(30);
const MINIMIZED_CHECK: Duration = Duration::from_secs(1);

fn ffmpeg_args(source: &Source, source_size: Option<(u32, u32)>) -> Vec<String> {
    let (width, height) = args::fit(source_size, BOX);
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-init_hw_device", "d3d11va", "-filter_complex"].map(String::from).to_vec();
    a.push(format!(
        "gfxcapture={}:max_framerate=1:resize_mode=scale_aspect:width={width}:height={height}:capture_cursor=1:dup_frames=0,fps=1,hwdownload,format=bgra,format=yuvj420p[v]",
        args::selector(source)
    ));
    a.extend(["-map", "[v]", "-c:v", "mjpeg", "-q:v", "5", "-f", "image2pipe", "-"].map(String::from));
    a
}

/// FFmpeg's MJPEG stream cut into images, `FF D8` to the next `FF D9`: it writes no embedded
/// thumbnails, and an `FF` inside the entropy data is always stuffed.
#[derive(Default)]
struct Splitter {
    buf: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

impl Splitter {
    /// Adds bytes read from FFmpeg; returns the complete images in them, in order.
    fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(bytes);
        let mut images = Vec::new();
        loop {
            let Some(start) = find(&self.buf, &[0xFF, 0xD8]) else {
                // A last FF may be the first half of the next start marker.
                let keep = usize::from(self.buf.last() == Some(&0xFF));
                self.buf.drain(..self.buf.len() - keep);
                break;
            };
            self.buf.drain(..start);
            match find(&self.buf[2..], &[0xFF, 0xD9]) {
                Some(end) => images.push(self.buf.drain(..end + 4).collect()),
                None => break,
            }
        }
        if self.buf.len() > MAX_BUFFER {
            self.buf.clear();
        }
        images
    }
}

/// One image of `source`, stamped with the time it arrived.
fn still(source: &Source, jpeg: Vec<u8>) -> Still {
    Still { source: source.clone(), jpeg: Some(Arc::new(jpeg)), at: clock::now_ms() }
}

/// A minimized window delivers no frames (AGENTS.md): checked instead of waiting on FFmpeg.
fn minimized(source: &Source) -> bool {
    let Source::Window { id } = source else { return false };
    let Some(hwnd) = inventory::hwnd(id) else { return false };
    unsafe { IsIconic(hwnd) }.as_bool()
}

pub struct Thumbnails {
    ffmpeg: PathBuf,
    job: Arc<Job>,
    slot: watch::Sender<Option<Still>>,
    capture: Option<Capture>,
}

struct Capture {
    source: Source,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

/// A session that ends without `want(None)` (a new session, a quit) drops it: the task goes, and
/// its FFmpeg with it (`kill_on_drop`).
impl Drop for Capture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Thumbnails {
    pub fn new(ffmpeg: PathBuf, job: Arc<Job>) -> (Thumbnails, Slot) {
        let (slot, latest) = watch::channel(None);
        (Thumbnails { ffmpeg, job, slot, capture: None }, latest)
    }

    /// The source being captured, if any.
    pub fn source(&self) -> Option<&Source> {
        self.capture.as_ref().map(|c| &c.source)
    }

    /// Captures `wanted`, or nothing; a change stops the old capture (FFmpeg killed and waited)
    /// before anything starts.
    pub async fn want(&mut self, wanted: Option<Source>) {
        if self.source() == wanted.as_ref() {
            return;
        }
        if let Some(mut c) = self.capture.take() {
            let _ = c.stop.send(true);
            let _ = (&mut c.task).await;
        }
        if let Some(source) = wanted {
            let (stop, stopped) = watch::channel(false);
            let task = tokio::spawn(capture(self.ffmpeg.clone(), self.job.clone(), source.clone(), self.slot.clone(), stopped));
            self.capture = Some(Capture { source, stop, task });
        }
    }
}

enum Run {
    Stopped,
    Minimized,
    Ended { images: u32 },
}

/// Sleeps `wait`; true when told to stop meanwhile.
async fn pause(wait: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(wait) => *stop.borrow(),
        _ = stop.changed() => true,
    }
}

async fn capture(ffmpeg: PathBuf, job: Arc<Job>, source: Source, slot: watch::Sender<Option<Still>>, mut stop: watch::Receiver<bool>) {
    let mut wait = FIRST_WAIT;
    loop {
        if minimized(&source) {
            slot.send_replace(Some(Still { source: source.clone(), jpeg: None, at: clock::now_ms() }));
            if pause(MINIMIZED_CHECK, &mut stop).await {
                return;
            }
            continue;
        }
        match once(&ffmpeg, &job, &source, &slot, &mut stop).await {
            Run::Stopped => return,
            Run::Minimized => {}
            Run::Ended { images } => {
                if images > 0 {
                    wait = FIRST_WAIT;
                }
                if pause(wait, &mut stop).await {
                    return;
                }
                if images == 0 {
                    wait = (wait * 2).min(LAST_WAIT);
                }
            }
        }
    }
}

/// FFmpeg's image stream until it ends, stalls before its first image, a window is minimized or a
/// stop. A quiet stream after an image is a still source: its last image is re-sent, stamped now,
/// after every second without a new one.
async fn read_images<R: AsyncRead + Unpin>(stdout: &mut R, source: &Source, slot: &watch::Sender<Option<Still>>, stop: &mut watch::Receiver<bool>) -> (Run, u32) {
    let mut splitter = Splitter::default();
    let mut buf = vec![0u8; 64 * 1024];
    let (mut images, started) = (0u32, Instant::now());
    let (mut latest, mut sent) = (None::<Still>, started);
    let window = matches!(source, Source::Window { .. });
    let mut check = tokio::time::interval(MINIMIZED_CHECK);
    loop {
        tokio::select! {
            r = stdout.read(&mut buf) => match r {
                Ok(n) if n > 0 => {
                    for image in splitter.push(&buf[..n]) {
                        let s = still(source, image);
                        slot.send_replace(Some(s.clone()));
                        (latest, sent) = (Some(s), Instant::now());
                        images += 1;
                    }
                }
                _ => break (Run::Ended { images }, images),
            },
            _ = tokio::time::sleep_until(started + STALL), if images == 0 => break (Run::Ended { images }, images),
            _ = tokio::time::sleep_until(sent + RESEND), if latest.is_some() => {
                slot.send_replace(latest.clone().map(|s| Still { at: clock::now_ms(), ..s }));
                sent = Instant::now();
            }
            _ = check.tick(), if window => {
                if minimized(source) {
                    break (Run::Minimized, images);
                }
            }
            _ = stop.changed() => break (Run::Stopped, images),
        }
    }
}

/// One FFmpeg run, from spawn to stall, exit, a minimized window or a stop; the child is killed
/// and waited before it returns.
async fn once(ffmpeg: &Path, job: &Job, source: &Source, slot: &watch::Sender<Option<Still>>, stop: &mut watch::Receiver<bool>) -> Run {
    let Some(captured) = inventory::capture_source(source) else { return Run::Ended { images: 0 } };
    let spawned = Command::new(ffmpeg)
        .args(ffmpeg_args(&captured, inventory::source_size(source)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            eprintln!("thumbnail: FFmpeg did not start ({e})");
            return Run::Ended { images: 0 };
        }
    };
    if let Err(e) = job.assign(&child) {
        eprintln!("thumbnail: the job refused FFmpeg ({e})");
        let _ = child.kill().await;
        return Run::Ended { images: 0 };
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    // Always drained: a full stderr pipe would block FFmpeg.
    let tail = Arc::new(Mutex::new(StderrTail::default()));
    drain(child.stderr.take(), tail.clone());
    let (run, images) = read_images(&mut stdout, source, slot, stop).await;
    let _ = crate::transmitter::kill(&mut child).await; // the session loop waits for it (`want`)
    let text = tail.lock().unwrap().text();
    if images == 0 && let Some(line) = text.lines().last() {
        eprintln!("thumbnail: FFmpeg gave no image: {}", for_log(line));
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
        let i = a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing in {a:?}"));
        &a[i + 1]
    }

    #[test]
    fn ffmpeg_arguments_follow_the_spec() {
        let a = ffmpeg_args(&Source::Monitor { index: 1 }, Some((2560, 1440)));
        assert_eq!(
            after(&a, "-filter_complex"),
            "gfxcapture=monitor_idx=1:max_framerate=1:resize_mode=scale_aspect:width=640:height=360:capture_cursor=1:dup_frames=0,fps=1,hwdownload,format=bgra,format=yuvj420p[v]"
        );
        assert_eq!(after(&a, "-init_hw_device"), "d3d11va");
        assert_eq!(after(&a, "-map"), "[v]");
        assert_eq!(after(&a, "-c:v"), "mjpeg");
        assert_eq!(after(&a, "-q:v"), "5");
        assert_eq!(after(&a, "-f"), "image2pipe");
        assert_eq!(a.last().unwrap(), "-");
        assert!(a.contains(&"-nostdin".to_string()));
    }

    #[test]
    fn the_box_takes_the_source_shape() {
        let square = ffmpeg_args(&Source::Window { id: "0x10".into() }, Some((1000, 1000)));
        assert!(after(&square, "-filter_complex").starts_with("gfxcapture=hwnd=16:"));
        assert!(after(&square, "-filter_complex").contains("width=360:height=360"), "{square:?}");
        let wide = ffmpeg_args(&Source::Monitor { index: 0 }, Some((3440, 1440)));
        assert!(after(&wide, "-filter_complex").contains("width=640:height=266"), "{wide:?}");
        let unknown = ffmpeg_args(&Source::Monitor { index: 0 }, None);
        assert!(after(&unknown, "-filter_complex").contains("width=640:height=360"), "no size: the plain box");
    }

    const A: &[u8] = &[0xFF, 0xD8, 0x01, 0xFF, 0x00, 0x02, 0xFF, 0xD9];
    const B: &[u8] = &[0xFF, 0xD8, 0x03, 0xFF, 0xD9];

    #[test]
    fn an_image_split_across_reads_comes_out_whole() {
        let mut s = Splitter::default();
        assert!(s.push(&A[..3]).is_empty());
        assert!(s.push(&A[3..7]).is_empty(), "the end marker's first byte alone is no end");
        assert_eq!(s.push(&A[7..]), vec![A.to_vec()]);
    }

    #[test]
    fn a_start_marker_split_across_reads() {
        let mut s = Splitter::default();
        assert!(s.push(&[0x00, 0xFF]).is_empty());
        assert_eq!(s.push(&A[1..]), vec![A.to_vec()]);
    }

    #[test]
    fn garbage_before_and_two_images_in_one_read() {
        let mut s = Splitter::default();
        let mut bytes = vec![0x00, 0x13, 0xFF];
        bytes.extend_from_slice(A);
        bytes.extend_from_slice(B);
        assert_eq!(s.push(&bytes), vec![A.to_vec(), B.to_vec()]);
    }

    #[test]
    fn a_buffer_over_512_kib_without_an_end_starts_over() {
        let mut s = Splitter::default();
        let mut big = vec![0xFF, 0xD8];
        big.resize(MAX_BUFFER + 1, 0x11);
        assert!(s.push(&big).is_empty());
        assert_eq!(s.push(B), vec![B.to_vec()], "the next image comes out alone");
    }

    #[tokio::test]
    async fn the_slot_holds_only_the_latest_image() {
        let (slot, mut latest) = watch::channel(None);
        let source = Source::Monitor { index: 0 };
        slot.send_replace(Some(still(&source, vec![0xFF, 0xD8, 0x01, 0xFF, 0xD9])));
        slot.send_replace(Some(still(&source, vec![0xFF, 0xD8, 0xFF, 0xD9])));
        latest.changed().await.unwrap();
        assert_eq!(latest.borrow_and_update().as_ref().and_then(|s| s.jpeg.clone()), Some(Arc::new(vec![0xFF, 0xD8, 0xFF, 0xD9])), "the first was never queued");
    }

    #[test]
    fn only_a_window_can_be_minimized() {
        assert!(!minimized(&Source::Monitor { index: 0 }));
        assert!(!minimized(&Source::Window { id: "0x0".into() }), "no such window");
        assert!(!minimized(&Source::Window { id: "not hex".into() }));
    }

    #[tokio::test]
    async fn want_starts_follows_and_stops() {
        let (mut t, _latest) = Thumbnails::new(PathBuf::from("missing-ffmpeg.exe"), Arc::new(Job::new().unwrap()));
        t.want(Some(Source::Monitor { index: 0 })).await;
        assert_eq!(t.source(), Some(&Source::Monitor { index: 0 }));
        t.want(Some(Source::Monitor { index: 0 })).await;
        assert_eq!(t.source(), Some(&Source::Monitor { index: 0 }), "the same source: nothing restarts");
        t.want(Some(Source::Monitor { index: 1 })).await;
        assert_eq!(t.source(), Some(&Source::Monitor { index: 1 }));
        t.want(None).await;
        assert_eq!(t.source(), None);
    }

    #[tokio::test]
    async fn a_dropped_thumbnails_ends_its_capture_task() {
        let (mut t, _latest) = Thumbnails::new(PathBuf::from("missing-ffmpeg.exe"), Arc::new(Job::new().unwrap()));
        t.want(Some(Source::Monitor { index: 0 })).await;
        let task = t.capture.as_ref().unwrap().task.abort_handle();
        drop(t); // a session that ends without want(None): a new session, a quit
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(task.is_finished(), "no orphan task, so no orphan FFmpeg");
    }

    /// Drives `read_images` over a duplex pipe in paused time: no FFmpeg, no real seconds.
    /// The writing end, the slot, the stop and the run's (stopped, images).
    type Pipe = (tokio::io::DuplexStream, Slot, watch::Sender<bool>, tokio::task::JoinHandle<(bool, u32)>);

    fn pipe_run(source: Source) -> Pipe {
        let (writer, mut reader) = tokio::io::duplex(1024);
        let (slot, latest) = watch::channel(None);
        let (stop_tx, mut stop) = watch::channel(false);
        let run = tokio::spawn(async move {
            match read_images(&mut reader, &source, &slot, &mut stop).await {
                (Run::Ended { images }, _) => (false, images),
                (Run::Stopped, images) => (true, images),
                (Run::Minimized, _) => panic!("not a window"),
            }
        });
        (writer, latest, stop_tx, run)
    }

    #[tokio::test(start_paused = true)]
    async fn a_still_source_keeps_its_image_fresh_and_the_run_goes_on() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, mut latest, stop_tx, run) = pipe_run(Source::Monitor { index: 0 });
        writer.write_all(B).await.unwrap();
        latest.changed().await.unwrap();
        let first = latest.borrow_and_update().as_ref().and_then(|s| s.jpeg.clone());
        assert!(first.is_some());
        // gfxcapture sends a frame only when the content changes: a still source is quiet, not stuck.
        for n in 1..=12 {
            tokio::time::timeout(Duration::from_millis(1500), latest.changed()).await.unwrap_or_else(|_| panic!("no re-send {n} (the run ended?)")).unwrap();
            assert_eq!(latest.borrow_and_update().as_ref().and_then(|s| s.jpeg.clone()), first, "the same image goes out again");
        }
        assert!(!run.is_finished(), "12 s without a new image, past the 5 s stall");
        stop_tx.send(true).unwrap();
        assert_eq!(run.await.unwrap(), (true, 1), "a stop still ends it");
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_image_replaces_the_one_being_resent() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, mut latest, stop_tx, run) = pipe_run(Source::Monitor { index: 0 });
        writer.write_all(B).await.unwrap();
        latest.changed().await.unwrap();
        latest.borrow_and_update();
        tokio::time::timeout(Duration::from_millis(1500), latest.changed()).await.unwrap().unwrap();
        writer.write_all(A).await.unwrap();
        latest.changed().await.unwrap();
        assert_eq!(latest.borrow_and_update().as_ref().and_then(|s| s.jpeg.clone()), Some(Arc::new(A.to_vec())), "the new image, not the old one again");
        stop_tx.send(true).unwrap();
        assert_eq!(run.await.unwrap(), (true, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn no_image_at_all_stalls_after_5_seconds() {
        let started = Instant::now();
        let (_writer, latest, _stop_tx, run) = pipe_run(Source::Monitor { index: 0 });
        assert_eq!(run.await.unwrap(), (false, 0));
        assert_eq!(started.elapsed(), STALL);
        assert!(latest.borrow().is_none(), "nothing to send");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_ends_a_run_that_has_no_image_yet() {
        let (_writer, _latest, stop_tx, run) = pipe_run(Source::Monitor { index: 0 });
        tokio::time::sleep(Duration::from_secs(1)).await;
        stop_tx.send(true).unwrap();
        assert_eq!(run.await.unwrap(), (true, 0));
    }

    /// Proof F3 (spec 2026-10-14-own-ffmpeg-build 10): `cargo test --lib thumbnail_chain_runs -- --ignored`.
    /// The preview's chain (mjpeg, image2pipe, no dup_frames) against tools\ffmpeg-app: one image of monitor
    /// 0, or, on a monitor that stays still for 15 s, no image and no error. The exit code is not judged.
    #[test]
    #[ignore]
    fn thumbnail_chain_runs() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        let mut a = ffmpeg_args(&Source::Monitor { index: 0 }, None);
        let f = a.iter().position(|x| x == "-f").unwrap();
        a.insert(f, "1".into());
        a.insert(f, "-frames:v".into());
        let mut child = Command::new(std::env::var("SCREEN_SHARE_FFMPEG").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\ffmpeg-app\\ffmpeg.exe").into()))
            .args(&a)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("tools\\ffmpeg-app\\ffmpeg.exe");
        let mut stdout = child.stdout.take().unwrap();
        let image = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut bytes);
            bytes
        });
        let stderr = child.stderr.take().unwrap();
        let log = std::thread::spawn(move || std::io::read_to_string(stderr).unwrap_or_default());
        let deadline = Instant::now() + Duration::from_secs(15);
        let finished = loop {
            if child.try_wait().unwrap().is_some() {
                break true;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let (image, log) = (image.join().unwrap(), log.join().unwrap());
        if finished {
            assert!(image.starts_with(&[0xFF, 0xD8]), "no JPEG: {log}");
        } else {
            assert!(log.trim().is_empty(), "stuck with errors: {log}");
        }
    }
}
