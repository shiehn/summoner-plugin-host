//! Windows: `C:\a\b`. The drive (`C:`) is the first segment; `\` is the only separator; a `/`, a `:` past the
//! drive, a verbatim (`\\?\`), device (`\\.\`) or UNC (`\\server`) path is never plain.
use std::path::PathBuf;

pub(super) const SEP: char = '\\';

pub(super) const ROOT_SEGS: usize = 1;

/// A name Windows treats as a device in any folder (`NUL`, `COM1`, ..., also with an extension), never a file.
fn reserved(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or(s).trim_end_matches(' ');
    let u = stem.to_ascii_uppercase();
    // COM0-9 and LPT0-9, and the superscript ones (`COM¹`, `²`, `³`), which Windows reserves as well.
    let numbered = (u.starts_with("COM") || u.starts_with("LPT")) && {
        let mut tail = u[3..].chars();
        matches!(
            (tail.next(), tail.next()),
            (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
        )
    };
    numbered
        || matches!(
            u.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
}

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
        // A trailing `.` or space is stripped by Win32 (so `a.` names `a`), and a device name is no file: never plain.
        // The same mutation check lets a trailing dot through too, or `.` and `..` would still be refused here.
        let trailing = !cfg!(mutant_lexpath_windows_dots_accepted) && s.ends_with(['.', ' ']);
        if s.is_empty() || dots || s.contains(['/', ':']) || trailing || reserved(s) {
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
            r"C:\a.\b",
            r"C:\a \b",
            r"C:\NUL",
            r"C:\a\con.txt",
            r"C:\a\COM1",
            r"C:\a\lpt9.dll",
            r"C:\a\CONIN$",
            r"C:\a\COM0",
            r"C:\a\lpt0.txt",
            "C:\\a\\COM\u{b9}",
            "C:\\a\\lpt\u{b3}.dll",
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
