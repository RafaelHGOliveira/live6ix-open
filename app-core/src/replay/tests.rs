use super::matroska::{Event, Walker};
use super::*;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const AT: LocalTime = LocalTime { year: 2026, month: 10, day: 30, hour: 21, minute: 14, second: 5 };
const LOL: &str = "League of Legends";

#[test]
fn the_result_line_says_what_a_save_did_without_the_folder() {
    let dir = Path::new("C:\\Users\\Ana\\Videos\\Live6ix");
    let clip = |source: &str, seconds: u64| Clip { path: dir.join("x.mp4"), source: source.into(), length: secs(seconds) };
    assert_eq!(result_line(&Saved::Clips(vec![clip(LOL, 300)]), dir), Some((true, "Clip saved: League of Legends, 5:00".into())));
    assert_eq!(result_line(&Saved::Clips(vec![clip(LOL, 62), clip("Monitor", 7)]), dir), Some((true, "Clips saved: League of Legends, 1:02; Monitor, 0:07".into())));
    assert_eq!(result_line(&Saved::NothingNew, dir), Some((false, "Nothing new to save".into())));
    assert_eq!(result_line(&Saved::AlreadySaving, dir), None, "the save running will say");
    assert_eq!(result_line(&Saved::Failed("[out#0] Error writing: No space left on device\n".into()), dir), Some((false, "Failed: disk full".into())));
    for dir in [Path::new("C:\\Users\\Ana\\Videos\\Live6ix"), Path::new("/home/ana/Videos/Live6ix"), Path::new("C:/Users/Ana/Videos/Live6ix")] {
        let exists = format!("{} already exists", dir.join("x.mp4").display());
        assert_eq!(result_line(&Saved::Failed(exists), dir), Some((false, "Failed: x.mp4 already exists".into())), "no user name through the VPS");
        let os = format!("{}: Permission denied", dir.join("x.mp4").display());
        assert_eq!(result_line(&Saved::Failed(os), dir), Some((false, "Failed: x.mp4: Permission denied".into())), "whichever separator the text uses");
    }
    let swapped = Path::new("C:\\Users\\Ana\\Videos\\Live6ix");
    let why = "C:/Users/Ana/Videos/Live6ix/x.mp4: Permission denied".to_string();
    assert_eq!(result_line(&Saved::Failed(why), swapped), Some((false, "Failed: x.mp4: Permission denied".into())));
}

#[tokio::test]
async fn the_pipes_bytes_reach_the_buffer_until_it_closes() {
    let replay = Replay::new(secs(60));
    let feed = replay.start_stretch(lol());
    let mut bytes = head();
    bytes.extend(media(0, 6000));
    let mut header = Vec::new();
    read_into(&bytes[..], feed, |h| header = h.to_vec()).await;
    assert!(replay.held() >= secs(5), "{:?}", replay.held());
    // The header is what comes before the first Cluster: the Tracks are in it, the media is not.
    assert!(!header.is_empty() && header.len() < bytes.len() / 2, "{}", header.len());
}

#[tokio::test]
async fn the_header_is_whole_even_when_the_pipe_gives_it_in_small_reads() {
    use tokio::io::AsyncWriteExt;
    let replay = Replay::new(secs(60));
    let feed = replay.start_stretch(lol());
    let mut bytes = head();
    let header_len = bytes.len();
    bytes.extend(media(0, 6000));
    let (mut writer, reader) = tokio::io::duplex(37);
    let sent = bytes.clone();
    let task = tokio::spawn(async move {
        writer.write_all(&sent).await.unwrap();
    });
    let mut header = None;
    read_into(reader, feed, |h| header = Some(h.to_vec())).await;
    task.await.unwrap();
    assert_eq!(header.as_deref(), Some(&bytes[..header_len]), "everything before the first Cluster, once");
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn lol() -> ClipSource {
    ClipSource::App(LOL.into())
}

// A Matroska stream as `-f matroska -live 1` writes it: unknown-size Segment and Clusters.
fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.push(0x40 | (body.len() >> 8) as u8);
    out.push(body.len() as u8);
    out.extend_from_slice(body);
    out
}

pub(super) fn head() -> Vec<u8> {
    let video = element(&[0xAE], &[element(&[0xD7], &[1]), element(&[0x83], &[1])].concat());
    let audio = element(&[0xAE], &[element(&[0xD7], &[2]), element(&[0x83], &[2])].concat());
    let mut out = element(&[0x1A, 0x45, 0xDF, 0xA3], &[0x42, 0x86, 0x81, 0x01]);
    out.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    out.extend(element(&[0x16, 0x54, 0xAE, 0x6B], &[video, audio].concat()));
    out
}

fn cluster(ts: u64) -> Vec<u8> {
    let mut out = vec![0x1F, 0x43, 0xB6, 0x75, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
    out.extend(element(&[0xE7], &ts.to_be_bytes()));
    out
}

fn block_body(track: u8, relative: i16, flags: u8) -> Vec<u8> {
    let mut body = vec![0x80 | track];
    body.extend_from_slice(&relative.to_be_bytes());
    body.push(flags);
    body.extend_from_slice(b"frame");
    body
}

fn simple(track: u8, relative: i16, key: bool) -> Vec<u8> {
    element(&[0xA3], &block_body(track, relative, if key { 0x80 } else { 0 }))
}

/// `from..to` ms: a keyframe every 2 s opening a Cluster, video and audio every 100 ms.
pub(super) fn media(from: u64, to: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut base = from;
    let mut t = from;
    while t < to {
        if (t - from).is_multiple_of(2000) {
            base = t;
            out.extend(cluster(t));
        }
        out.extend(simple(1, (t - base) as i16, (t - from).is_multiple_of(2000)));
        out.extend(simple(2, (t - base) as i16, true));
        t += 100;
    }
    out
}

/// Video that isn't a keyframe from `from` to `to` ms inside the Cluster that began at `base`, so no hole.
fn inter(base: u64, from: u64, to: u64) -> Vec<u8> {
    (from..=to).step_by(500).flat_map(|t| simple(1, (t - base) as i16, false)).collect()
}

fn replay_with(window: u64, stretches: &[(ClipSource, u64, u64)]) -> Replay {
    let replay = Replay::new(secs(window));
    for (source, from, to) in stretches {
        replay.start_stretch(source.clone()).push(&[head(), media(*from, *to)].concat());
    }
    replay
}

fn default(dir: &Path) -> Folder {
    Folder::Default(dir.to_path_buf())
}

fn chosen(dir: &Path) -> Folder {
    Folder::Chosen(dir.to_path_buf())
}

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("replay-test-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Writes the bytes it's given to the Clip's path (the failing one writes first, like a full disk).
#[derive(Default)]
struct FakeRemux {
    inputs: Vec<Vec<u8>>,
    fail_on: Option<usize>,
    calls: usize,
}

impl Remux for FakeRemux {
    fn remux(&mut self, matroska: &mut dyn Read, dest: &Path) -> Result<(), String> {
        let mut bytes = Vec::new();
        matroska.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        std::fs::write(dest, &bytes).map_err(|e| e.to_string())?;
        let call = self.calls;
        self.calls += 1;
        if self.fail_on == Some(call) {
            return Err("disk full".into());
        }
        self.inputs.push(bytes);
        Ok(())
    }
}

/// (absolute ms, track, key) of each block in a Clip's Matroska, as a reader of the bytes sees them.
fn blocks_of(bytes: &[u8]) -> Vec<(i64, u64, bool)> {
    let mut walker = Walker::default();
    let mut out = Vec::new();
    walker.feed(bytes, &mut |event| {
        if let Event::Block(b) = event {
            out.push((b.cluster_ts as i64 + b.relative as i64, b.track, b.key));
        }
    });
    out
}

fn clips(saved: Saved) -> Vec<Clip> {
    match saved {
        Saved::Clips(clips) => clips,
        other => panic!("expected clips, got {other:?}"),
    }
}

fn names(clips: &[Clip]) -> Vec<String> {
    clips.iter().map(|c| c.path.file_name().unwrap().to_str().unwrap().to_string()).collect()
}

#[test]
fn holds_the_window_and_starts_on_a_keyframe() {
    let replay = replay_with(6, &[(lol(), 0, 12_000)]);
    let held = replay.held();
    assert!(held >= secs(6) && held < secs(8), "{held:?}");
    let mut remux = FakeRemux::default();
    clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    let blocks = blocks_of(&remux.inputs[0]);
    assert_eq!(blocks[0], (4000, 1, true));
    assert_eq!(blocks.last().unwrap().0, 11_900);
}

#[test]
fn the_window_counts_across_stretches() {
    let replay = replay_with(6, &[(lol(), 0, 4000), (ClipSource::Monitor, 0, 8000)]);
    let mut remux = FakeRemux::default();
    let saved = clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    assert_eq!(saved.len(), 1, "the older stretch fell out of the window");
    assert_eq!(saved[0].source, "Monitor");
}

#[test]
fn a_longer_window_grows_from_then_on_and_a_shorter_one_drops_the_excess() {
    let replay = Replay::new(secs(6));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 12_000)].concat());
    let before = replay.held();
    replay.set_window(secs(10));
    assert_eq!(replay.held(), before, "nothing comes back, nothing leaves");
    feed.push(&media(12_000, 16_000));
    let grown = replay.held();
    assert!(grown >= secs(10) && grown < secs(12), "{grown:?}");
    replay.set_window(secs(5));
    let shrunk = replay.held();
    assert!(shrunk >= secs(5) && shrunk < secs(7), "{shrunk:?}");
}

#[test]
fn a_save_gives_one_mp4_per_stretch_and_empties_the_buffer() {
    let dir = temp_dir();
    let replay = replay_with(60, &[(lol(), 0, 6000), (ClipSource::Monitor, 0, 6100)]);
    let mut remux = FakeRemux::default();
    let saved = clips(replay.save(&default(&dir), AT, &mut remux));
    assert_eq!(names(&saved), ["League of Legends_2026-10-30_21-14-05_1.mp4", "Monitor_2026-10-30_21-14-05_2.mp4"]);
    assert_eq!(saved[0].source, LOL);
    assert_eq!(saved[0].length, Duration::from_millis(5900));
    assert_eq!(saved[1].source, "Monitor");
    assert!(saved.iter().all(|c| c.path.starts_with(&dir) && c.path.exists()), "the folder is created");
    assert_eq!(remux.inputs.len(), 2);
    assert!(remux.inputs.iter().all(|bytes| bytes.starts_with(&head())));
    assert!(replay.held() <= secs(2), "only the Overlap stays: {:?}", replay.held());
}

#[test]
fn a_failed_save_keeps_the_buffer_and_leaves_no_file() {
    let dir = temp_dir();
    let replay = replay_with(60, &[(lol(), 0, 6000), (ClipSource::Monitor, 0, 6000)]);
    let held = replay.held();
    let mut failing = FakeRemux { fail_on: Some(1), ..Default::default() };
    match replay.save(&default(&dir), AT, &mut failing) {
        Saved::Failed(message) => assert_eq!(message, "disk full"),
        other => panic!("{other:?}"),
    }
    assert_eq!(replay.held(), held);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "a retry would duplicate the first Clip");
    let saved = clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    assert_eq!(saved.len(), 2, "the retry isn't refused as a save in progress");
}

#[test]
fn a_chosen_folder_thats_gone_fails_the_save_and_isnt_made_again() {
    let dir = temp_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let replay = replay_with(60, &[(lol(), 0, 6000)]);
    let held = replay.held();
    let saved = replay.save(&chosen(&dir), AT, &mut FakeRemux::default());
    assert_eq!(result_line(&saved, &dir), Some((false, "Failed: the Clips folder is gone".into())));
    assert_eq!(replay.held(), held, "a retry still has it");
    assert!(!dir.exists(), "a drive that came back wouldn't find a stray folder");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(clips(replay.save(&chosen(&dir), AT, &mut FakeRemux::default())).len(), 1, "back: the retry saves");
}

#[test]
fn a_file_where_the_chosen_folder_was_is_a_folder_gone() {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("was-a-folder");
    std::fs::write(&file, b"x").unwrap();
    let replay = replay_with(60, &[(lol(), 0, 6000)]);
    assert!(matches!(replay.save(&chosen(&file), AT, &mut FakeRemux::default()), Saved::Failed(_)));
}

#[test]
fn a_chosen_folder_thats_gone_still_says_nothing_new_under_5_seconds() {
    let dir = temp_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let replay = replay_with(60, &[(lol(), 0, 2000)]);
    assert!(matches!(replay.save(&chosen(&dir), AT, &mut FakeRemux::default()), Saved::NothingNew));
}

#[test]
fn the_default_folder_is_made_on_the_first_save() {
    let dir = temp_dir().join("a").join("b");
    let replay = replay_with(60, &[(lol(), 0, 6000)]);
    assert_eq!(clips(replay.save(&default(&dir), AT, &mut FakeRemux::default())).len(), 1);
    assert!(dir.is_dir());
}

#[test]
fn an_existing_file_fails_the_save_and_survives_it() {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let existing = dir.join("League of Legends_2026-10-30_21-14-05.mp4");
    std::fs::write(&existing, b"keep").unwrap();
    let replay = replay_with(60, &[(lol(), 0, 6000)]);
    assert!(matches!(replay.save(&default(&dir), AT, &mut FakeRemux::default()), Saved::Failed(_)));
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep");
    assert!(replay.held() > secs(5));
}

#[test]
fn the_next_clip_overlaps_up_to_two_seconds_and_loses_nothing() {
    let dir = temp_dir();
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 9500)].concat());
    let mut first = FakeRemux::default();
    clips(replay.save(&default(&dir), AT, &mut first));
    assert_eq!(blocks_of(&first.inputs[0]).last().unwrap().0, 9400);
    feed.push(&media(9500, 16_000));
    let mut second = FakeRemux::default();
    let at = LocalTime { second: 30, ..AT };
    clips(replay.save(&default(&dir), at, &mut second));
    let blocks = blocks_of(&second.inputs[0]);
    assert_eq!(blocks[0], (8000, 1, true), "the last keyframe before the cut");
    assert_eq!(blocks.last().unwrap().0, 15_900);
}

#[test]
fn a_keyframe_in_the_middle_of_a_cluster_starts_the_clip_with_its_right_time() {
    // AV1 with libsvtav1 (RB1): the keyframe at 5000 sits in the Cluster that began at 4000.
    let mut stream = head();
    stream.extend(cluster(4000));
    stream.extend(simple(1, 0, true));
    stream.extend(simple(2, 500, true));
    stream.extend(simple(1, 1000, true));
    stream.extend(simple(2, 1000, true));
    stream.extend(cluster(6000));
    stream.extend(inter(6000, 6000, 10_000));
    let replay = Replay::new(secs(5));
    replay.start_stretch(lol()).push(&stream);
    let mut remux = FakeRemux::default();
    clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    let blocks = blocks_of(&remux.inputs[0]);
    assert_eq!(blocks[0], (5000, 1, true));
    assert_eq!(blocks[1], (5000, 2, false), "audio is never a key");
    assert_eq!(blocks[2], (6000, 1, false));
    assert_eq!(blocks.last().unwrap().0, 10_000);
}

#[test]
fn audio_blocks_marked_key_are_not_where_a_clip_starts() {
    let mut stream = head();
    stream.extend(cluster(0));
    stream.extend(simple(2, 0, true));
    stream.extend(simple(1, 100, false));
    stream.extend(simple(2, 200, true));
    stream.extend(simple(1, 300, true));
    stream.extend(simple(2, 300, true));
    stream.extend(inter(0, 500, 6000));
    let replay = Replay::new(secs(60));
    replay.start_stretch(lol()).push(&stream);
    let mut remux = FakeRemux::default();
    clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    assert_eq!(blocks_of(&remux.inputs[0])[0], (300, 1, true));
}

#[test]
fn a_block_group_is_a_block_too() {
    // The stream's last block comes as a BlockGroup (RB1); a Block with no ReferenceBlock is a keyframe.
    let group = |flags_body: Vec<u8>, reference: bool| {
        let mut body = element(&[0xA1], &flags_body);
        body.extend(element(&[0x9B], &[20]));
        if reference {
            body.extend(element(&[0xFB], &[0xFF]));
        }
        element(&[0xA0], &body)
    };
    let mut stream = head();
    stream.extend(cluster(0));
    stream.extend(group(block_body(1, 0, 0), false));
    stream.extend(inter(0, 500, 5000));
    stream.extend(group(block_body(1, 5500, 0), true));
    let replay = Replay::new(secs(60));
    replay.start_stretch(lol()).push(&stream);
    let mut remux = FakeRemux::default();
    let saved = clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    assert_eq!(saved[0].length, Duration::from_millis(5500));
    let blocks = blocks_of(&remux.inputs[0]);
    assert_eq!(blocks[0], (0, 1, true));
    assert_eq!(*blocks.last().unwrap(), (5500, 1, false));
}

#[test]
fn under_five_seconds_nothing_is_saved_and_the_buffer_stays() {
    let dir = temp_dir();
    let replay = replay_with(60, &[(lol(), 0, 4900)]);
    let held = replay.held();
    let mut remux = FakeRemux::default();
    assert!(matches!(replay.save(&default(&dir), AT, &mut remux), Saved::NothingNew));
    assert_eq!(remux.calls, 0);
    assert_eq!(replay.held(), held);
}

#[test]
fn a_double_tap_saves_once() {
    let replay = replay_with(60, &[(lol(), 0, 10_000)]);
    let dir = temp_dir();
    clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    assert!(matches!(replay.save(&default(&dir), AT, &mut FakeRemux::default()), Saved::NothingNew));
}

#[test]
fn stretches_short_of_five_seconds_do_not_add_up() {
    let replay = replay_with(60, &[(lol(), 0, 3000), (ClipSource::Monitor, 0, 3000)]);
    let mut remux = FakeRemux::default();
    assert!(matches!(replay.save(&default(&temp_dir()), AT, &mut remux), Saved::NothingNew));
    assert_eq!(remux.calls, 0);
    assert_eq!(replay.held(), Duration::from_millis(5800), "nothing dropped");
}

/// While the Clip is written: another save is ignored, and the pipe's reader goes on.
struct DuringSave<'a> {
    replay: &'a Replay,
    feed: &'a mut Feed,
    second: Option<Saved>,
}

impl Remux for DuringSave<'_> {
    fn remux(&mut self, matroska: &mut dyn Read, _dest: &Path) -> Result<(), String> {
        self.feed.push(&media(6000, 8000));
        self.second = Some(self.replay.save(&default(Path::new("unused")), AT, &mut FakeRemux::default()));
        std::io::copy(matroska, &mut std::io::sink()).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[test]
fn saving_never_stops_the_reader_and_a_second_save_is_ignored() {
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 6000)].concat());
    let mut during = DuringSave { replay: &replay, feed: &mut feed, second: None };
    clips(replay.save(&default(&temp_dir()), AT, &mut during));
    assert!(matches!(during.second, Some(Saved::AlreadySaving)));
    // Kept: from the keyframe at 4000, the Overlap, through what came during the save.
    let held = replay.held();
    assert_eq!(held, Duration::from_millis(3900), "{held:?}");
}

#[test]
fn a_hole_in_time_does_not_count_as_held() {
    // A stall: the pipe's bytes come back 28 s later on the same stream (RB1).
    let replay = Replay::new(secs(10));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 4000)].concat());
    feed.push(&media(32_000, 36_000));
    let held = replay.held();
    assert_eq!(held, Duration::from_millis(7800));
    let mut remux = FakeRemux::default();
    let saved = clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    assert_eq!(saved[0].length, Duration::from_millis(35_900), "the file plays the hole too");
    let blocks = blocks_of(&remux.inputs[0]);
    assert_eq!(blocks[0].0, 0, "what came before the hole is still inside the window");
    assert_eq!(blocks.last().unwrap().0, 35_900);
}

#[test]
fn a_restart_with_only_the_overlap_left_gives_no_clip_of_it() {
    let replay = replay_with(60, &[(lol(), 0, 9500)]);
    let dir = temp_dir();
    clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    replay.start_stretch(ClipSource::Monitor).push(&[head(), media(0, 6000)].concat());
    let saved = clips(replay.save(&default(&dir), LocalTime { second: 30, ..AT }, &mut FakeRemux::default()));
    assert_eq!(names(&saved), ["Monitor_2026-10-30_21-14-30.mp4"]);
}

#[test]
fn stop_releases_the_memory_and_a_late_reader_adds_nothing() {
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 6000)].concat());
    assert!(replay.held_bytes() > 0);
    replay.clear();
    assert_eq!(replay.held_bytes(), 0);
    assert_eq!(replay.held(), Duration::ZERO);
    feed.push(&media(6000, 12_000));
    assert_eq!(replay.held_bytes(), 0);
}

#[test]
fn the_old_stretch_reader_adds_nothing_after_a_restart() {
    let replay = Replay::new(secs(60));
    let mut old = replay.start_stretch(lol());
    old.push(&[head(), media(0, 6000)].concat());
    replay.start_stretch(ClipSource::Monitor).push(&[head(), media(0, 6000)].concat());
    let held = replay.held();
    old.push(&media(6000, 12_000));
    assert_eq!(replay.held(), held);
}

#[test]
fn the_pipe_can_split_anywhere() {
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    let bytes = [head(), media(0, 6000)].concat();
    for byte in &bytes {
        feed.push(std::slice::from_ref(byte));
    }
    assert_eq!(replay.held(), Duration::from_millis(5900));
    let mut remux = FakeRemux::default();
    clips(replay.save(&default(&temp_dir()), AT, &mut remux));
    assert_eq!(blocks_of(&remux.inputs[0]).len(), 120);
    assert!(remux.inputs[0].starts_with(&head()));
}

#[test]
fn garbage_stops_the_stretch_and_keeps_what_it_held() {
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 6000)].concat());
    let held = replay.held();
    feed.push(&[0u8; 64]);
    feed.push(&media(6000, 8000));
    assert_eq!(replay.held(), held);
    for junk in [vec![0xFFu8; 64], vec![0x1F, 0x43, 0xB6, 0x75], vec![0xA3, 0x01]] {
        Replay::new(secs(60)).start_stretch(lol()).push(&junk);
    }
}

#[test]
fn clip_file_names() {
    let name = |source: ClipSource, part| clip_file_name(&source.name(), AT, part);
    assert_eq!(name(lol(), None), "League of Legends_2026-10-30_21-14-05.mp4");
    assert_eq!(name(ClipSource::Monitor, None), "Monitor_2026-10-30_21-14-05.mp4");
    assert_eq!(name(lol(), Some(2)), "League of Legends_2026-10-30_21-14-05_2.mp4");
    let at = LocalTime { year: 2027, month: 1, day: 2, hour: 3, minute: 4, second: 9 };
    assert_eq!(clip_file_name("a", at, None), "a_2027-01-02_03-04-09.mp4");
    assert_eq!(name(ClipSource::App("a<b>c:d\"e/f\\g|h?i*j\tk".into()), None), "a_b_c_d_e_f_g_h_i_j_k_2026-10-30_21-14-05.mp4");
    assert_eq!(name(ClipSource::App("Pokémon é".into()), None), "Pokémon é_2026-10-30_21-14-05.mp4");
    assert_eq!(name(ClipSource::App(String::new()), None), "Clip_2026-10-30_21-14-05.mp4");
}

#[test]
fn the_remux_copies_from_stdin_and_never_overwrites() {
    let args = remux_args(Path::new("out dir/a.mp4"));
    let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
    let joined = args.join(" ");
    assert!(joined.contains("-f matroska -i pipe:0"), "{joined}");
    assert!(joined.contains("-c copy"), "{joined}");
    assert!(args.contains(&"-n"), "{joined}");
    assert_eq!(args.last(), Some(&"out dir/a.mp4"));
}

#[test]
fn the_result_line_is_cut_to_what_the_page_takes() {
    let dir = Path::new("Clips");
    let clip = |source: String| Clip { path: dir.join("x.mp4"), source, length: secs(7) };
    let line = |saved: &Saved| result_line(saved, dir).unwrap().1;
    let units = |text: &str| text.encode_utf16().count();
    // "Clip saved: " and ", 0:07" around the name.
    let fits = line(&Saved::Clips(vec![clip("x".repeat(282))]));
    assert_eq!(units(&fits), 300);
    assert!(fits.ends_with(", 0:07"), "exactly the limit stays whole");
    let cut = line(&Saved::Clips(vec![clip("x".repeat(283))]));
    assert_eq!(units(&cut), 300);
    assert!(cut.ends_with(", 0:…"), "{cut}");
    let many = line(&Saved::Clips((0..40).map(|n| clip(format!("{LOL} {n}"))).collect()));
    assert!(units(&many) <= 300 && many.starts_with("Clips saved: League of Legends 0, 0:07; "), "{many}");
    // Two UTF-16 units each, as the server counts: the cut never falls inside one.
    let wide = line(&Saved::Clips(vec![clip("𝄞".repeat(200))]));
    assert!(units(&wide) <= 300 && wide.ends_with('…'), "{wide}");
    let failed = line(&Saved::Failed("𝄞".repeat(200)));
    assert!(units(&failed) <= 300 && failed.starts_with("Failed: "), "{failed}");
}

/// Like `media`, with a keyframe every `every` ms (`advanced.keyframeSec` goes up to 10).
fn media_with_keyframes(to: u64, every: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for t in (0..to).step_by(100) {
        if t.is_multiple_of(every) {
            out.extend(cluster(t));
        }
        out.extend(simple(1, (t % every) as i16, t.is_multiple_of(every)));
        out.extend(simple(2, (t % every) as i16, true));
    }
    out
}

#[test]
fn the_overlap_of_a_long_keyframe_interval_counts_nothing_toward_the_five_seconds() {
    let dir = temp_dir();
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media_with_keyframes(18_000, 10_000)].concat());
    clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    assert_eq!(replay.held(), Duration::from_millis(7900), "the Overlap, from the keyframe at 10 s");
    let mut remux = FakeRemux::default();
    assert!(matches!(replay.save(&default(&dir), AT, &mut remux), Saved::NothingNew), "the stream stalled: all of it is saved already");
    feed.push(&inter(10_000, 18_500, 21_500));
    feed.push(&inter(10_000, 21_900, 21_900));
    assert!(matches!(replay.save(&default(&dir), AT, &mut remux), Saved::NothingNew), "4 s new");
    assert_eq!(remux.calls, 0);
    assert_eq!(replay.held(), Duration::from_millis(11_900), "nothing dropped");
    feed.push(&inter(10_000, 22_900, 22_900));
    let at = LocalTime { second: 30, ..AT };
    let saved = clips(replay.save(&default(&dir), at, &mut remux));
    assert_eq!(saved[0].length, Duration::from_millis(12_900));
    assert_eq!(blocks_of(&remux.inputs[0])[0], (10_000, 1, true));
}

#[test]
fn a_two_second_overlap_plus_three_seconds_new_is_nothing_new_and_five_is_a_clip() {
    let dir = temp_dir();
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 10_000)].concat());
    clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    feed.push(&media(10_000, 13_000));
    let mut remux = FakeRemux::default();
    assert!(matches!(replay.save(&default(&dir), AT, &mut remux), Saved::NothingNew), "3 s new");
    assert_eq!(remux.calls, 0);
    feed.push(&media(13_000, 15_000));
    let saved = clips(replay.save(&default(&dir), LocalTime { second: 30, ..AT }, &mut remux));
    assert_eq!(names(&saved), ["League of Legends_2026-10-30_21-14-30.mp4"]);
    assert_eq!(blocks_of(&remux.inputs[0])[0], (8000, 1, true));
}

#[test]
fn a_restart_after_a_save_with_a_little_new_content_left_gives_only_the_new_stretch() {
    let dir = temp_dir();
    let replay = Replay::new(secs(60));
    let mut feed = replay.start_stretch(lol());
    feed.push(&[head(), media(0, 9500)].concat());
    clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    feed.push(&media(9500, 11_000));
    replay.start_stretch(ClipSource::Monitor).push(&[head(), media(0, 6000)].concat());
    let saved = clips(replay.save(&default(&dir), LocalTime { second: 30, ..AT }, &mut FakeRemux::default()));
    assert_eq!(names(&saved), ["Monitor_2026-10-30_21-14-30.mp4"]);
    assert!(replay.held() <= secs(2), "the old stretch is gone: {:?}", replay.held());
}

#[test]
fn a_one_frame_stretch_between_two_long_ones_gives_no_clip_and_is_dropped() {
    let dir = temp_dir();
    let replay = replay_with(60, &[(lol(), 0, 6000), (ClipSource::Monitor, 0, 100), (lol(), 0, 6100)]);
    let saved = clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    assert_eq!(names(&saved), ["League of Legends_2026-10-30_21-14-05_1.mp4", "League of Legends_2026-10-30_21-14-05_2.mp4"]);
    assert!(replay.held() <= secs(2), "only the Overlap stays: {:?}", replay.held());
    let without = replay_with(60, &[(lol(), 0, 6000), (lol(), 0, 6100)]);
    clips(without.save(&default(&temp_dir()), AT, &mut FakeRemux::default()));
    assert_eq!(replay.held_bytes(), without.held_bytes(), "the one-frame stretch is gone, not just empty");
}

#[test]
fn a_running_stretch_with_three_seconds_new_is_neither_written_nor_dropped() {
    let dir = temp_dir();
    let replay = Replay::new(secs(120));
    replay.start_stretch(lol()).push(&[head(), media(0, 60_000)].concat());
    replay.start_stretch(ClipSource::Monitor).push(&[head(), media(0, 3000)].concat());
    let saved = clips(replay.save(&default(&dir), AT, &mut FakeRemux::default()));
    assert_eq!(names(&saved), ["League of Legends_2026-10-30_21-14-05.mp4"]);
    assert_eq!(replay.held(), Duration::from_millis(2900));
}

#[test]
fn the_message_gives_what_the_file_plays_and_the_window_leaves_the_hole_out() {
    let dir = temp_dir();
    let replay = Replay::new(secs(60));
    replay.start_stretch(lol()).push(&[head(), media(0, 6000), media(10_000, 14_000)].concat());
    assert_eq!(replay.held(), Duration::from_millis(9800), "5900 + 3900: the hole holds nothing");
    let saved = replay.save(&default(&dir), AT, &mut FakeRemux::default());
    assert_eq!(result_line(&saved, &dir), Some((true, "Clip saved: League of Legends, 0:14".into())), "13.9 s from first to last");
    assert_eq!(clips(saved)[0].length, Duration::from_millis(13_900));
}
