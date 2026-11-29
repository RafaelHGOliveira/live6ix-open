//! The FFmpeg is our own build (tools/ffmpeg-app, app/ffmpeg/fetch.ps1).
//! Release builds carry ffmpeg.exe (and, built for Direct mode, mediamtx.exe) inside screen-share.exe and write each out once: a one-file app.
use std::path::{Path, PathBuf};

#[cfg(not(debug_assertions))]
pub static FFMPEG: Option<&[u8]> = Some(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/ffmpeg-app/ffmpeg.exe")));
#[cfg(debug_assertions)]
pub static FFMPEG: Option<&[u8]> = None;

/// Direct mode's MediaMTX v1.21.1 (spec 2026-10-08-direct-mode 3.1), the VPS version: only in a build
/// made with `MEDIAMTX_EMBED=<path>` (build.rs; publish-app.ps1 unless -NoDirect).
/// Without it there is no Direct in the inventory; development uses SCREEN_SHARE_MEDIAMTX.
#[cfg(embed_mediamtx)]
pub static MEDIAMTX: Option<&[u8]> = Some(include_bytes!(env!("MEDIAMTX_EMBED")));
#[cfg(not(embed_mediamtx))]
pub static MEDIAMTX: Option<&[u8]> = None;

/// Same content as `bytes`, compared in chunks (no need to hold a copy of the file).
fn same(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else { return false };
    if file.metadata().map(|m| m.len()).ok() != Some(bytes.len() as u64) {
        return false;
    }
    let mut file = std::io::BufReader::with_capacity(1 << 20, file);
    let mut chunk = vec![0u8; 1 << 20];
    for expected in bytes.chunks(chunk.len()) {
        let got = &mut chunk[..expected.len()];
        if file.read_exact(got).is_err() || got != expected {
            return false;
        }
    }
    true
}

/// Older copies (another app version) and leftovers of a killed write. One still running is in
/// use and simply stays.
fn remove_others(dir: &Path, keep: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name.starts_with(&format!("{prefix}-")) && (name.ends_with(".exe") || name.ends_with(".tmp"));
        if ours && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Writes `bytes` to `dir/<prefix>-<len>.exe` unless an identical file is already there.
pub fn extract(bytes: &[u8], dir: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    let path = dir.join(format!("{prefix}-{}.exe", bytes.len()));
    if !same(&path, bytes) {
        std::fs::create_dir_all(dir)?;
        // Written aside and renamed, so a half-written file is never taken as the real one.
        let tmp = dir.join(format!("{prefix}-{}.{}.tmp", bytes.len(), std::process::id()));
        std::fs::write(&tmp, bytes)?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            // A running copy cannot be replaced; fine if another instance already wrote the same bytes.
            if !same(&path, bytes) {
                return Err(e);
            }
        }
    }
    remove_others(dir, &path, prefix);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("screen-share-bundled-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn writes_the_file_when_missing() {
        let dir = scratch("missing");
        let path = extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        assert_eq!(path, dir.join("ffmpeg-12.exe"));
        assert_eq!(std::fs::read(&path).unwrap(), b"ffmpeg bytes");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leaves_an_identical_file_alone() {
        let dir = scratch("same");
        let path = extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rewrites_a_file_with_other_content() {
        let dir = scratch("other");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ffmpeg-12.exe"), b"broken bytes").unwrap();
        let path = extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"ffmpeg bytes");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left behind");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn same_length_different_content_is_rewritten() {
        let dir = scratch("same-length");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ffmpeg-12.exe"), b"ffmpeg bytez").unwrap();
        extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        assert_eq!(std::fs::read(dir.join("ffmpeg-12.exe")).unwrap(), b"ffmpeg bytes");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_copies_and_leftover_temporaries_are_removed() {
        let dir = scratch("cleanup");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ffmpeg-99.exe"), b"old version").unwrap();
        std::fs::write(dir.join("ffmpeg-12.4242.tmp"), b"killed write").unwrap();
        std::fs::write(dir.join("config.json"), b"{}").unwrap();
        extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["config.json", "ffmpeg-12.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_prefixes_live_side_by_side() {
        let dir = scratch("prefixes");
        let ffmpeg = extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        let mediamtx = extract(b"mediamtx bytes!", &dir, "mediamtx").unwrap();
        assert_eq!(mediamtx, dir.join("mediamtx-15.exe"));
        std::fs::write(dir.join("mediamtx-4242.yml"), "config").unwrap();
        extract(b"ffmpeg bytes", &dir, "ffmpeg").unwrap();
        extract(b"mediamtx bytes!", &dir, "mediamtx").unwrap();
        assert!(ffmpeg.exists() && mediamtx.exists(), "neither removes the other");
        assert!(dir.join("mediamtx-4242.yml").exists(), "a running Direct config is not an old binary");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
