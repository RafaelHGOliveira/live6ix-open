//! Console: Ctrl handler (spec 3.1), invite prompt and opening the browser.
use crate::config::normalize_invite;
use std::sync::{Mutex, OnceLock, mpsc as std_mpsc};
use std::time::Duration;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BOOL, HSTRING, w};

struct Shutdown {
    request: tokio::sync::mpsc::UnboundedSender<()>,
    done: Mutex<std_mpsc::Receiver<()>>,
}

static SHUTDOWN: OnceLock<Shutdown> = OnceLock::new();

/// Ctrl+C, Ctrl+Break and closing the console (~5 s budget) ask main to send `end`. The
/// handler waits up to 4 s for main to confirm on the returned sender, then exits; the Job
/// Object takes FFmpeg with it.
pub fn install() -> (tokio::sync::mpsc::UnboundedReceiver<()>, std_mpsc::Sender<()>) {
    let (request, requests) = tokio::sync::mpsc::unbounded_channel();
    let (done, done_receiver) = std_mpsc::channel();
    let _ = SHUTDOWN.set(Shutdown { request, done: Mutex::new(done_receiver) });
    unsafe {
        // In window mode there is no console and nothing to handle; the window's End does the same.
        let _ = SetConsoleCtrlHandler(Some(handler), true);
    }
    (requests, done)
}

unsafe extern "system" fn handler(_kind: u32) -> BOOL {
    end_and_wait();
    std::process::exit(0);
}

/// Asks main to send `end` and waits up to 4 s for it to confirm (the Ctrl handler, and the
/// window's End stream).
pub fn end_and_wait() {
    if let Some(s) = SHUTDOWN.get() {
        let _ = s.request.send(());
        let _ = s.done.lock().unwrap().recv_timeout(Duration::from_secs(4));
    }
}

/// A double-clicked console closes on exit: unasked exits wait for Enter so the reason can be read.
pub fn pause() {
    println!();
    crate::ui::prompt("Press Enter to close.");
    let _ = crate::headless::stdin().next_line();
}

/// Text mode under the windows subsystem (spec 2026-10-06-app-window-design.md, 3): started from
/// a terminal with no redirection there are no handles, so borrow the terminal's console.
/// Redirected or piped handles (the e2e, `> file`, `| ffplay`) are kept as they are, unless the
/// updater restarted this process from a terminal (`ATTACH_CONSOLE`, set by restart.rs).
pub fn attach() {
    let asked = std::env::var_os(ATTACH_CONSOLE).is_some();
    unsafe {
        // Called first in main, before any other thread: nothing this app starts inherits it.
        std::env::remove_var(ATTACH_CONSOLE);
        let has_stdout = GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.0.is_null() && !h.is_invalid());
        if wants_console(has_stdout, asked) {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Set by the updater's restart when the old process had a console (auto-update spec 4.4).
pub const ATTACH_CONSOLE: &str = "SCREEN_SHARE_ATTACH_CONSOLE";

fn wants_console(has_stdout: bool, asked: bool) -> bool {
    !has_stdout || asked
}

/// Blocking: call through spawn_blocking. The line comes from the one stdin reader (spec
/// 2026-10-10-app-host-window 6), which also feeds the session's commands.
pub fn prompt_invite() -> String {
    loop {
        crate::ui::prompt("Invite:");
        let Some(line) = crate::headless::stdin().next_line() else { std::process::exit(1) };
        if let Some(invite) = normalize_invite(&line) {
            return invite;
        }
        crate::ui::warn("That doesn't look like an invite (26 letters and digits 2-7).");
    }
}

pub fn open_browser(url: &str) {
    // Debug builds can skip it, for automated runs that must not pop a window.
    #[cfg(debug_assertions)]
    if std::env::var_os("SCREEN_SHARE_NO_BROWSER").is_some() {
        return;
    }
    // Elevated (a release build), ShellExecute would start the browser elevated too.
    if crate::priority::elevated() {
        match through_explorer(url) {
            Ok(()) => return,
            Err(e) => eprintln!("browser: Explorer didn't open the link ({e}); opening it elevated"),
        }
    }
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

/// The desktop's Explorer opens `file` (its `Shell.Application`, IShellDispatch2::ShellExecute),
/// so it runs as the signed-in user, unelevated ("How can I launch an unelevated process from my
/// elevated process", The Old New Thing, 2013-11-18). On its own STA thread, whatever COM state the
/// caller's thread has.
fn through_explorer(file: &str) -> windows::core::Result<()> {
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows};
    use windows::core::{BSTR, Interface};
    let file = file.to_string();
    let opened = std::thread::spawn(move || unsafe {
        let file = BSTR::from(file.as_str());
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let opened = (|| {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let none = VARIANT::default();
            let mut hwnd = 0;
            let desktop = windows.FindWindowSW(&none, &none, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
            let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
            // The view's background object comes as IDispatch only (asking for the dual: E_NOINTERFACE).
            let view: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
            view.cast::<IShellFolderViewDual>()?.Application()?.cast::<IShellDispatch2>()?.ShellExecute(&file, &none, &none, &none, &none)
        })();
        CoUninitialize();
        opened
    });
    opened.join().unwrap_or_else(|_| Err(E_FAIL.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attaches_without_handles_or_when_the_updater_asks() {
        assert!(wants_console(false, false), "a bare terminal start has no handles");
        assert!(!wants_console(true, false), "pipes and files are kept as they are");
        // The process restarted by the updater inherits the parent's console handles but is not
        // attached to the console: without attaching, Ctrl+C and closing it never reach the handler.
        assert!(wants_console(true, true));
    }

    /// `cargo test -- --ignored explorer`: Explorer runs a script (wscript, hidden) that writes its
    /// `whoami /groups`, the path an elevated app opens the browser through. From an elevated
    /// terminal this is the check that the browser isn't elevated: medium integrity, S-1-16-8192.
    #[test]
    #[ignore]
    fn explorer_runs_what_it_is_handed_unelevated() {
        let dir = std::env::temp_dir().join(format!("screen-share-explorer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (script, mark) = (dir.join("mark.vbs"), dir.join("mark.txt"));
        std::fs::write(&script, format!("CreateObject(\"WScript.Shell\").Run \"cmd /c whoami /groups > \"\"{}\"\"\", 0, True", mark.display())).unwrap();
        assert_eq!(through_explorer(&script.to_string_lossy()), Ok(()));
        let start = std::time::Instant::now();
        let mut groups = String::new();
        while !groups.contains("S-1-16-") && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(100));
            groups = std::fs::read(&mark).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        }
        assert!(groups.contains("S-1-16-8192"), "Explorer never ran {}, or not at medium integrity: {groups}", script.display());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
