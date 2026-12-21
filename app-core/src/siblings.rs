//! The FFmpeg outside the App. The Release zip holds no `ffmpeg.exe` (ADR 0007): the App it ships
//! carries FFmpeg inside itself and unpacks it (issue #77, the App's `bundled.rs`), and runs
//! another only when SCREEN_SHARE_FFMPEG names it. A build that carries none (a debug build) runs
//! the `ffmpeg.exe` next to it, a sibling in its own folder, as every build did under ADR 0002.
use std::path::{Path, PathBuf};

pub const FFMPEG: &str = "ffmpeg.exe";

/// What the Card says when a release build couldn't unpack its FFmpeg into `dir`.
pub fn unpack_failed(dir: &str, why: &str) -> String {
    format!("Live6ix couldn't unpack FFmpeg into {dir}: {why}. Check that the folder isn't read-only; if it keeps failing, your antivirus may be blocking it.")
}

/// The FFmpeg that is not where the App looked for it.
#[derive(Debug, Clone, PartialEq)]
pub enum Missing {
    /// The file SCREEN_SHARE_FFMPEG names.
    Named(PathBuf),
    /// `ffmpeg.exe` in this folder, the App's own, for a build that carries none.
    Sibling(PathBuf),
}

/// What the Card says.
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Missing::Named(path) => write!(f, "FFmpeg isn't at {}, the file SCREEN_SHARE_FFMPEG names. Point it at your ffmpeg.exe, or remove it to use the FFmpeg Live6ix carries.", path.display()),
            Missing::Sibling(dir) => write!(f, "{FFMPEG} is missing from the App's folder ({}), and this build of Live6ix carries none. Put one there, or name yours in SCREEN_SHARE_FFMPEG.", dir.display()),
        }
    }
}

/// The file `named` (the path SCREEN_SHARE_FFMPEG gives), else `ffmpeg.exe` in `dir`, the folder
/// of the running exe. Either is found only as a file.
pub fn find(dir: &Path, named: Option<PathBuf>) -> Result<PathBuf, Missing> {
    match named {
        Some(path) => if path.is_file() { Ok(path) } else { Err(Missing::Named(path)) },
        None => Some(dir.join(FFMPEG)).filter(|path| path.is_file()).ok_or_else(|| Missing::Sibling(dir.to_path_buf())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder whose path has spaces and non-ASCII characters, as an unzip can give.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("Live6ix sibling ção Zoë 日本 {name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_sibling_is_found_in_a_folder_with_spaces_and_non_ascii() {
        let dir = folder("found");
        std::fs::write(dir.join(FFMPEG), b"exe").unwrap();
        assert_eq!(find(&dir, None), Ok(dir.join("ffmpeg.exe")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_sibling_is_named() {
        let dir = folder("none");
        let missing = find(&dir, None).unwrap_err();
        assert_eq!(missing, Missing::Sibling(dir.clone()));
        assert_eq!(missing.to_string(), format!("ffmpeg.exe is missing from the App's folder ({}), and this build of Live6ix carries none. Put one there, or name yours in SCREEN_SHARE_FFMPEG.", dir.display()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_named_like_the_sibling_is_not_one() {
        let dir = folder("dir");
        std::fs::create_dir(dir.join(FFMPEG)).unwrap();
        assert_eq!(find(&dir, None), Err(Missing::Sibling(dir.clone())));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_named_file_stands_in_for_the_sibling_and_must_exist() {
        let dir = folder("override");
        let elsewhere = folder("override elsewhere");
        std::fs::write(elsewhere.join("my ffmpeg.exe"), b"exe").unwrap();
        std::fs::write(dir.join(FFMPEG), b"exe").unwrap();
        assert_eq!(find(&dir, Some(elsewhere.join("my ffmpeg.exe"))), Ok(elsewhere.join("my ffmpeg.exe")));
        let missing = find(&dir, Some(elsewhere.join("no-ffmpeg.exe"))).unwrap_err();
        assert_eq!(missing, Missing::Named(elsewhere.join("no-ffmpeg.exe")), "never the sibling in its place");
        assert_eq!(missing.to_string(), format!("FFmpeg isn't at {}, the file SCREEN_SHARE_FFMPEG names. Point it at your ffmpeg.exe, or remove it to use the FFmpeg Live6ix carries.", elsewhere.join("no-ffmpeg.exe").display()));
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&elsewhere).unwrap();
    }
}
