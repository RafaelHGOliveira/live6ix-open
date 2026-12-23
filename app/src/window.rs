//! The window (spec 2026-10-06-app-window-design.md): Slint's event loop on the main thread, the
//! core on its own. `View` holds the state; this file only moves it in and out of Slint.
use crate::view::{self, Close, Event, View};
pub use screen_share_core::window::AppWindow;
use screen_share_core::window::show;
use slint::ComponentHandle;
use crate::transmitter::KILL_WAIT;
use crate::{console, paths, replay, ui, update};
use std::any::Any;
use std::cell::RefCell;
use std::fs::File;
use std::os::windows::io::IntoRawHandle;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, mpsc as std_mpsc};
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetUpdateRect, MONITOR_DEFAULTTONULL, MonitorFromPoint};
use windows::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::WM_PAINT;

/// Threads whose panic doesn't end the window: the audio probe and the captures catch their own, and
/// a chime player's loses one chime.
pub const SURVIVABLE: [&str; 3] = [crate::audio::engine::PROBE_THREAD, crate::audio::engine::CAPTURE_THREAD, crate::chime::THREAD];

/// Whether a panic on `thread` ends the window: not on a survivable thread, and not in the media hub's
/// tasks, whose supervisor starts them again and has the session warn (`media::supervise`).
fn fatal_panic(thread: Option<&str>) -> bool {
    !crate::media::in_supervised_task() && view::panic_is_fatal(thread, &SURVIVABLE)
}

/// Clipboard format for UTF-16 text.
const CF_UNICODETEXT: u32 = 13;
/// The window's HWND once winit made it (0 before): the clipboard's owner for `copy_text`.
static OWNER: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    // The position `save_position` last wrote, so a still window costs no disk write.
    static SAVED: std::cell::Cell<Option<(i32, i32)>> = const { std::cell::Cell::new(None) };
    // Lives on the event loop thread; every change goes through `update`.
    static VIEW: RefCell<View> = RefCell::new(View::default());
    // The window `on_paint` repaints; set once its HWND is subclassed.
    static PAINTED: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
}

/// Runs `core` on its own thread and the window on this one; returns `core`'s exit code.
pub fn run(core: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    if !cfg!(debug_assertions) {
        log_to_file();
    }
    let app = AppWindow::new().expect("window");
    app.set_window_title("Live6ix".into());
    let (update_tx, update_rx) = std_mpsc::channel::<bool>();

    let weak = app.as_weak();
    ui::use_window(ui::Window {
        send: Box::new(move |event: Event| {
            let _ = weak.upgrade_in_event_loop(move |app| update(&app, |v| v.apply(event)));
        }),
        updates: Mutex::new(update_rx),
    });

    // Any thread or task, not only run(): the End screen instead of a frozen status (spec 5).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let text = payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned()).unwrap_or_default();
        if fatal_panic(std::thread::current().name()) {
            ui::fatal(&view::panic_message(&text));
        }
        if cfg!(debug_assertions) {
            default_hook(info);
        } else {
            let at = info.location().map(|l| l.to_string()).unwrap_or_default();
            eprintln!("{}", panic_line(std::thread::current().name(), &at, payload));
        }
    }));

    let weak = app.as_weak();
    app.on_answer_update(move |yes| {
        update(&weak.unwrap(), View::answer_update);
        let _ = update_tx.send(yes);
    });
    // The text leaves the borrow before any Win32 call that can pump messages.
    let weak = app.as_weak();
    app.on_copy_viewer(move || copy(weak.upgrade().and_then(|a| hwnd(&a)), &VIEW.with_borrow(|v| v.viewer.clone())));
    let weak = app.as_weak();
    app.on_copy_host(move || copy(weak.upgrade().and_then(|a| hwnd(&a)), &VIEW.with_borrow(|v| v.host.clone())));
    app.on_open_host(|| {
        let host = VIEW.with_borrow(|v| v.host.clone());
        if !host.is_empty() {
            console::open_browser(&host);
        }
    });
    let weak = app.as_weak();
    app.on_keep_streaming(move || update(&weak.unwrap(), View::keep_streaming));
    let weak = app.as_weak();
    app.on_end_stream(move || {
        update(&weak.unwrap(), View::end_stream);
        end();
    });
    let weak = app.as_weak();
    app.on_close_end(move || {
        save_position(&weak.unwrap());
        let _ = slint::quit_event_loop();
    });
    let weak = app.as_weak();
    app.window().on_close_requested(move || {
        save_position(&weak.unwrap());
        let mut close = Close::Wait;
        update(&weak.unwrap(), |v| close = v.close_requested());
        match close {
            Close::Exit => leave(),
            Close::End => end(),
            Close::Confirm | Close::Wait => {}
        }
        slint::CloseRequestResponse::KeepWindowShown
    });

    restore_position(&app);
    app.show().expect("show window");
    remember_window(app.as_weak(), 40);
    // Closing isn't the only way out (the updater restarts the app, End stream exits, a crash): the
    // position is also saved when it changes, so the next run opens where this one was.
    let saver = slint::Timer::default();
    let weak = app.as_weak();
    saver.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || {
        if let Some(app) = weak.upgrade() {
            save_position(&app);
        }
    });

    let weak = app.as_weak();
    let core = std::thread::Builder::new()
        .name("core".into())
        .spawn(move || {
            let code = core();
            let _ = weak.upgrade_in_event_loop(|_| {
                if VIEW.with_borrow(View::core_finished) {
                    let _ = slint::quit_event_loop();
                }
            });
            code
        })
        .expect("core thread");
    slint::run_event_loop().expect("event loop");
    replay::wait_for_saves(); // the End screen's Close, with a Clip still being saved
    // A panic elsewhere can leave the core waiting forever: Close must not wait for it.
    if core.is_finished() { core.join().unwrap_or(ExitCode::FAILURE) } else { ExitCode::FAILURE }
}

/// The window has no console, so what the App prints to stderr (`eprintln!`) goes to a file a person
/// can send, `live6ix.log` beside config.json. Release builds only. Nothing printed there may name a
/// link, the Link secret, the room key, a token, a Viewer's name or address, or a window's title.
/// stdout, which carries the links in a terminal, stays closed.
fn log_to_file() {
    let updated = std::env::var_os(update::UPDATED_FROM).is_some();
    let Ok(file) = start_log(&paths::config_path().with_file_name("live6ix.log"), updated) else { return };
    let handle = HANDLE(file.into_raw_handle()); // open until the process goes
    let _ = unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) };
    let t = unsafe { GetLocalTime() };
    eprintln!("Live6ix {} started {:04}-{:02}-{:02} {:02}:{:02}:{:02}", env!("CARGO_PKG_VERSION"), t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
}

/// A fresh log at `path`; the run before's becomes `<path>.1` and the one before that goes. A copy
/// the updater restarted (`updated`) goes on in the log of the one that opened: it is the same start,
/// and the run before's may be a crash's.
fn start_log(path: &Path, updated: bool) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if updated {
        return File::options().append(true).create(true).open(path);
    }
    let _ = std::fs::rename(path, path.with_extension("log.1"));
    File::create(path)
}

/// A panic in the log. A message made at run time (an `unwrap`, a failed slice) can hold the value it
/// failed on, a link or a Viewer's address among them: only a literal one is written.
fn panic_line(thread: Option<&str>, at: &str, payload: &(dyn Any + Send)) -> String {
    let text = payload.downcast_ref::<&'static str>().copied().unwrap_or("a message left out, it can hold private data");
    format!("panic: thread {}, {at}: {text}", thread.unwrap_or("unnamed"))
}

fn update(app: &AppWindow, change: impl FnOnce(&mut View)) {
    VIEW.with_borrow_mut(|v| {
        change(v);
        show(app, v);
    });
}

/// The goodbye once the Stream has stopped, with some to spare: `ended` to the pages and the Viewers
/// (1 s at most) while the router takes its two mappings back (2 s each when it is silent, after what it
/// was being asked).
const GOODBYE: Duration = Duration::from_secs(8);

/// End stream: the session ends through the shutdown channel, as the Ctrl handler does, then
/// leave. `run()` usually returns first and the event loop quits on its own; a Clip still being saved
/// keeps both waiting for it. A stuck FFmpeg takes `KILL_WAIT` before the goodbye starts.
fn end() {
    std::thread::spawn(|| {
        console::end_and_wait(KILL_WAIT + GOODBYE);
        replay::wait_for_saves();
        std::process::exit(0);
    });
}

/// No session to end: leaves, once a Clip still being saved is whole.
fn leave() {
    std::thread::spawn(|| {
        replay::wait_for_saves();
        std::process::exit(0);
    });
}

/// Remembers the HWND for `copy_text` and subclasses the window for `on_paint`. The HWND exists
/// only once winit has created the window, so this retries every 50 ms.
fn remember_window(weak: slint::Weak<AppWindow>, tries: u32) {
    let Some(app) = weak.upgrade() else { return };
    if let Some(h) = hwnd(&app) {
        OWNER.store(h.0 as isize, Ordering::Relaxed);
        PAINTED.set(Some(weak));
        let _ = unsafe { SetWindowSubclass(h, Some(on_paint), 1, 0) };
        return;
    }
    if tries > 0 {
        slint::Timer::single_shot(Duration::from_millis(50), move || remember_window(weak, tries - 1));
    }
}

/// Windows can throw the window's picture away (a GPU driver reset, a display change) and then
/// asks for all of it with a WM_PAINT whose update region isn't empty; winit's own redraws
/// (RDW_INTERNALPAINT) carry an empty one. Slint's software renderer would send only what changed
/// since its last frame, and the rest stays see-through (winit makes the window transparent), so
/// `repaint` dirties the whole window before winit hands this WM_PAINT to Slint.
unsafe extern "system" fn on_paint(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if msg == WM_PAINT && unsafe { GetUpdateRect(window, None, false) }.as_bool()
        && let Some(app) = PAINTED.with_borrow(|p| p.as_ref().and_then(slint::Weak::upgrade))
    {
        app.set_repaint(app.get_repaint().wrapping_add(1));
    }
    unsafe { DefSubclassProc(window, msg, wparam, lparam) }
}

/// Where the window was when it closed, next to config.json: its own file, since the core rewrites
/// config.json from another thread.
fn position_path() -> std::path::PathBuf {
    paths::config_path().with_file_name("window.json")
}

/// Not while minimized: Windows parks a minimized window at (-32000, -32000).
fn save_position(app: &AppWindow) {
    if app.window().is_minimized() {
        return;
    }
    let p = app.window().position();
    if SAVED.replace(Some((p.x, p.y))) == Some((p.x, p.y)) {
        return;
    }
    let path = position_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_vec(&[p.x, p.y]).unwrap_or_default());
}

/// The saved position only while its title bar is on a monitor (one unplugged since, or a lower
/// resolution); otherwise Windows places the window as before.
fn restore_position(app: &AppWindow) {
    let Some([x, y]) = std::fs::read(position_path()).ok().and_then(|b| serde_json::from_slice::<[i32; 2]>(&b).ok()) else { return };
    let title_bar = POINT { x: x.saturating_add(60), y: y.saturating_add(15) };
    if unsafe { MonitorFromPoint(title_bar, MONITOR_DEFAULTTONULL) }.is_invalid() {
        return;
    }
    app.window().set_position(slint::PhysicalPosition::new(x, y));
}

/// None until winit has created the window.
fn hwnd(app: &AppWindow) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = app.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(HWND(w.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// The clipboard for `Platform::copy_text`, owned by the window once it exists.
pub fn copy_text(text: &str) -> bool {
    let owner = match OWNER.load(Ordering::Relaxed) {
        0 => None,
        h => Some(HWND(h as *mut _)),
    };
    copy(owner, text)
}

/// True only when the clipboard took the text: "Copied ✓" must not show over an old clipboard,
/// which may hold the control page's secret URL. Another app can hold the clipboard for a moment
/// (clipboard history, password managers), so opening is retried; the window owns what it sets.
fn copy(owner: Option<HWND>, text: &str) -> bool {
    // No link yet: nothing to copy, and "Copied ✓" must not show.
    if text.is_empty() {
        return false;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        if !(0..5).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            OpenClipboard(owner).is_ok()
        }) {
            return false;
        }
        let mut copied = false;
        if EmptyClipboard().is_ok()
            && let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)
        {
            let target = GlobalLock(memory) as *mut u16;
            if !target.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                let _ = GlobalUnlock(memory);
                // On success the clipboard owns the memory.
                copied = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))).is_ok();
            }
            if !copied {
                let _ = GlobalFree(Some(memory));
            }
        }
        let _ = CloseClipboard();
        copied
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_start_has_its_own_log_and_the_one_before_stays() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ss-window-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = dir.join("live6ix-open").join("live6ix.log");
        // The updater's restart opens it while the process that opened first still holds it.
        let open: Vec<File> = [("first ", false), ("crash ", false), ("third ", false), ("updated", true)]
            .iter()
            .map(|(line, updated)| {
                let mut file = start_log(&log, *updated).unwrap();
                file.write_all(line.as_bytes()).unwrap();
                file
            })
            .collect();
        assert_eq!(std::fs::read(&log).unwrap(), b"third updated");
        assert_eq!(std::fs::read(log.with_extension("log.1")).unwrap(), b"crash ", "an update right after it doesn't lose it");
        assert_eq!(std::fs::read_dir(log.parent().unwrap()).unwrap().count(), 2);
        drop(open);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_log_has_where_a_panic_was_and_its_message_only_when_it_is_a_literal() {
        assert_eq!(panic_line(Some("core"), "src/main.rs:1:2", &"tokio runtime"), "panic: thread core, src/main.rs:1:2: tokio runtime");
        let made = String::from("byte index 9 is out of bounds of `http://203.0.113.7:8190/abc`");
        let line = panic_line(None, "src/lib.rs:3:4", &made);
        assert!(line.starts_with("panic: thread unnamed, src/lib.rs:3:4: ") && !line.contains("203.0.113.7") && !line.contains("abc"), "{line}");
    }

    #[test]
    fn the_audio_threads_and_the_chime_player_survive_a_panic() {
        assert!(!view::panic_is_fatal(Some(crate::audio::engine::PROBE_THREAD), &SURVIVABLE));
        assert!(!view::panic_is_fatal(Some(crate::audio::engine::CAPTURE_THREAD), &SURVIVABLE));
        assert!(!view::panic_is_fatal(Some(crate::chime::THREAD), &SURVIVABLE));
        assert!(view::panic_is_fatal(Some("core"), &SURVIVABLE));
    }

    /// The media hub's tasks are restarted by their supervisor: a panic there is not the window's end.
    /// Any other tokio task's still is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_panic_in_the_media_hub_s_tasks_survives_and_any_other_task_s_does_not() {
        let worker = || std::thread::current().name().map(String::from);
        let (hub, other) = tokio::spawn(async move {
            let hub = crate::media::supervised(async { fatal_panic(worker().as_deref()) }).await;
            (hub, fatal_panic(worker().as_deref()))
        })
        .await
        .unwrap();
        assert!(!hub, "in the hub's tasks");
        assert!(other, "a tokio worker outside them");
        assert!(!crate::media::in_supervised_task(), "the mark goes with the poll");
        assert!(fatal_panic(Some("tokio-runtime-worker")));
    }
}
