//! The scan's group as the OS shows it, for the supervisor ([`crate::scan`]): whether the stderr pipe can be read,
//! the descendants that left the group (escapees), and the processes the group still holds after the leader's exit
//! (leftovers). unix: a process group, its tree walked by parent pid. Windows: the leader's job, which no process
//! leaves (it allows no breakaway), so there is no escapee to find and its process list is the group.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Tree, leftovers, stderr_ready};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Tree, leftovers, stderr_ready};
