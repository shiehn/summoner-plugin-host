//! The scan's group as the OS shows it, for the supervisor ([`crate::scan`]): whether the stderr pipe can be read,
//! the descendants that left the group (escapees), and the processes the group still holds after the leader's exit
//! (leftovers). unix: a process group, its tree walked by parent pid. Windows: the leader's job, whose process list is
//! the group; a member cannot break away (the job allows no breakaway), but a process started outside it on a
//! member's behalf (a reparented child, a broker's) is not seen, so escapees are not observable there.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Tree, leftovers, stderr_ready};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Tree, leftovers, stderr_ready};
