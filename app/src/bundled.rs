//! The `ffmpeg.exe` a release build carries inside itself (issue #77): deflated by build.rs from
//! LIVE6IX_EMBED_FFMPEG, after its SHA-256 matched the pin, and unpacked here to a path that stays the
//! same across updates, `%LOCALAPPDATA%\Live6ix\bin\ffmpeg.exe` (so the Firewall's and an
//! antivirus's rules keep holding), with its SHA-256 beside it in `ffmpeg.exe.sha256`. The notices
//! that go with it (the App's license, the third-party notices, FFmpeg's LGPL and its source
//! pointer) are unpacked to `%LOCALAPPDATA%\Live6ix\notices\`. SCREEN_SHARE_FFMPEG comes first
//! (main.rs's `env`): the Broadcaster can always swap FFmpeg for their own build, as the LGPL asks.
//! An `ffmpeg.exe` beside the App is run only by a build that carries none (ADR 0007).
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// One deflated file.
pub struct File {
    pub name: &'static str,
    pub deflated: &'static [u8],
}

/// What a release build embeds: `ffmpeg.exe` deflated, its SHA-256, and its notices.
pub struct Bundle {
    pub ffmpeg: &'static [u8],
    pub sha256: &'static str,
    pub notices: &'static [File],
}

// `BUNDLE`: Some in a release build made with LIVE6IX_EMBED_FFMPEG, else None (build.rs).
include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

const FFMPEG: &str = screen_share_core::siblings::FFMPEG;
/// Before each of `unpack`'s tries: an antivirus holds a new file for a few hundred ms.
const WAITS: [Duration; 3] = [Duration::ZERO, Duration::from_millis(300), Duration::from_millis(700)];
/// A `.tmp` this old is of an unpack that was interrupted: one takes seconds.
const STALE: Duration = Duration::from_secs(600);

/// The FFmpeg the App runs: `wanted` (SCREEN_SHARE_FFMPEG), which must exist; else `bundle`'s,
/// unpacked into `local`'s `bin`, whatever sits beside the App; else, in a build with no `bundle`,
/// the sibling `ffmpeg.exe` in `exe_dir`. The error is what the Card says. `bundle`'s notices go into
/// `local`'s `notices` first, whichever FFmpeg runs and even when none can: the Release zip has no other
/// copy of them (ADR 0007).
pub fn ffmpeg(exe_dir: &Path, wanted: Option<PathBuf>, local: &Path, bundle: Option<&Bundle>) -> Result<PathBuf, String> {
    if let Some(bundle) = bundle {
        // The release's notes link their texts too; one that can't be written stops nothing.
        let _ = notices(&local.join("notices"), bundle.notices);
    }
    let Some(bundle) = bundle.filter(|_| wanted.is_none()) else {
        return screen_share_core::siblings::find(exe_dir, wanted).map_err(|missing| missing.to_string());
    };
    let bin = local.join("bin");
    unpack(&bin, FFMPEG, bundle.ffmpeg, bundle.sha256).map_err(|why| screen_share_core::siblings::unpack_failed(&bin.display().to_string(), &why))
}

/// `dir`'s `name`, the file whose deflated bytes are `deflated` and whose SHA-256 is `sha256`: left
/// as it is when it already has that hash, else written to `name.<pid>.<n>.tmp`, checked and renamed
/// into place. When a running copy holds `name` (Windows won't replace a running exe, but renames
/// it), it goes aside as `name.old` first. Each call first removes what an earlier run left behind:
/// a `.old` no longer running and a `.tmp` older than `STALE`. Another process unpacking at the same
/// time is not an error: whichever file ends in place is checked.
pub fn unpack(dir: &Path, name: &str, deflated: &[u8], sha256: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    clean(dir, name);
    let target = dir.join(name);
    if hash_of(&target).as_deref() == Some(sha256) {
        mark(dir, name, sha256);
        return Ok(target);
    }
    let mut bytes = Vec::new();
    flate2::read::DeflateDecoder::new(deflated).read_to_end(&mut bytes).map_err(|e| format!("the embedded {name} is damaged: {e}"))?;
    if hash(&bytes) != sha256 {
        return Err(format!("the embedded {name} is damaged"));
    }
    static N: AtomicU32 = AtomicU32::new(0);
    let tmp = dir.join(format!("{name}.{}.{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut error = String::new();
    for wait in WAITS {
        std::thread::sleep(wait);
        match place(dir, name, &tmp, &bytes, sha256) {
            Ok(()) => {
                mark(dir, name, sha256);
                return Ok(target);
            }
            // Another process may have put the same file in place meanwhile.
            Err(_) if hash_of(&target).as_deref() == Some(sha256) => {
                let _ = std::fs::remove_file(&tmp);
                mark(dir, name, sha256);
                return Ok(target);
            }
            Err(e) => error = e,
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(error)
}

/// `bytes` into `dir`'s `name` through `tmp`, setting a running copy aside. The `tmp` an earlier try
/// left whole is used again: a new one would have the antivirus start over.
fn place(dir: &Path, name: &str, tmp: &Path, bytes: &[u8], sha256: &str) -> Result<(), String> {
    let target = dir.join(name);
    let whole = || hash_of(tmp).as_deref() == Some(sha256);
    let written = if whole() {
        Ok(())
    } else {
        let _ = std::fs::remove_file(tmp);
        write(tmp, bytes)
    };
    let placed = written.and_then(|()| {
        if !whole() {
            return Err(std::io::Error::other(format!("{} didn't keep what was written", tmp.display())));
        }
        std::fs::rename(tmp, &target).or_else(|e| {
            if !target.exists() {
                return Err(e);
            }
            let old = dir.join(format!("{name}.old"));
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&target, &old)?;
            std::fs::rename(tmp, &target).inspect_err(|_| {
                let _ = std::fs::rename(&old, &target);
            })
        })
    });
    placed.map_err(|e| format!("{}: {e}", target.display()))
}

/// Removes, as far as it can, `name.old` (still held while that copy runs) and the `.tmp` of an
/// interrupted unpack: one older than `STALE`, as another copy of the App may be writing a newer one.
fn clean(dir: &Path, name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let interrupted = || entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > STALE));
        let stale = file == format!("{name}.old") || (file.starts_with(&format!("{name}.")) && file.ends_with(".tmp") && interrupted());
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `name.sha256` beside it, as sha256sum writes it, when it doesn't already say so.
fn mark(dir: &Path, name: &str, sha256: &str) {
    let marker = dir.join(format!("{name}.sha256"));
    let line = format!("{sha256}  {name}\n");
    if std::fs::read_to_string(&marker).ok().as_deref() != Some(line.as_str()) {
        let _ = std::fs::write(marker, line);
    }
}

/// Each notice into `dir`, rewritten only when it differs.
fn notices(dir: &Path, files: &[File]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for file in files {
        let mut bytes = Vec::new();
        flate2::read::DeflateDecoder::new(file.deflated).read_to_end(&mut bytes)?;
        let path = dir.join(file.name);
        if std::fs::read(&path).ok().as_deref() != Some(bytes.as_slice()) {
            std::fs::write(path, bytes)?;
        }
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn hash_of(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|bytes| hash(&bytes))
}

fn hash(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A fresh folder whose path has spaces and non-ASCII characters.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("Live6ix bundled ção Zoë 日本 {name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// An "ffmpeg.exe" of `size` bytes, deflated, with its SHA-256.
    fn payload(size: usize) -> (Vec<u8>, Vec<u8>, String) {
        let bytes: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
        let sha256 = hash(&bytes);
        (deflate(&bytes), bytes, sha256)
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_first_unpack_writes_the_file_and_its_marker_in_a_folder_with_spaces_and_non_ascii() {
        let local = folder("first");
        let dir = local.join("bin");
        let (deflated, bytes, sha256) = payload(300_000);
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(std::fs::read_to_string(dir.join("ffmpeg.exe.sha256")).unwrap(), format!("{sha256}  ffmpeg.exe\n"));
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.sha256"]);
        std::fs::remove_dir_all(&local).unwrap();
    }

    #[test]
    fn a_second_unpack_leaves_the_file_as_it_is() {
        let dir = folder("cached");
        let (deflated, bytes, sha256) = payload(300_000);
        unpack(&dir, "ffmpeg.exe", &deflated, &sha256).unwrap();
        let written = std::fs::metadata(dir.join("ffmpeg.exe")).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert_eq!(std::fs::metadata(dir.join("ffmpeg.exe")).unwrap().modified().unwrap(), written, "rewritten");
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_damaged_or_older_file_is_rewritten_even_when_the_marker_names_the_right_hash() {
        let dir = folder("damaged");
        let (deflated, bytes, sha256) = payload(300_000);
        unpack(&dir, "ffmpeg.exe", &deflated, &sha256).unwrap();
        let mut damaged = bytes.clone();
        damaged[1000] ^= 0xff;
        std::fs::write(dir.join("ffmpeg.exe"), &damaged).unwrap();
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        // An older version, cut short, and its marker.
        std::fs::write(dir.join("ffmpeg.exe"), &bytes[..1000]).unwrap();
        std::fs::write(dir.join("ffmpeg.exe.sha256"), "0000  ffmpeg.exe\n").unwrap();
        unpack(&dir, "ffmpeg.exe", &deflated, &sha256).unwrap();
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(std::fs::read_to_string(dir.join("ffmpeg.exe.sha256")).unwrap(), format!("{sha256}  ffmpeg.exe\n"));
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.sha256"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_embedded_copy_that_does_not_match_its_hash_is_refused() {
        let dir = folder("refused");
        let (deflated, _, _) = payload(1000);
        let wrong = "0".repeat(64);
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &wrong), Err("the embedded ffmpeg.exe is damaged".into()));
        assert!(unpack(&dir, "ffmpeg.exe", b"not deflate at all", &wrong).unwrap_err().starts_with("the embedded ffmpeg.exe is damaged"));
        assert!(!dir.join("ffmpeg.exe").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stale_tmp_and_old_files_are_removed_and_a_tmp_another_copy_is_writing_is_not() {
        let dir = folder("stale");
        let (deflated, _, sha256) = payload(1000);
        let long_ago = std::time::SystemTime::now() - 2 * STALE;
        std::fs::write(dir.join("ffmpeg.exe.old"), b"old").unwrap();
        for name in ["ffmpeg.exe.4294967295.0.tmp", "other.tmp"] {
            std::fs::File::create(dir.join(name)).unwrap().set_modified(long_ago).unwrap();
        }
        // Another process's, written just now.
        std::fs::write(dir.join("ffmpeg.exe.4294967294.0.tmp"), b"half").unwrap();
        unpack(&dir, "ffmpeg.exe", &deflated, &sha256).unwrap();
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.4294967294.0.tmp", "ffmpeg.exe.sha256", "other.tmp"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_held_for_a_moment_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("held");
        let (deflated, bytes, sha256) = payload(300_000);
        // The antivirus reads the older ffmpeg.exe, which nothing can rename or replace meanwhile.
        std::fs::write(dir.join("ffmpeg.exe"), b"older").unwrap();
        let share_read = 1; // FILE_SHARE_READ
        let held = std::fs::OpenOptions::new().read(true).share_mode(share_read).open(dir.join("ffmpeg.exe")).unwrap();
        let antivirus = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(held);
        });
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        antivirus.join().unwrap();
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.sha256"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The hold ends between the two calls, by no thread and no clock, and the `.tmp` has a time of long
    /// ago, which one written again would not.
    #[test]
    fn the_tmp_of_a_try_that_failed_is_the_file_the_next_one_puts_in_place() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("held tmp");
        let (_, bytes, sha256) = payload(300_000);
        let (tmp, target) = (dir.join("ffmpeg.exe.1.0.tmp"), dir.join("ffmpeg.exe"));
        // Written whole and still held: anyone can read it, nobody can rename or remove it.
        let share_read = 1; // FILE_SHARE_READ
        let mut held = std::fs::OpenOptions::new().write(true).create_new(true).share_mode(share_read).open(&tmp).unwrap();
        held.write_all(&bytes).unwrap();
        held.set_modified(std::time::SystemTime::now() - 2 * STALE).unwrap();
        let written = std::fs::metadata(&tmp).unwrap().modified().unwrap();
        assert!(place(&dir, "ffmpeg.exe", &tmp, &bytes, &sha256).is_err(), "the .tmp isn't held");
        assert_eq!(leftovers(&dir), ["ffmpeg.exe.1.0.tmp"]);
        drop(held);
        let mut placed = place(&dir, "ffmpeg.exe", &tmp, &bytes, &sha256);
        // This PC's own antivirus may be reading it by now.
        for _ in 0..50 {
            if placed.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            placed = place(&dir, "ffmpeg.exe", &tmp, &bytes, &sha256);
        }
        assert_eq!(placed, Ok(()));
        assert_eq!(std::fs::metadata(&target).unwrap().modified().unwrap(), written, "written again");
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        assert_eq!(leftovers(&dir), ["ffmpeg.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn concurrent_unpacks_all_end_with_the_same_file_in_place() {
        let dir = folder("concurrent");
        let (deflated, bytes, sha256) = payload(2_000_000);
        let results: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..8).map(|_| s.spawn(|| unpack(&dir, "ffmpeg.exe", &deflated, &sha256))).collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for r in results {
            assert_eq!(r, Ok(dir.join("ffmpeg.exe")));
        }
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.sha256"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Not a test: the running copy `a_running_copy_is_set_aside_and_removed_once_it_exits` starts.
    #[test]
    #[ignore]
    fn running_copy() {
        if std::env::var_os("BUNDLED_RUNNING_COPY").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }

    #[test]
    fn a_running_copy_is_set_aside_and_removed_once_it_exits() {
        let dir = folder("running");
        let (deflated, bytes, sha256) = payload(300_000);
        // An older ffmpeg.exe that is running: this test binary, waiting.
        std::fs::copy(std::env::current_exe().unwrap(), dir.join("ffmpeg.exe")).unwrap();
        let mut running = Command::new(dir.join("ffmpeg.exe"))
            .args(["--ignored", "--exact", "bundled::tests::running_copy"])
            .env("BUNDLED_RUNNING_COPY", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(std::fs::remove_file(dir.join("ffmpeg.exe")).is_err(), "the copy isn't running");
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert_eq!(std::fs::read(dir.join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.old", "ffmpeg.exe.sha256"], "the running copy goes aside");
        // While it still runs, the .old stays and nothing fails.
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert!(dir.join("ffmpeg.exe.old").exists());
        running.kill().unwrap();
        running.wait().unwrap();
        assert_eq!(unpack(&dir, "ffmpeg.exe", &deflated, &sha256), Ok(dir.join("ffmpeg.exe")));
        assert_eq!(leftovers(&dir), ["ffmpeg.exe", "ffmpeg.exe.sha256"], "the .old is gone once it stopped");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn bundle() -> (Bundle, Vec<u8>) {
        let (deflated, bytes, sha256) = payload(1000);
        let notice = File { name: "FFMPEG-LICENSE.txt", deflated: deflate(b"LGPL").leak() };
        (Bundle { ffmpeg: deflated.leak(), sha256: sha256.leak(), notices: vec![notice].leak() }, bytes)
    }

    #[test]
    fn screen_share_ffmpeg_comes_before_the_embedded_one_and_the_sibling_is_for_a_build_without_one() {
        let exe_dir = folder("order app");
        let local = folder("order local");
        let elsewhere = folder("order elsewhere");
        let (bundle, bytes) = bundle();
        std::fs::write(elsewhere.join("my ffmpeg.exe"), b"mine").unwrap();
        std::fs::write(exe_dir.join("ffmpeg.exe"), b"sibling").unwrap();
        // SCREEN_SHARE_FFMPEG first, even with a sibling and an embedded one.
        assert_eq!(ffmpeg(&exe_dir, Some(elsewhere.join("my ffmpeg.exe")), &local, Some(&bundle)), Ok(elsewhere.join("my ffmpeg.exe")));
        // A wrong one is an error, never the embedded one or the sibling in its place.
        assert_eq!(ffmpeg(&exe_dir, Some(elsewhere.join("none.exe")), &local, Some(&bundle)).unwrap_err(), screen_share_core::siblings::find(&exe_dir, Some(elsewhere.join("none.exe"))).unwrap_err().to_string());
        assert!(!local.join("bin").exists(), "no FFmpeg unpacked while an override is there");
        assert_eq!(std::fs::read(local.join("notices").join("FFMPEG-LICENSE.txt")).unwrap(), b"LGPL", "but the notices are");
        std::fs::remove_dir_all(local.join("notices")).unwrap();
        // Then the embedded one, with its notices: an ffmpeg.exe beside the App is not run.
        assert_eq!(ffmpeg(&exe_dir, None, &local, Some(&bundle)), Ok(local.join("bin").join("ffmpeg.exe")));
        assert_eq!(std::fs::read(local.join("bin").join("ffmpeg.exe")).unwrap(), bytes);
        assert_eq!(std::fs::read(local.join("notices").join("FFMPEG-LICENSE.txt")).unwrap(), b"LGPL");
        assert_eq!(std::fs::read(exe_dir.join("ffmpeg.exe")).unwrap(), b"sibling", "and is left as it is");
        // A build without one runs the sibling, and names it when it is missing.
        assert_eq!(ffmpeg(&exe_dir, None, &local, None), Ok(exe_dir.join("ffmpeg.exe")));
        std::fs::remove_file(exe_dir.join("ffmpeg.exe")).unwrap();
        assert_eq!(ffmpeg(&exe_dir, None, &local, None).unwrap_err(), screen_share_core::siblings::find(&exe_dir, None).unwrap_err().to_string());
        for dir in [exe_dir, local, elsewhere] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_the_unpack_error() {
        let exe_dir = folder("unwritable app");
        let local = folder("unwritable local");
        std::fs::write(local.join("bin"), b"a file where the folder goes").unwrap();
        let (bundle, _) = bundle();
        let error = ffmpeg(&exe_dir, None, &local, Some(&bundle)).unwrap_err();
        assert!(error.starts_with(&format!("Live6ix couldn't unpack FFmpeg into {}: ", local.join("bin").display())), "{error}");
        assert_eq!(std::fs::read(local.join("notices").join("FFMPEG-LICENSE.txt")).unwrap(), b"LGPL", "the notices are there all the same");
        for dir in [exe_dir, local] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn notices_are_written_and_rewritten_only_when_they_differ() {
        let dir = folder("notices");
        let deflated = deflate(b"LGPL");
        let files = [File { name: "FFMPEG-LICENSE.txt", deflated: deflated.leak() }];
        notices(&dir, &files).unwrap();
        assert_eq!(std::fs::read(dir.join("FFMPEG-LICENSE.txt")).unwrap(), b"LGPL");
        std::fs::write(dir.join("FFMPEG-LICENSE.txt"), b"edited").unwrap();
        notices(&dir, &files).unwrap();
        assert_eq!(std::fs::read(dir.join("FFMPEG-LICENSE.txt")).unwrap(), b"LGPL");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
