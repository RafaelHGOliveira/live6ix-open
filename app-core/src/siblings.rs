//! `ffmpeg.exe` and `mediamtx.exe` next to the App (ADR 0002, issue #35): siblings in the App's own
//! folder, wherever the Release zip was unzipped, with nothing embedded and nothing unpacked.
use std::path::{Path, PathBuf};

pub const FFMPEG: &str = "ffmpeg.exe";
pub const MEDIAMTX: &str = "mediamtx.exe";

/// Both siblings, found.
#[derive(Debug, Clone, PartialEq)]
pub struct Siblings {
    pub ffmpeg: PathBuf,
    pub mediamtx: PathBuf,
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

/// `ffmpeg.exe` and `mediamtx.exe` in `dir`, the folder of the running exe. An override (the path
/// SCREEN_SHARE_FFMPEG or SCREEN_SHARE_MEDIAMTX names, for development and the e2e) stands in for
/// its sibling. A sibling is found only as a file.
pub fn find(dir: &Path, ffmpeg: Option<PathBuf>, mediamtx: Option<PathBuf>) -> Result<Siblings, Missing> {
    let ffmpeg = ffmpeg.unwrap_or_else(|| dir.join(FFMPEG));
    let mediamtx = mediamtx.unwrap_or_else(|| dir.join(MEDIAMTX));
    let files: Vec<&'static str> = [(FFMPEG, &ffmpeg), (MEDIAMTX, &mediamtx)].into_iter().filter(|(_, p)| !p.is_file()).map(|(name, _)| name).collect();
    if files.is_empty() { Ok(Siblings { ffmpeg, mediamtx }) } else { Err(Missing { dir: dir.to_path_buf(), files }) }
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

    fn with(dir: &Path, files: &[&str]) {
        for f in files {
            std::fs::write(dir.join(f), b"exe").unwrap();
        }
    }

    #[test]
    fn both_siblings_are_found_in_a_folder_with_spaces_and_non_ascii() {
        let dir = folder("both");
        with(&dir, &[FFMPEG, MEDIAMTX]);
        assert_eq!(find(&dir, None, None), Ok(Siblings { ffmpeg: dir.join("ffmpeg.exe"), mediamtx: dir.join("mediamtx.exe") }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_missing_sibling_is_named() {
        let dir = folder("one");
        with(&dir, &[MEDIAMTX]);
        let missing = find(&dir, None, None).unwrap_err();
        assert_eq!(missing, Missing { dir: dir.clone(), files: vec!["ffmpeg.exe"] });
        assert_eq!(missing.to_string(), format!("ffmpeg.exe is missing from the App's folder ({}). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it.", dir.display()));
        std::fs::remove_file(dir.join(MEDIAMTX)).unwrap();
        with(&dir, &[FFMPEG]);
        assert_eq!(find(&dir, None, None).unwrap_err().files, ["mediamtx.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn both_missing_are_named_together() {
        let dir = folder("none");
        let missing = find(&dir, None, None).unwrap_err();
        assert_eq!(missing.files, ["ffmpeg.exe", "mediamtx.exe"]);
        assert!(missing.to_string().starts_with("ffmpeg.exe and mediamtx.exe are missing from the App's folder ("), "{missing}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_named_like_a_sibling_is_not_one() {
        let dir = folder("dir");
        std::fs::create_dir(dir.join(FFMPEG)).unwrap();
        with(&dir, &[MEDIAMTX]);
        assert_eq!(find(&dir, None, None).unwrap_err().files, ["ffmpeg.exe"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_override_stands_in_for_its_sibling_and_must_exist() {
        let dir = folder("override");
        let elsewhere = folder("override elsewhere");
        with(&elsewhere, &["my ffmpeg.exe"]);
        with(&dir, &[MEDIAMTX]);
        let found = find(&dir, Some(elsewhere.join("my ffmpeg.exe")), None).unwrap();
        assert_eq!(found, Siblings { ffmpeg: elsewhere.join("my ffmpeg.exe"), mediamtx: dir.join("mediamtx.exe") });
        let missing = find(&dir, None, Some(elsewhere.join("no-mediamtx.exe"))).unwrap_err();
        assert_eq!(missing.files, ["ffmpeg.exe", "mediamtx.exe"], "a wrong override is a missing sibling too");
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&elsewhere).unwrap();
    }
}
