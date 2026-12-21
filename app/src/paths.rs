//! Where the app keeps its files on Windows (spec 3.1): %APPDATA%\screen-share.
use std::path::PathBuf;

/// %APPDATA%\screen-share\config.json; `SCREEN_SHARE_CONFIG` overrides it (development and tests).
pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SCREEN_SHARE_CONFIG") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("screen-share").join("config.json")
}

/// %LOCALAPPDATA%\Live6ix, where a release build unpacks its FFmpeg (`bin`) and the notices that go
/// with it (`notices`, issue #77); `SCREEN_SHARE_LOCAL` overrides it (development and tests).
pub fn local_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("SCREEN_SHARE_LOCAL") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Live6ix")
}

/// The Videos known folder's `Live6ix`, wherever the Broadcaster moved it; `SCREEN_SHARE_CLIPS` overrides it
/// (development and tests).
pub fn clips_dir() -> PathBuf {
    use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    if let Some(p) = std::env::var_os("SCREEN_SHARE_CLIPS") {
        return PathBuf::from(p);
    }
    let videos = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let path = p.to_string().ok().map(PathBuf::from);
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            path
        })
    };
    videos.unwrap_or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default().join("Videos")).join("Live6ix")
}

#[cfg(test)]
mod tests {
    #[test]
    fn clips_default_to_live6ix_in_the_videos_folder() {
        if std::env::var_os("SCREEN_SHARE_CLIPS").is_none() {
            let dir = super::clips_dir();
            assert!(dir.is_absolute() && dir.ends_with("Live6ix"), "{}", dir.display());
        }
    }
}
