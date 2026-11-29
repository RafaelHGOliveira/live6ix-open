//! Job Object with KILL_ON_JOB_CLOSE (spec 3.1): if the app dies for any reason, Windows kills
//! every ffmpeg.exe assigned to it, so nothing keeps capturing and publishing orphaned.
#[cfg(debug_assertions)]
use std::path::PathBuf;
#[cfg(debug_assertions)]
use std::sync::Arc;
#[cfg(debug_assertions)]
use std::time::Duration;
#[cfg(debug_assertions)]
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Foundation::{CloseHandle, E_HANDLE, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject,
};
#[cfg(debug_assertions)]
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::core::PCWSTR;

pub struct Job(HANDLE);

// The handle is only used through thread-safe Win32 calls.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    pub fn new() -> windows::core::Result<Job> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            )?;
            Ok(Job(job))
        }
    }

    pub fn assign(&self, child: &tokio::process::Child) -> windows::core::Result<()> {
        let raw = child.raw_handle().ok_or_else(|| windows::core::Error::from(E_HANDLE))?;
        unsafe { AssignProcessToJobObject(self.0, HANDLE(raw as _)) }
    }

    /// CPU seconds (user and kernel) of every process ever in the Job, ended ones included, and how
    /// many it held in all and holds now (proof H3, spec 2026-10-10-app-host-window 8.4).
    pub fn accounting(&self) -> Option<(f64, u32, u32)> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe { QueryInformationJobObject(Some(self.0), JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, std::mem::size_of_val(&info) as u32, None) }.ok()?;
        Some(((info.TotalUserTime + info.TotalKernelTime) as f64 / 1e7, info.TotalProcesses, info.ActiveProcesses))
    }

    /// Proof H3: every second, this app's CPU and its Job's into `path`, one JSON object (written
    /// aside and renamed, so a reader never sees half of it). Debug-assertion builds only (the `h3`
    /// profile keeps them).
    #[cfg(debug_assertions)]
    pub fn log_accounting(self: Arc<Self>, path: PathBuf) {
        let spawned = std::thread::Builder::new().name("job-stats".into()).spawn(move || {
            let aside = path.with_extension("tmp");
            loop {
                if let (Some((job, total, active)), Some(app)) = (self.accounting(), own_cpu_seconds()) {
                    let line = serde_json::json!({ "appCpuS": app, "jobCpuS": job, "totalProcesses": total, "activeProcesses": active });
                    if std::fs::write(&aside, line.to_string()).is_ok() {
                        let _ = std::fs::rename(&aside, &path);
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        if let Err(e) = spawned {
            eprintln!("job stats: {e}");
        }
    }
}

/// This process's CPU seconds (user and kernel): the app itself isn't in its Job.
#[cfg(debug_assertions)]
fn own_cpu_seconds() -> Option<f64> {
    let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    let seconds = |t: FILETIME| ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 / 1e7;
    Some(seconds(kernel) + seconds(user))
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_accounting_keeps_a_process_that_already_ended() {
        let job = Job::new().unwrap();
        // About a second: assigned well before it ends. DETACHED_PROCESS: with CREATE_NO_WINDOW Windows adds a conhost.exe to the Job, which outlives the ping a moment.
        let mut child = tokio::process::Command::new("ping").args(["-n", "2", "127.0.0.1"]).creation_flags(0x0000_0008).stdout(std::process::Stdio::null()).spawn().unwrap();
        job.assign(&child).unwrap();
        child.wait().await.unwrap();
        let (seconds, total, active) = job.accounting().expect("the job answers");
        assert_eq!((total, active), (1, 0), "ended, still counted");
        assert!((0.0..5.0).contains(&seconds), "a ping uses well under 5 s of CPU: {seconds}");
    }
}
