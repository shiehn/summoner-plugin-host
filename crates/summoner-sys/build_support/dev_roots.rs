//! The one validator of `SUMMONER_DEV_PLUGIN_ROOTS`, the build-time dev plugin roots (the fence of
//! `src/bundle.rs`). `build.rs` calls [`dev_roots_for`] with the target's family and panics on a refusal, so a
//! malformed value fails the build; only a value it accepted reaches the crate (as `SUMMONER_DEV_FENCE`).
//! `tests/dev_roots.rs` runs it on every shape, `tests/windows_dev_roots.rs` on the Windows shapes.
//!
//! Accepted: exactly one plain absolute path of the target's family, valid UTF-8, with no empty, `.` or `..` segment
//! and no trailing separator. Unix: `/` and its segments. Windows: a drive letter, `:\` and segments separated by `\`
//! only (no `/`, no `"`, no UNC or `\\?\` form). Unset is "no dev roots" (a release build). Everything else is
//! refused: an empty value, a relative path, a malformed segment, more than one entry (the family's path-list
//! separator, `:` on Unix and `;` on Windows, separates entries; one fence is all this build supports), non-UTF-8.

// Included by `build.rs` and by tests through `#[path]`; each includer uses its own part of it.
#![allow(dead_code)]

use std::ffi::OsStr;

/// The variable's name: the only place it is spelled for the build.
pub const VAR: &str = "SUMMONER_DEV_PLUGIN_ROOTS";

/// The path family the fence is checked for: the target's, not the build host's (a Windows host checking a macOS
/// target takes a Unix path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Unix,
    Windows,
}

impl Family {
    /// The family of the platform this code is compiled for (in a build script: the build host).
    pub fn host() -> Family {
        if cfg!(windows) {
            Family::Windows
        } else {
            Family::Unix
        }
    }

    /// The family Cargo names for the target in a build script (`CARGO_CFG_TARGET_FAMILY`, comma-separated).
    pub fn of_target_family(family: &str) -> Family {
        if family.split(',').any(|f| f == "windows") {
            Family::Windows
        } else {
            Family::Unix
        }
    }

    /// The separator between the entries of a path list (`PATH`'s): `;` on Windows, `:` on Unix.
    #[cfg(not(mutant_dev_roots_colon_split))]
    fn list_separator(self) -> char {
        match self {
            Family::Unix => ':',
            Family::Windows => ';',
        }
    }

    /// The mutant (`--cfg mutant_dev_roots_colon_split`): `:` separates entries on every family, so a drive-letter
    /// path is taken for two entries. `tests/windows_dev_roots.rs`'s
    /// `one_drive_letter_path_is_the_fence_and_two_entries_are_refused` must turn red.
    #[cfg(mutant_dev_roots_colon_split)]
    fn list_separator(self) -> char {
        ':'
    }
}

/// [`dev_roots_for`] for the family this code is compiled for.
pub fn dev_roots(value: Option<&OsStr>) -> Result<Option<String>, String> {
    dev_roots_for(value, Family::host())
}

/// `value` is the variable as the build saw it (`None` when unset), checked as a path of `family`. `Ok(None)`: no dev
/// roots. `Ok(Some(fence))`: the one accepted fence. `Err`: why the build must fail.
pub fn dev_roots_for(value: Option<&OsStr>, family: Family) -> Result<Option<String>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(v) = value.to_str() else {
        return Err(format!("{VAR} is not valid UTF-8: {value:?}"));
    };
    if v.contains(family.list_separator()) {
        return Err(format!(
            "{VAR} holds more than one entry ({v:?}); this build supports exactly one dev plugin root"
        ));
    }
    let (bad, trailing) = match family {
        Family::Unix => (malformed(v), "/"),
        Family::Windows => (malformed_windows(v), "\\"),
    };
    if bad {
        return Err(format!(
            "{VAR} must be one plain absolute path (no empty, `.` or `..` segment, no trailing {trailing}): {v:?}"
        ));
    }
    Ok(Some(v.to_string()))
}

/// Not one plain absolute path.
#[cfg(not(mutant_dev_roots_malformed_accepted))]
fn malformed(v: &str) -> bool {
    match v.strip_prefix('/') {
        None => true,
        Some(rest) => rest
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == ".."),
    }
}

/// The mutant (`--cfg mutant_dev_roots_malformed_accepted`): a relative path or a `..` segment is taken.
/// `tests/dev_roots.rs`'s `a_malformed_dev_roots_value_fails_the_build` must turn red.
#[cfg(mutant_dev_roots_malformed_accepted)]
fn malformed(v: &str) -> bool {
    v.is_empty()
}

/// Not one plain absolute Windows path: a drive letter, `:\`, then `\`-separated segments.
fn malformed_windows(v: &str) -> bool {
    let mut chars = v.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest = chars.as_str();
    match rest.strip_prefix(":\\") {
        Some(rest) if drive && !v.contains(['/', '"']) => rest
            .split('\\')
            .any(|s| s.is_empty() || s == "." || s == ".." || s.contains(':')),
        _ => true,
    }
}
