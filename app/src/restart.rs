//! Swap and restart on Windows (spec 2026-10-07-auto-update-design.md, 4.4). The OS-neutral part
//! is `update.rs`; app-macos has its own `restart.rs` with the same interface.
use crate::update::{Failed, UPDATED_FROM, old_path};
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::System::Console::{GetConsoleWindow, SetConsoleCtrlHandler};

/// The manifest this OS reads: `version-windows.json`.
pub const OS: &str = "windows";
/// The exe's name up to 0.4.x. An update keeps the running exe's name, so those copies get the new
/// build as screen-share.exe and `rename_legacy` gives it the current name.
const LEGACY_NAME: &str = "screen-share.exe";
/// `[[bin]]` in Cargo.toml.
const NAME: &str = "Live6ix.exe";

/// The running exe from screen-share.exe to Live6ix.exe in the same folder (Windows renames a
/// running exe), and the old name's `.old` from the update that got here. Some(new path) when it
/// renamed; a Live6ix.exe already there, or a failed rename, leaves the exe as it is.
pub fn rename_legacy(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let _ = std::fs::remove_file(old_path(&dir.join(LEGACY_NAME)));
    if !exe.file_name()?.eq_ignore_ascii_case(LEGACY_NAME) {
        return None;
    }
    let renamed = dir.join(NAME);
    if renamed.exists() {
        return None;
    }
    std::fs::rename(exe, &renamed).ok()?;
    Some(renamed)
}

/// Swaps `new` in and restarts into it. Returns only on failure; otherwise the process exits.
pub fn apply(exe: &Path, new: &Path) -> Failed {
    if let Err(e) = swap(exe, new) {
        return e;
    }
    restart(exe)
}

/// The running exe to `.old` (Windows renames a running exe but won't overwrite it), then the
/// download into its place; if that fails, `.old` goes back.
pub fn swap(exe: &Path, new: &Path) -> Result<(), Failed> {
    let old = old_path(exe);
    std::fs::rename(exe, &old).map_err(|e| Failed::Untouched(e.to_string()))?;
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(Failed::Untouched(e.to_string()));
    }
    Ok(())
}

/// Starts the new exe with the same arguments and standard handles. Window mode leaves at once:
/// the new window replaces this one. Headless waits and exits with the child's code, so whoever
/// started the app (a terminal, the e2e, an agent) keeps one process for the app's whole life, and
/// the child's AttachConsole(ATTACH_PARENT_PROCESS) finds a live parent.
pub fn restart(exe: &Path) -> Failed {
    let mut command = Command::new(exe);
    command.args(std::env::args_os().skip(1)).env(UPDATED_FROM, env!("CARGO_PKG_VERSION"));
    // The child inherits the console's handles but not the console: it must attach for Ctrl+C
    // and closing the terminal to reach its handler (console::attach).
    if unsafe { !GetConsoleWindow().is_invalid() } {
        command.env(crate::console::ATTACH_CONSOLE, "1");
    }
    let spawned = command.spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return Failed::Swapped(e.to_string()),
    };
    if crate::ui::windowed() {
        std::process::exit(0);
    }
    unsafe {
        // Ctrl+C and closing the console are the child's to handle (it sends `end`).
        let _ = SetConsoleCtrlHandler(None, true);
    }
    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::{Failed, old_path};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;

    /// `a.exe` with "old" and `a.exe.1.new` with "new" in a fresh folder.
    fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("screen-share-restart-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("a.exe"), dir.join("a.exe.1.new"));
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        (dir, exe, new)
    }

    fn read(p: &std::path::Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn swap_moves_the_exe_aside_and_the_download_in() {
        let (dir, exe, new) = setup("swap");
        swap(&exe, &new).unwrap();
        assert_eq!((read(&exe).as_str(), read(&old_path(&exe)).as_str()), ("new", "old"));
        assert!(!new.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stale_old_is_replaced() {
        let (dir, exe, new) = setup("stale");
        std::fs::write(old_path(&exe), "stale").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(read(&old_path(&exe)), "old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_old_still_in_use_fails_with_the_exe_untouched() {
        let (dir, exe, new) = setup("locked");
        std::fs::write(old_path(&exe), "running").unwrap();
        // An .old still running can't be replaced; no FILE_SHARE_DELETE plays that part here.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1 /* FILE_SHARE_READ */).open(old_path(&exe)).unwrap();
        assert!(matches!(swap(&exe, &new), Err(Failed::Untouched(_))));
        assert_eq!(read(&exe), "old");
        drop(lock);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_download_rolls_back() {
        // Also the case of another instance's cleanup deleting this one's .new (spec 4.4).
        let (dir, exe, new) = setup("rollback");
        std::fs::remove_file(&new).unwrap();
        assert!(matches!(swap(&exe, &new), Err(Failed::Untouched(_))));
        assert_eq!(read(&exe), "old");
        assert!(!old_path(&exe).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_restart_that_cannot_spawn_keeps_the_swap() {
        let (dir, exe, new) = setup("spawn");
        swap(&exe, &new).unwrap();
        // "new" is text, not a program: CreateProcess fails and restart returns instead of exiting.
        assert!(matches!(restart(&exe), Failed::Swapped(_)));
        assert_eq!((read(&exe).as_str(), read(&old_path(&exe)).as_str()), ("new", "old"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_legacy_exe_takes_the_new_name_and_its_old_goes() {
        let (dir, _, _) = setup("legacy");
        let legacy = dir.join("Screen-Share.exe");
        std::fs::write(&legacy, "app").unwrap();
        std::fs::write(dir.join("screen-share.exe.old"), "previous").unwrap();
        assert_eq!(rename_legacy(&legacy), Some(dir.join("Live6ix.exe")));
        assert_eq!(read(&dir.join("Live6ix.exe")), "app");
        assert!(!legacy.exists() && !dir.join("screen-share.exe.old").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_legacy_exe_beside_a_live6ix_stays() {
        let (dir, _, _) = setup("legacy-both");
        let legacy = dir.join("screen-share.exe");
        std::fs::write(&legacy, "app").unwrap();
        std::fs::write(dir.join("Live6ix.exe"), "other").unwrap();
        assert_eq!(rename_legacy(&legacy), None);
        assert_eq!((read(&legacy).as_str(), read(&dir.join("Live6ix.exe")).as_str()), ("app", "other"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn live6ix_is_left_alone_but_clears_a_legacy_old() {
        let (dir, _, _) = setup("current");
        let exe = dir.join("Live6ix.exe");
        std::fs::write(&exe, "app").unwrap();
        std::fs::write(dir.join("screen-share.exe.old"), "previous").unwrap();
        assert_eq!(rename_legacy(&exe), None);
        assert_eq!(read(&exe), "app");
        assert!(!dir.join("screen-share.exe.old").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
