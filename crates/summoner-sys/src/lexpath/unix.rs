//! unix: `/a/b` (the gate's original text rules, moved unchanged from bundle.rs).
use std::path::PathBuf;

pub(super) const ROOT_SEGS: usize = 0;

pub(super) const SEP: char = '/';

pub(super) fn segments(p: &str) -> Option<Vec<&str>> {
    let rest = p.strip_prefix('/')?;
    let segs: Vec<&str> = rest.split('/').collect();
    // The mutation check (never in a normal build): `.` and `..` pass. `lexical_refusals_touch_nothing` must fail.
    let dots = |s: &str| !cfg!(mutant_lexpath_unix_dots_accepted) && (s == "." || s == "..");
    segs.iter()
        .all(|s| !s.is_empty() && !dots(s))
        .then_some(segs)
}

pub(super) fn is_absolute(p: &str) -> bool {
    p.starts_with('/')
}

pub(super) fn path_of<S: AsRef<str>>(segs: &[S]) -> PathBuf {
    let parts: Vec<&str> = segs.iter().map(AsRef::as_ref).collect();
    PathBuf::from(format!("/{}", parts.join("/")))
}

#[cfg_attr(not(feature = "release-loading"), allow(dead_code))]
pub(super) fn link_target(target: &str) -> Option<(bool, Vec<String>)> {
    Some((
        target.starts_with('/'),
        target.split('/').map(str::to_string).collect(),
    ))
}
