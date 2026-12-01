//! Windows: `C:\a\b`. The drive (`C:`) is the first segment; `\` is the only separator; a `/`, a `:` past the
//! drive, a verbatim (`\\?\`), device (`\\.\`) or UNC (`\\server`) path is never plain.
use std::path::PathBuf;

pub(super) const SEP: char = '\\';

fn drive(p: &str) -> Option<&str> {
    let b = p.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\').then(|| &p[..2])
}

pub(super) fn segments(p: &str) -> Option<Vec<&str>> {
    let d = drive(p)?;
    let rest = &p[3..];
    if rest.is_empty() {
        return Some(vec![d]);
    }
    let mut segs = vec![d];
    for s in rest.split('\\') {
        // The mutation check (never in a normal build): `.` and `..` pass. `lexical_refusals_touch_nothing` must fail.
        let dots = !cfg!(mutant_lexpath_windows_dots_accepted) && (s == "." || s == "..");
        if s.is_empty() || dots || s.contains(['/', ':']) {
            return None;
        }
        segs.push(s);
    }
    Some(segs)
}

pub(super) fn is_absolute(p: &str) -> bool {
    drive(p).is_some()
}

pub(super) fn path_of<S: AsRef<str>>(segs: &[S]) -> PathBuf {
    let mut s = String::new();
    for (i, x) in segs.iter().enumerate() {
        s.push_str(x.as_ref());
        if i == 0 || i + 1 < segs.len() {
            s.push('\\');
        }
    }
    if segs.len() > 1 && s.ends_with('\\') {
        s.pop();
    }
    PathBuf::from(s)
}

/// A junction's or a symbolic link's target: `\\?\C:\...` or `C:\...` (absolute), or a relative path. Any other
/// form (a volume-GUID or UNC target) is never followed.
#[cfg_attr(not(feature = "release-loading"), allow(dead_code))]
pub(super) fn link_target(target: &str) -> Option<(bool, Vec<String>)> {
    // A verbatim target is absolute: a drive path is followed, anything else (a volume-GUID or UNC target) never is.
    // The mutation check (never in a normal build): a verbatim target is read as a relative one.
    // `a_plain_drive_path_has_segments_and_nothing_else_does` must fail.
    if let Some(t) = target
        .strip_prefix(r"\\?\")
        .filter(|_| !cfg!(mutant_lexpath_verbatim_as_relative))
    {
        return segments(t).map(|segs| (true, segs.into_iter().map(str::to_string).collect()));
    }
    if let Some(segs) = segments(target) {
        return Some((true, segs.into_iter().map(str::to_string).collect()));
    }
    if target.starts_with('\\') || target.contains(':') {
        return None;
    }
    Some((
        false,
        target.split(['\\', '/']).map(str::to_string).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_drive_path_has_segments_and_nothing_else_does() {
        assert_eq!(segments(r"C:\a\b.vst3"), Some(vec!["C:", "a", "b.vst3"]));
        assert_eq!(segments(r"C:\"), Some(vec!["C:"]));
        for bad in [
            r"a\b",
            r"\a",
            r"C:a",
            r"C:\a\",
            r"C:\a\\b",
            r"C:\a\.\b",
            r"C:\a\..\b",
            r"C:\a/b",
            r"C:\a:s",
            r"\\?\C:\a",
            r"\\srv\s\a",
        ] {
            assert_eq!(segments(bad), None, "{bad}");
        }
        assert_eq!(path_of(&["C:", "a", "b"]), PathBuf::from(r"C:\a\b"));
        assert_eq!(path_of(&["C:"]), PathBuf::from(r"C:\"));
        assert_eq!(
            link_target(r"\\?\C:\x\y"),
            Some((true, vec!["C:".into(), "x".into(), "y".into()]))
        );
        assert_eq!(
            link_target(r"..\y"),
            Some((false, vec!["..".into(), "y".into()]))
        );
        assert_eq!(link_target(r"\\?\Volume{1234}\x"), None);
    }
}
