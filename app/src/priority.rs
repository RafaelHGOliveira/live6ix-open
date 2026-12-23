//! FFmpeg's CPU and GPU priority (spec 2026-10-07-obs-style-pipeline-design 4.1, R9). The App
//! asks for no elevation (ADR 0008) and gets the HIGH GPU class; one the Broadcaster runs as
//! administrator asks for REALTIME.
use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_INC_BASE_PRIORITY_NAME, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::Threading::{ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, OpenProcessToken, SetPriorityClass};
use windows::core::PCWSTR;

// gdi32 exports it (Library: Gdi32.lib); it returns an NTSTATUS, 0 = success.
#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTSetProcessSchedulingPriorityClass(process: HANDLE, class: i32) -> i32;
}
/// D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME: an elevated caller with SeIncreaseBasePriorityPrivilege on.
const GPU_REALTIME: i32 = 5;
/// D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH, allowed unelevated (R9).
const GPU_HIGH: i32 = 4;

/// This process runs elevated: only when the Broadcaster ran it as administrator, or an elevated 0.8.3
/// or older has just updated itself to it.
pub fn elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        let read = GetTokenInformation(token, TokenElevation, Some(&mut elevation as *mut _ as _), size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        let _ = CloseHandle(token);
        read.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// An elevated token holds SeIncreaseBasePriorityPrivilege disabled; REALTIME needs it on.
fn enable_base_priority() {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return;
        }
        let mut luid = LUID::default();
        if LookupPrivilegeValueW(PCWSTR::null(), SE_INC_BASE_PRIORITY_NAME, &mut luid).is_ok() {
            let enable = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            let _ = AdjustTokenPrivileges(token, false, Some(&enable), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

fn handle(child: &tokio::process::Child) -> Result<HANDLE, String> {
    child.raw_handle().map(|h| HANDLE(h as _)).ok_or_else(|| "no process handle".to_string())
}

/// Right after `job.assign`: ABOVE_NORMAL for a hardware encoder. libopenh264 stays NORMAL, or it
/// would outrun the game on the CPU.
pub fn cpu(child: &tokio::process::Child, encoder: &str) -> Result<(), String> {
    if crate::encoders::vendor(encoder) == "cpu" {
        return Ok(());
    }
    unsafe { SetPriorityClass(handle(child)?, ABOVE_NORMAL_PRIORITY_CLASS) }.map_err(|e| e.to_string())
}

/// At the first `-progress` frame: before FFmpeg's D3D context exists the call answers
/// `0xc000000d` and is not remembered (R9). REALTIME when elevated, else (or refused) HIGH; Ok
/// names the class that took.
pub fn gpu(child: &tokio::process::Child) -> Result<String, String> {
    let process = handle(child)?;
    let mut refused = String::new();
    if elevated() {
        enable_base_priority();
        let status = unsafe { D3DKMTSetProcessSchedulingPriorityClass(process, GPU_REALTIME) };
        if status == 0 {
            return Ok("REALTIME".into());
        }
        refused = format!(" (REALTIME refused: NTSTATUS 0x{status:08x})");
    }
    let status = unsafe { D3DKMTSetProcessSchedulingPriorityClass(process, GPU_HIGH) };
    if status == 0 { Ok(format!("HIGH{refused}")) } else { Err(format!("NTSTATUS 0x{status:08x}{refused}")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn D3DKMTGetProcessSchedulingPriorityClass(process: HANDLE, class: *mut i32) -> i32;
    }

    fn hidden(program: &str, args: &[&str]) -> tokio::process::Child {
        tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(crate::transmitter::process::CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    fn class(child: &tokio::process::Child) -> u32 {
        unsafe { GetPriorityClass(HANDLE(child.raw_handle().unwrap() as _)) }
    }

    #[tokio::test]
    async fn a_hardware_encoder_gets_above_normal_and_libopenh264_stays_normal() {
        let mut nvenc = hidden("ping", &["-n", "3", "127.0.0.1"]);
        assert_eq!(cpu(&nvenc, "h264_nvenc"), Ok(()));
        assert_eq!(class(&nvenc), 0x8000, "ABOVE_NORMAL_PRIORITY_CLASS");
        let mut cpu_only = hidden("ping", &["-n", "3", "127.0.0.1"]);
        assert_eq!(cpu(&cpu_only, "libopenh264"), Ok(()));
        // A child starts in its parent's class (NORMAL unless the runner was lowered): left alone.
        assert_eq!(class(&cpu_only), unsafe { GetPriorityClass(GetCurrentProcess()) }, "libopenh264 is left alone");
        let _ = nvenc.kill().await;
        let _ = cpu_only.kill().await;
    }

    #[tokio::test]
    async fn the_gpu_class_is_refused_before_a_d3d_device_exists() {
        let mut child = hidden("ping", &["-n", "3", "127.0.0.1"]);
        // 0xc000000d on R9's machine; another driver may answer another code.
        assert!(gpu(&child).is_err());
        let _ = child.kill().await;
    }

    /// `cargo test -- --ignored priority`: a capturing FFmpeg from tools\ (R9's 2 s case).
    #[tokio::test]
    #[ignore]
    async fn the_gpu_class_takes_on_a_capturing_ffmpeg() {
        let ffmpeg = concat!(env!("CARGO_MANIFEST_DIR"), "\\..\\tools\\ffmpeg\\bin\\ffmpeg.exe");
        let mut child = hidden(ffmpeg, &[
            "-hide_banner", "-loglevel", "error", "-init_hw_device", "d3d11va", "-filter_complex",
            "gfxcapture=monitor_idx=0:max_framerate=30:resize_mode=scale_aspect:width=1280:height=720,fps=30[v]",
            "-map", "[v]", "-t", "6", "-c:v", "h264_nvenc", "-f", "null", "-",
        ]);
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        // From an elevated terminal the class is REALTIME.
        let (name, class) = if elevated() { ("REALTIME", 5) } else { ("HIGH", 4) };
        assert_eq!(gpu(&child), Ok(name.to_string()));
        let mut read = -1;
        let status = unsafe { D3DKMTGetProcessSchedulingPriorityClass(HANDLE(child.raw_handle().unwrap() as _), &mut read) };
        assert_eq!((status, read), (0, class), "{name}");
        let _ = child.kill().await;
    }
}
