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
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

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

// unix: it spawns `/bin/sleep` (the Windows twin is exit_watch/windows.rs's).
#[cfg(all(test, unix))]
mod tests {
    use crate::exit_watch::ExitWatch;
    use std::time::{Duration, Instant};

    #[test]
    fn a_running_process_is_not_gone_and_an_exited_one_is_seen_at_once() {
        let mut c = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let w = ExitWatch::new(c.id()).unwrap();
        assert!(!w.wait(Some(Duration::from_millis(20))).unwrap());
        let t0 = Instant::now();
        c.kill().unwrap(); // our own child, by its recorded handle
        assert!(w.wait(Some(Duration::from_secs(5))).unwrap());
        let dt = t0.elapsed();
        c.wait().unwrap();
        assert!(dt < Duration::from_millis(100), "{dt:?}");
        // Reaped and gone: a new watch says so without waiting.
        assert!(
            ExitWatch::new(c.id())
                .unwrap()
                .wait(Some(Duration::ZERO))
                .unwrap()
        );
    }
}
