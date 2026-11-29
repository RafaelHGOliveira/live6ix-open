//! `Platform::register_hotkey` on Windows: `RegisterHotKey` on a thread of its own, whose queue gets
//! `WM_HOTKEY` whatever has the focus. The combination belongs to the thread that registered it, so
//! this thread holds it and unregisters it on the way out.
use screen_share_core::hotkey::{Combo, Key};
use std::thread::JoinHandle;
use tokio::sync::mpsc;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT, WM_USER};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;

/// Any id: the thread holds one combination.
const ID: i32 = 1;

/// Held until dropped; the drop waits until the combination is free again.
pub struct GlobalHotkey {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl GlobalHotkey {
    /// `None`: the OS refused it (another app holds it).
    pub fn register(combo: Combo, fired: mpsc::UnboundedSender<()>) -> Option<GlobalHotkey> {
        let (answer, answered) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new().name("hotkey".into()).spawn(move || hold(combo, fired, answer)).ok()?;
        match answered.recv() {
            Ok(Some(thread_id)) => Some(GlobalHotkey { thread_id, thread: Some(thread) }),
            _ => {
                let _ = thread.join();
                None
            }
        }
    }
}

impl Drop for GlobalHotkey {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread: answers with its id once it holds the combination (`None` if it can't), then forwards
/// each press until `WM_QUIT`.
fn hold(combo: Combo, fired: mpsc::UnboundedSender<()>, answer: std::sync::mpsc::Sender<Option<u32>>) {
    // The queue must exist before the id goes out: a WM_QUIT posted to a thread with none is lost.
    let mut msg = MSG::default();
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE) };
    if unsafe { RegisterHotKey(None, ID, modifiers(combo), virtual_key(combo.key)) }.is_err() {
        let _ = answer.send(None);
        return;
    }
    let _ = answer.send(Some(unsafe { GetCurrentThreadId() }));
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_HOTKEY {
            let _ = fired.send(());
        }
    }
    let _ = unsafe { UnregisterHotKey(None, ID) };
}

/// `MOD_NOREPEAT`: a held combination is one press.
fn modifiers(combo: Combo) -> HOT_KEY_MODIFIERS {
    let mut m = MOD_NOREPEAT;
    for (on, modifier) in [(combo.ctrl, MOD_CONTROL), (combo.alt, MOD_ALT), (combo.shift, MOD_SHIFT), (combo.meta, MOD_WIN)] {
        if on {
            m |= modifier;
        }
    }
    m
}

/// VK_A-VK_Z and VK_0-VK_9 are their ASCII codes; VK_F1 is 0x70.
fn virtual_key(key: Key) -> u32 {
    match key {
        Key::Letter(c) | Key::Digit(c) => c as u32,
        Key::F(n) => 0x6F + u32::from(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screen_share_core::hotkey::parse;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_F11, VK_MENU, VK_SHIFT};

    /// Nothing else uses it, and each test has its own.
    fn combo(text: &str) -> Combo {
        parse(text).unwrap()
    }

    #[test]
    fn key_codes_are_windows() {
        assert_eq!(virtual_key(Key::Letter('R')), 0x52);
        assert_eq!(virtual_key(Key::Digit('5')), 0x35);
        assert_eq!(virtual_key(Key::F(1)), 0x70);
        assert_eq!(virtual_key(Key::F(12)), 0x7B);
    }

    #[test]
    fn a_held_combination_is_refused_until_it_is_dropped() {
        let keys = combo("Ctrl+Alt+Shift+Meta+F10");
        let (tx, _rx) = mpsc::unbounded_channel();
        let first = GlobalHotkey::register(keys, tx.clone()).expect("free");
        assert!(GlobalHotkey::register(keys, tx.clone()).is_none(), "taken, as by another app");
        drop(first);
        assert!(GlobalHotkey::register(keys, tx).is_some(), "free again at once");
    }

    /// Real keystrokes into the desktop session, so not in the normal run:
    /// `cargo test --lib global_hotkey -- --ignored`. Nothing else may be using the keyboard.
    #[tokio::test]
    #[ignore]
    async fn a_real_press_fires() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _held = GlobalHotkey::register(combo("Ctrl+Alt+Shift+F11"), tx).expect("free");
        let keys = [VK_CONTROL, VK_MENU, VK_SHIFT, VK_F11];
        let event = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } } };
        let inputs: Vec<INPUT> = keys.iter().map(|k| event(*k, KEYBD_EVENT_FLAGS(0))).chain(keys.iter().rev().map(|k| event(*k, KEYEVENTF_KEYUP))).collect();
        assert_eq!(unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) } as usize, inputs.len());
        tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.expect("the press in time");
    }
}
