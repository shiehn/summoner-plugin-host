//! The dev plugin roots validator (`build_support/dev_roots.rs`) on a Windows host: a drive-letter path is one entry
//! (`;` separates entries there, never the drive's `:`), and a macOS target checked from this host still takes a
//! Unix path. It reaches the validator alone, so it also compiles directly with `rustc --test`.
//! Mutant: `mutant_dev_roots_colon_split` turns `one_drive_letter_path_is_the_fence_and_two_entries_are_refused` red.
#![cfg(windows)]

#[path = "../build_support/dev_roots.rs"]
mod dev_roots;

use dev_roots::{Family, VAR, dev_roots, dev_roots_for};
use std::ffi::OsStr;

fn check(v: &str) -> Result<Option<String>, String> {
    dev_roots(Some(OsStr::new(v)))
}

#[test]
fn one_drive_letter_path_is_the_fence_and_two_entries_are_refused() {
    assert_eq!(Family::host(), Family::Windows);
    for v in [r"C:\dev\plugins", r"d:\a", r"C:\a\b c\d"] {
        assert_eq!(check(v), Ok(Some(v.to_string())), "{v}");
    }
    let e = check(r"C:\dev\one;D:\two").unwrap_err();
    assert!(e.contains("more than one entry"), "{e}");
}

#[test]
fn a_malformed_windows_value_fails_the_build() {
    for v in [
        "",
        "root",
        r"relative\root",
        r"\root",
        "C:",
        r"C:\",
        r"C:root",
        r"C:\a\",
        r"C:\a\\b",
        r"C:\a\.\b",
        r"C:\a\..\b",
        r"C:\a\..",
        "C:/a/b",
        r"C:\a/b",
        r"\\server\share\a",
        r"\\?\C:\a",
        r"C:\a:b",
        r#"C:\"a""#,
        r"1:\a",
        ";",
    ] {
        let e = check(v).expect_err(v);
        assert!(e.contains(VAR), "{v}: {e}");
    }
}

#[test]
fn a_unix_target_checked_from_windows_takes_a_unix_path() {
    assert_eq!(Family::of_target_family("unix"), Family::Unix);
    assert_eq!(Family::of_target_family("windows"), Family::Windows);
    let unix = |v: &str| dev_roots_for(Some(OsStr::new(v)), Family::Unix);
    assert_eq!(
        unix("/home/dev/plugins"),
        Ok(Some("/home/dev/plugins".to_string()))
    );
    let e = unix("/a:/b").unwrap_err();
    assert!(e.contains("more than one entry"), "{e}");
    assert!(unix(r"C:\a").is_err(), "a drive letter is no Unix path");
}
