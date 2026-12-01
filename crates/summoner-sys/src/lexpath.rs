//! The plugin gate's path vocabulary, per OS: a plain absolute path's segments, a path from segments, and a link's
//! target. The gate's rules (`bundle.rs`) are written once over these. unix: `/a/b`; Windows: `C:\a\b`, the drive
//! (`C:`) the first segment, `\` the only separator, and a verbatim (`\\?\`) or UNC path never plain. Segment
//! comparison is exact on both (on Windows, a differently cased path is refused, never admitted).
use std::path::PathBuf;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

/// The separator of this OS's paths.
pub(crate) const SEP: char = os::SEP;

/// How many leading segments name the root (unix: none, `/` is implicit; Windows: the drive). `..` never pops them.
#[cfg_attr(not(feature = "release-loading"), allow(dead_code))]
pub(crate) const ROOT_SEGS: usize = os::ROOT_SEGS;

/// The segments of a plain absolute path (no empty, `.` or `..` segment, no trailing separator), or `None`.
pub(crate) fn segments(p: &str) -> Option<Vec<&str>> {
    os::segments(p)
}

/// The path text is absolute under this OS's rule (the start of a plain path).
pub(crate) fn is_absolute(p: &str) -> bool {
    os::is_absolute(p)
}

/// The path whose segments are `segs` (from [`segments`]).
pub(crate) fn path_of<S: AsRef<str>>(segs: &[S]) -> PathBuf {
    os::path_of(segs)
}

/// `base`, then each of `rest`, joined by [`SEP`].
pub(crate) fn join_text(base: &str, rest: &[&str]) -> String {
    let mut s = base.to_string();
    for r in rest {
        s.push(SEP);
        s.push_str(r);
    }
    s
}

/// A link's target as (absolute, its segments in order): an absolute target replaces the path so far, a relative
/// one is spliced in place of the link. `None`: a target this OS's gate never follows.
#[cfg_attr(not(feature = "release-loading"), allow(dead_code))]
pub(crate) fn link_target(target: &str) -> Option<(bool, Vec<String>)> {
    os::link_target(target)
}
