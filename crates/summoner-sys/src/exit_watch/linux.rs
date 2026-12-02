use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

/// A file descriptor bound to one process. It becomes ready at exit, even before reaping.
pub(super) struct Watch {
    pidfd: Option<OwnedFd>,
}

impl Watch {
    pub(super) fn new(pid: u32) -> io::Result<Self> {
        // `--cfg mutant_linux_pid_unchecked` (never in a normal build) passes the PID through unchecked:
        // tests/linux_platform.rs `invalid_pid_is_rejected_without_watching_another_process` must fail.
        let pid = if cfg!(mutant_linux_pid_unchecked) {
            pid as libc::pid_t
        } else {
            libc::pid_t::try_from(pid)
                .ok()
                .filter(|pid| *pid > 0)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "expected a positive PID")
                })?
        };
        // SAFETY: pidfd_open takes a valid PID and zero flags; a nonnegative return transfers an fd.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
        if raw >= 0 {
            // SAFETY: the successful syscall transferred sole ownership of this descriptor.
            let pidfd = unsafe { OwnedFd::from_raw_fd(raw as libc::c_int) };
            return Ok(Self { pidfd: Some(pidfd) });
        }
        let why = io::Error::last_os_error();
        match why.raw_os_error() {
            // Already gone (exited and reaped): nothing to watch.
            Some(libc::ESRCH) => Ok(Self { pidfd: None }),
            // A kernel without pidfd_open (before Linux 5.3): typed, so a caller can tell it from a failure.
            Some(libc::ENOSYS) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "pidfd_open unavailable",
            )),
            _ => Err(why),
        }
    }

    pub(super) fn wait(&self, timeout: Option<Duration>) -> io::Result<bool> {
        let Some(pidfd) = &self.pidfd else {
            return Ok(true);
        };
        let started = Instant::now();
        let mut poll = libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            let remaining = timeout.map(|total| total.saturating_sub(started.elapsed()));
            let limit = remaining.map(|time| libc::timespec {
                tv_sec: libc::time_t::try_from(time.as_secs()).unwrap_or(libc::time_t::MAX),
                tv_nsec: time.subsec_nanos().into(),
            });
            let limit = limit.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
            // SAFETY: poll points to one initialized record; the pidfd remains owned. A non-null
            // limit points to the live timespec; the null signal mask leaves the current mask unchanged.
            match unsafe { libc::ppoll(&mut poll, 1, limit, std::ptr::null()) } {
                0 => return Ok(false),
                n if n > 0 && poll.revents & (libc::POLLIN | libc::POLLHUP) != 0 => {
                    return Ok(true);
                }
                n if n > 0 => {
                    return Err(io::Error::other(format!(
                        "unexpected pidfd event: {:#x}",
                        poll.revents
                    )));
                }
                _ => {
                    let why = io::Error::last_os_error();
                    if why.kind() != io::ErrorKind::Interrupted {
                        return Err(why);
                    }
                    if timeout.is_some_and(|total| started.elapsed() >= total) {
                        return Ok(false);
                    }
                }
            }
        }
    }
}
