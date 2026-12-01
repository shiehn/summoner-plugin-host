//! Windows: a process's exit, from a handle held on it (`SYNCHRONIZE`): signalled at exit, and, since the handle
//! keeps the process object alive, never confused with a later process that reuses the pid.
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// One process's exit watch: a handle to it (None when it was already gone).
pub(super) struct Watch {
    h: Option<OwnedHandle>,
}

impl Watch {
    /// Registers the watch on `pid`. A pid that is already gone gives a watch whose [`Watch::wait`] returns true
    /// at once.
    pub(super) fn new(pid: u32) -> io::Result<Self> {
        // SAFETY: OpenProcess takes no pointers; a non-null return is a handle this process owns.
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(Watch { h: None }); // no such process
            }
            return Err(e);
        }
        // SAFETY: just returned by OpenProcess, owned by nothing else.
        let h = unsafe { OwnedHandle::from_raw_handle(h) };
        Ok(Watch { h: Some(h) })
    }

    /// Waits up to `timeout` (forever with `None`); true once the process has exited.
    pub(super) fn wait(&self, timeout: Option<Duration>) -> io::Result<bool> {
        let Some(h) = &self.h else {
            return Ok(true);
        };
        let ms = timeout.map_or(INFINITE, |t| {
            t.as_millis().min(u128::from(INFINITE - 1)) as u32
        });
        // SAFETY: a live handle owned by this watch.
        match unsafe { WaitForSingleObject(h.as_raw_handle(), ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A running process is not gone; once it exits it is seen at once; a pid that never existed is gone.
    #[test]
    fn a_running_process_is_not_gone_and_an_exited_one_is_seen_at_once() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "3", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let w = Watch::new(child.id()).unwrap();
        assert!(!w.wait(Some(Duration::from_millis(50))).unwrap(), "running");
        child.wait().unwrap();
        assert!(w.wait(Some(Duration::from_millis(500))).unwrap(), "exited");
        assert!(
            Watch::new(u32::MAX - 3)
                .unwrap()
                .wait(Some(Duration::ZERO))
                .unwrap(),
            "never existed"
        );
    }
}
