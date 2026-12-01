//! A file's hard-link count, per OS (the bundle check's single-link rule): unix's `st_nlink`; on Windows the
//! handle's `nNumberOfLinks`. A count that can't be read is 0, which the single-link rule refuses.
use std::path::Path;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

/// The hard-link count of the file `p`, whose metadata (not following a link) is `m`.
pub(crate) fn count(p: &Path, m: &std::fs::Metadata) -> u64 {
    os::count(p, m)
}
