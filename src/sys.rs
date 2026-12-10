//! The few operating system calls the updater needs.

use std::path::Path;
use std::time::Duration;

/// Starts `exe` with `args`, not tied to this process (it keeps running after this one exits).
pub fn spawn_detached(exe: &Path, args: &[String], cwd: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn().map(|_| ())
}

/// Runs `script` with `cmd.exe /c`, not tied to this process. The script is passed as is: cmd
/// does not understand the quoting other programs use.
#[cfg(windows)]
pub fn spawn_shell(script: &str, cwd: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let cmd = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
    std::process::Command::new(cmd)
        .raw_arg(format!("/c {script}"))
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
}

/// Waits until process `pid` has ended. `false` if it still runs after `timeout`.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return true; // already gone
        };
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let done = WaitForSingleObject(handle, ms) == WAIT_OBJECT_0;
        let _ = CloseHandle(handle);
        done
    }
}

/// Waits until process `pid` has ended. `false` if it still runs after `timeout`.
#[cfg(not(windows))]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    let start = std::time::Instant::now();
    while proc.exists() {
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

/// Shows a message box (Windows) or prints the message (elsewhere). For `--nolumia-install`,
/// which has no window of its own.
pub fn message(title: &str, text: &str, error: bool) {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW};
        use windows::core::HSTRING;
        let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
        // SAFETY: plain Win32 call with owned strings.
        unsafe {
            MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | icon);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        eprintln!("{title}: {text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_is_gone_needs_no_wait() {
        // Far above any real pid.
        assert!(wait_for_exit(u32::MAX - 1, Duration::from_secs(1)));
    }

    #[test]
    fn a_running_process_times_out() {
        assert!(!wait_for_exit(std::process::id(), Duration::from_millis(300)));
    }
}
