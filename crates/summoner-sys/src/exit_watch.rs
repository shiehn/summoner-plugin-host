//! Observe a process's exit through the operating system.
use std::io;
use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

/// A kernel watch on one process, ready once the process exits.
pub struct ExitWatch {
    watch: os::Watch,
}

impl ExitWatch {
    /// Registers the watch on `pid`. If the process has already exited, the watch is ready immediately.
    pub fn new(pid: u32) -> io::Result<ExitWatch> {
        os::Watch::new(pid).map(|watch| ExitWatch { watch })
    }

    /// Waits up to `timeout` (forever with `None`); returns true once the process has exited.
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<bool> {
        self.watch.wait(timeout)
    }
}
