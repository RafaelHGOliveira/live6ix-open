//! The native folder picker (issue #51): the shell's Open dialog in folder mode. Only the App can open
//! it (a web page can't get a real path). No test here: an agent can't click it, Rafael checks it by hand.
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SetForegroundWindow, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP};
use windows::core::{HSTRING, w};

/// Blocks until the Broadcaster answers; `None` for a cancel or a dialog that couldn't open. On a thread
/// that has nothing else on COM: the caller's own.
pub fn pick(start: &Path) -> Option<PathBuf> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok().ok()?;
        let picked = show(start);
        CoUninitialize();
        picked
    }
}

unsafe fn show(start: &Path) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetOptions(dialog.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST).ok()?;
        let _ = dialog.SetTitle(w!("Choose where Clips go"));
        // A folder that isn't there (the default before the first save): the dialog picks its own.
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start.as_os_str()), None) {
            let _ = dialog.SetFolder(&item);
        }
        let owner = topmost_owner();
        let shown = dialog.Show(owner);
        if let Some(owner) = owner {
            let _ = DestroyWindow(owner);
        }
        shown.ok()?; // ERROR_CANCELLED for a cancel
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as *const _));
        path
    }
}

/// The click came from the browser, so Windows won't let this process take the foreground: without a
/// topmost owner the dialog can open behind the browser, which is waiting on it. Hidden; what it owns is
/// topmost with it. None: the dialog opens with no owner.
unsafe fn topmost_owner() -> Option<HWND> {
    unsafe {
        let owner = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("STATIC"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None).ok()?;
        let _ = SetForegroundWindow(owner);
        Some(owner)
    }
}
