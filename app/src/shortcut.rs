//! First windowed run: offer a desktop shortcut when the app doesn't already live on the Desktop
//! (Rafael, 2026-10-11). main.rs asks once, whatever the answer (`AppConfig::desktop_shortcut_asked`).
use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW};
use windows::core::{HSTRING, Interface};

/// The shortcut's file on the Desktop.
pub const LINK_NAME: &str = "Live6ix.lnk";

/// Worth asking: the exe isn't on the Desktop and our shortcut isn't there yet.
pub fn should_offer(exe: &Path, desktop: &Path) -> bool {
    let on_desktop = exe.parent().is_some_and(|dir| same_dir(dir, desktop));
    !on_desktop && !desktop.join(LINK_NAME).exists()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
    }
}

/// The user's Desktop as Explorer shows it (OneDrive may have moved it).
pub fn desktop() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as *const _));
        path
    }
}

/// Writes `link` pointing at `target`, started in the target's folder. Its own COM apartment: run
/// it on a thread of its own.
pub fn create(link: &Path, target: &Path) -> windows::core::Result<()> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let made = (|| {
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(target.as_os_str()))?;
            if let Some(dir) = target.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
            }
            shell.SetDescription(&HSTRING::from("Live6ix: share your screen"))?;
            shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        made
    }
}

/// Asks, and makes the shortcut on yes. Blocking (a message box): call it off the async workers.
pub fn offer(exe: &Path) {
    let Some(desktop) = desktop() else { return };
    if !should_offer(exe, &desktop) {
        return;
    }
    let yes = unsafe {
        MessageBoxW(None, &HSTRING::from("Create a shortcut to Live6ix on the desktop?"), &HSTRING::from("Live6ix"), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND | MB_TOPMOST) == IDYES
    };
    if !yes {
        return;
    }
    let (link, target) = (desktop.join(LINK_NAME), exe.to_path_buf());
    if !matches!(std::thread::spawn(move || create(&link, &target)).join(), Ok(Ok(()))) {
        crate::ui::warn("Could not create the desktop shortcut.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shortcut-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn asks_only_when_the_exe_is_elsewhere_and_no_shortcut_is_there() {
        let desktop = temp("desktop");
        let downloads = temp("downloads");
        assert!(should_offer(&downloads.join("Live6ix.exe"), &desktop), "in Downloads, nothing on the Desktop");
        assert!(!should_offer(&desktop.join("Live6ix.exe"), &desktop), "already on the Desktop");
        let upper = PathBuf::from(desktop.to_string_lossy().to_uppercase());
        assert!(!should_offer(&upper.join("Live6ix.exe"), &desktop), "the same folder in other case");
        std::fs::write(desktop.join(LINK_NAME), b"x").unwrap();
        assert!(!should_offer(&downloads.join("Live6ix.exe"), &desktop), "our shortcut is there");
    }

    #[test]
    fn writes_a_shell_link() {
        let dir = temp("link");
        let target = dir.join("Live6ix.exe");
        std::fs::write(&target, b"MZ").unwrap();
        let link = dir.join(LINK_NAME);
        std::thread::spawn({
            let (link, target) = (link.clone(), target.clone());
            move || create(&link, &target)
        })
        .join()
        .unwrap()
        .unwrap();
        let bytes = std::fs::read(&link).unwrap();
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0], "a .lnk starts with its header size");
        assert!(desktop().is_some_and(|d| d.is_dir()), "the Desktop resolves");
    }
}
