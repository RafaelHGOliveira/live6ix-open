//! `ffmpeg.exe` next to the App (ADR 0002, issue #35): a sibling in the App's own folder, wherever
//! the Release zip was unzipped. SCREEN_SHARE_FFMPEG comes before it, and a release build that
//! embeds FFmpeg unpacks its own only when neither is there (issue #77, the App's `bundled.rs`).
use std::path::{Path, PathBuf};

pub const FFMPEG: &str = "ffmpeg.exe";

/// What the Card says when a release build couldn't unpack its FFmpeg into `dir`.
pub fn unpack_failed(dir: &str, why: &str) -> String {
    format!("Live6ix couldn't unpack FFmpeg into {dir}: {why}. Check that the folder isn't read-only; if it keeps failing, your antivirus may be blocking it.")
}

/// The siblings that are not in `dir`, the App's folder, by file name.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing {
    pub dir: PathBuf,
    pub files: Vec<&'static str>,
}

/// What the Card says, naming each missing file.
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (names, verb) = match self.files[..] {
            [one] => (one.to_string(), "is"),
            _ => (self.files.join(" and "), "are"),
        };
        write!(f, "{names} {verb} missing from the App's folder ({}). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it.", self.dir.display())
    }
}

/// `ffmpeg.exe` in `dir`, the folder of the running exe. An override (the path SCREEN_SHARE_FFMPEG
/// names, for development and the e2e) stands in for it. A sibling is found only as a file.
pub fn find(dir: &Path, ffmpeg: Option<PathBuf>) -> Result<PathBuf, Missing> {
    let ffmpeg = ffmpeg.unwrap_or_else(|| dir.join(FFMPEG));
    if ffmpeg.is_file() { Ok(ffmpeg) } else { Err(Missing { dir: dir.to_path_buf(), files: vec![FFMPEG] }) }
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
        assert_eq!(missing, Missing { dir: dir.clone(), files: vec!["ffmpeg.exe"] });
        assert_eq!(missing.to_string(), format!("ffmpeg.exe is missing from the App's folder ({}). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it.", dir.display()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_named_like_the_sibling_is_not_one() {
        let dir = folder("dir");
        std::fs::create_dir(dir.join(FFMPEG)).unwrap();
        assert_eq!(find(&dir, None).unwrap_err().files, ["ffmpeg.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_override_stands_in_for_the_sibling_and_must_exist() {
        let dir = folder("override");
        let elsewhere = folder("override elsewhere");
        std::fs::write(elsewhere.join("my ffmpeg.exe"), b"exe").unwrap();
        assert_eq!(find(&dir, Some(elsewhere.join("my ffmpeg.exe"))), Ok(elsewhere.join("my ffmpeg.exe")));
        let missing = find(&dir, Some(elsewhere.join("no-ffmpeg.exe"))).unwrap_err();
        assert_eq!(missing.files, ["ffmpeg.exe"], "a wrong override is a missing sibling too");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&elsewhere).unwrap();
    }
}
