//! MMCSS "Audio" for the capture and clock threads (spec 2026-10-07 5.4). A refusal is ignored.
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};
use windows::core::w;

pub struct Mmcss(Option<HANDLE>);

impl Mmcss {
    /// Registers the calling thread; the registration ends when the value drops, on that thread.
    pub fn audio() -> Mmcss {
        let mut index = 0u32;
        Mmcss(unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut index) }.ok())
    }

    pub fn active(&self) -> bool {
        self.0.is_some()
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_joins_the_audio_task_and_leaves_it_on_drop() {
        std::thread::spawn(|| {
            let m = Mmcss::audio();
            assert!(m.active(), "the MMCSS service runs on Windows 11");
            drop(m);
        })
        .join()
        .unwrap();
    }
}
