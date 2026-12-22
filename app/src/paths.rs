//! Where the app keeps its files on Windows (spec 3.1): %APPDATA%\live6ix-open. Up to 0.8.0 that was
//! %APPDATA%\screen-share, which the closed live6ix's App also used: this one's writes dropped its invite.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// %APPDATA%\live6ix-open\config.json; `SCREEN_SHARE_CONFIG` overrides it (development and tests).
/// Chosen once per process, so the window's `window.json` and the session's config.json stay in one folder.
pub fn config_path() -> PathBuf {
    static CHOSEN: OnceLock<PathBuf> = OnceLock::new();
    CHOSEN
        .get_or_init(|| {
            let appdata = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
            choose(std::env::var_os("SCREEN_SHARE_CONFIG").map(PathBuf::from), &appdata)
        })
        .clone()
}

/// The override as given (it never migrates), else `own_config` under `appdata`.
fn choose(overridden: Option<PathBuf>, appdata: &Path) -> PathBuf {
    overridden.unwrap_or_else(|| own_config(appdata))
}

/// `appdata`\live6ix-open\config.json, first copying `appdata`\screen-share's config.json and window.json
/// there when it has no config.json yet. Copied, never moved: the closed
/// live6ix's App up to 0.5.5 reads that folder, and needs the invite this App's writes would drop. A copy
/// that fails keeps the old folder for this run, and the next run tries again.
fn own_config(appdata: &Path) -> PathBuf {
    let own = appdata.join("live6ix-open").join("config.json");
    let shared = appdata.join("screen-share").join("config.json");
    // An own file that can't be checked (Err) is left alone: copying could replace it.
    if own.try_exists().unwrap_or(true) || !shared.is_file() {
        return own;
    }
    match migrate(&shared, &own) {
        Ok(()) => own,
        Err(_) => shared,
    }
}

/// window.json first (its loss only costs the window's position), then config.json, whose arrival
/// marks the copy done. A raw copy, not `config::update`: no writer runs before `config_path` returns.
fn migrate(shared: &Path, own: &Path) -> std::io::Result<()> {
    if let Some(dir) = own.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let (window, own_window) = (shared.with_file_name("window.json"), own.with_file_name("window.json"));
    // A window.json already here (a first run closed at the invite prompt) is this App's own.
    if window.is_file() && !own_window.try_exists().unwrap_or(true) {
        let _ = copy_whole(&window, &own_window);
    }
    copy_whole(shared, own)
}

/// Through a temporary file and a rename, so `to` is either absent or whole.
fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    // Per process: two Apps started at once never share or delete each other's temporary file.
    let temporary = to.with_extension(format!("json.{}.copying", std::process::id()));
    let copied = std::fs::read(from).and_then(|bytes| std::fs::write(&temporary, bytes)).and_then(|()| std::fs::rename(&temporary, to));
    if copied.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    copied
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
    use super::*;

    #[test]
    fn clips_default_to_live6ix_in_the_videos_folder() {
        if std::env::var_os("SCREEN_SHARE_CLIPS").is_none() {
            let dir = super::clips_dir();
            assert!(dir.is_absolute() && dir.ends_with("Live6ix"), "{}", dir.display());
        }
    }

    /// A fresh stand-in for %APPDATA%, never the real one.
    fn appdata(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ss-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    const OLD: &[u8] = b"{\"invite\": \"abcdefghijklmnopqrstuvwxyz\"}";

    #[test]
    fn the_old_folders_files_are_copied_once_and_left_in_place() {
        let base = appdata("copied");
        let (old, old_window) = (base.join("screen-share").join("config.json"), base.join("screen-share").join("window.json"));
        put(&old, OLD);
        put(&old_window, b"[10, 20]");
        let path = own_config(&base);
        assert_eq!(path, base.join("live6ix-open").join("config.json"));
        assert_eq!(std::fs::read(&path).unwrap(), OLD, "the same bytes");
        assert_eq!(std::fs::read(base.join("live6ix-open").join("window.json")).unwrap(), b"[10, 20]", "window.json along");
        assert_eq!(std::fs::read(&old).unwrap(), OLD, "the old file stays for the other App");
        assert!(old_window.exists());
        let names: Vec<_> = std::fs::read_dir(base.join("live6ix-open")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 2, "no temporary file left: {names:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn without_a_window_json_only_config_json_is_copied() {
        let base = appdata("no-window");
        put(&base.join("screen-share").join("config.json"), OLD);
        let path = own_config(&base);
        assert_eq!(std::fs::read(&path).unwrap(), OLD);
        assert!(!base.join("live6ix-open").join("window.json").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_own_window_json_is_kept_while_config_json_is_copied() {
        let base = appdata("own-window");
        put(&base.join("screen-share").join("config.json"), OLD);
        put(&base.join("screen-share").join("window.json"), b"[10, 20]");
        let own_window = base.join("live6ix-open").join("window.json");
        put(&own_window, b"[30, 40]");
        let path = own_config(&base);
        assert_eq!(std::fs::read(&path).unwrap(), OLD);
        assert_eq!(std::fs::read(&own_window).unwrap(), b"[30, 40]", "this App's own position stays");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_own_config_json_ignores_the_old_folder() {
        let base = appdata("own");
        put(&base.join("screen-share").join("config.json"), OLD);
        put(&base.join("screen-share").join("window.json"), b"[10, 20]");
        let own = base.join("live6ix-open").join("config.json");
        put(&own, b"{}");
        assert_eq!(own_config(&base), own);
        assert_eq!(std::fs::read(&own).unwrap(), b"{}", "not overwritten");
        assert!(!base.join("live6ix-open").join("window.json").exists(), "nothing copied");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn with_neither_nothing_is_created() {
        let base = appdata("neither");
        assert_eq!(own_config(&base), base.join("live6ix-open").join("config.json"));
        assert!(!base.join("live6ix-open").exists(), "config::save makes the folder when it first writes");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_override_never_migrates() {
        let base = appdata("override");
        put(&base.join("screen-share").join("config.json"), OLD);
        let elsewhere = base.join("dev").join("config.json");
        assert_eq!(choose(Some(elsewhere.clone()), &base), elsewhere);
        assert!(!base.join("live6ix-open").exists() && !elsewhere.exists(), "nothing copied");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_failed_copy_keeps_the_old_folder_for_this_run() {
        let base = appdata("failed");
        let old = base.join("screen-share").join("config.json");
        put(&old, OLD);
        // A file where the new folder should be: create_dir_all fails.
        put(&base.join("live6ix-open"), b"");
        assert_eq!(own_config(&base), old);
        assert_eq!(std::fs::read(&old).unwrap(), OLD);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
