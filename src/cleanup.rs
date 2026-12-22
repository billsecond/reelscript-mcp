//! Leave nothing running or behind when ReelScript stops, even when it is stopped in the middle of a
//! recording: browsers, ffmpeg and voice programs end with it, and old temporary browser profiles are
//! removed on the next run.

use std::path::Path;

/// Temporary browser profiles are named `reelscript-profile-<pid>-<n>`.
pub const PROFILE_PREFIX: &str = "reelscript-profile-";

/// On Windows, put this process in a job that closes every program it started when it exits, however
/// it exits (Ctrl+C, a closed terminal, Task Manager). Elsewhere Ctrl+C already reaches the whole group.
pub fn end_children_on_exit() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, size) != 0 {
            AssignProcessToJobObject(job, GetCurrentProcess());
        }
        // the handle stays open until this process ends; closing it is what ends the others
    }
}

/// Remove temporary profiles whose ReelScript is no longer running.
pub fn sweep_old_profiles() {
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else { return };
    let me = std::process::id();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // also `reelscript-<pid>-<hex>`, the name versions up to 0.1.0 used
        let Some(rest) = name.strip_prefix(PROFILE_PREFIX).or_else(|| name.strip_prefix("reelscript-")) else { continue };
        let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else { continue };
        if pid == me || !e.path().is_dir() || running(pid, &e.path()) {
            continue;
        }
        let _ = std::fs::remove_dir_all(e.path());
    }
}

/// Is this process still running?
pub fn alive(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let alive = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(h);
        alive
    }
    #[cfg(not(windows))]
    {
        if Path::new("/proc/self").exists() {
            return Path::new(&format!("/proc/{pid}")).exists();
        }
        std::process::Command::new("kill").args(["-0", &pid.to_string()]).output().map(|o| o.status.success()).unwrap_or(true)
    }
}

fn running(pid: u32, dir: &Path) -> bool {
    #[cfg(windows)]
    {
        let _ = dir;
        alive(pid)
    }
    #[cfg(not(windows))]
    {
        use std::time::{Duration, SystemTime};
        if Path::new("/proc/self").exists() {
            return Path::new(&format!("/proc/{pid}")).exists();
        }
        // no /proc (macOS): only folders untouched for a day
        let old =
            std::fs::metadata(dir).and_then(|m| m.modified()).map(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(86_400));
        !old.unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_profiles_of_finished_runs_only() {
        let tmp = std::env::temp_dir();
        // a process id that is not running, and this process's own
        let gone = tmp.join(format!("{PROFILE_PREFIX}4000000001-test"));
        let mine = tmp.join(format!("{PROFILE_PREFIX}{}-test", std::process::id()));
        let other = tmp.join("reelscript-cache-test-keep");
        for d in [&gone, &mine, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_old_profiles();
        assert!(!gone.exists());
        assert!(mine.exists() && other.exists());
        for d in [&mine, &other] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
