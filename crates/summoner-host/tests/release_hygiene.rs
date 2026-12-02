//! The release build's hygiene, in the generic checks any release of this host must pass:
//! - **no lab strings:** a child built WITHOUT `test-hooks` (the release feature set; its own target dir under
//!   `target.noindex`, so this build never touches the others) holds neither the test double (`summoner_testproc`)
//!   nor its knobs (`BAREGET`), nor the lab's death switch or test hooks; the positive control is the test build,
//!   which holds them all;
//! - **no UI surface in the graph:** `summoner-sys-ui` is not in either child's dependency graph (the scan probe's
//!   graph has it: the control).
//!
//! On macOS, `macos_release_hygiene.rs` adds the linked-library check (no AppKit, CoreGraphics or libobjc) and the
//! editor dylib the child resolves; on Linux, `linux_editor_dylib.rs` pins the editor's typed `Unsupported`.
//!
//! The no-home-paths check of a release binary is `no_home_paths.rs`; the fence's absent case is `dev_roots_absent.rs`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn contains(bin: &Path, needle: &[u8]) -> bool {
    let bytes = std::fs::read(bin).unwrap_or_else(|e| panic!("{}: {e}", bin.display()));
    bytes.windows(needle.len()).any(|w| w == needle)
}

fn release_child() -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = repo.join("target.noindex/release-hygiene");
    let out = Command::new(env!("CARGO"))
        .current_dir(&repo)
        .args([
            "build",
            "-q",
            "--release",
            "--no-default-features",
            "-p",
            "summoner-host",
        ])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .expect("cargo");
    assert!(
        out.status.success(),
        "the release build: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    target.join(format!(
        "release/summoner-host{}",
        std::env::consts::EXE_SUFFIX
    ))
}

/// The test double's mark in a binary: its symbols on unix; on Windows (symbols live in the PDB) its source path, which
/// panic locations keep.
const DOUBLE: &[u8] = if cfg!(windows) {
    b"summoner-testproc"
} else {
    b"summoner_testproc"
};

#[test]
fn a_release_child_has_no_bareget_and_no_test_double() {
    let test_build = PathBuf::from(env!("CARGO_BIN_EXE_summoner-host"));
    assert!(
        contains(&test_build, b"BAREGET"),
        "the control: the test build has the knob"
    );
    assert!(
        contains(&test_build, DOUBLE),
        "the control: the test build has the double"
    );
    let release = release_child();
    assert!(
        !contains(&release, b"BAREGET"),
        "BAREGET in the release child"
    );
    assert!(
        !contains(&release, DOUBLE),
        "the test double in the release child"
    );
    // The lab's death switch is lab code only; the release child never reads it.
    assert!(
        contains(&test_build, b"SUMMONER_LAB_DEATH"),
        "the control: the test build has the death switch"
    );
    assert!(
        !contains(&release, b"SUMMONER_LAB_DEATH"),
        "SUMMONER_LAB_DEATH in the release child"
    );
    // The oversized-scan test hook is test-hooks only; the release child never reads it.
    assert!(
        contains(&test_build, b"SUMMONER_TEST_SCAN_REPEAT"),
        "the control: the test build has the scan-repeat hook"
    );
    assert!(
        !contains(&release, b"SUMMONER_TEST_SCAN_REPEAT"),
        "SUMMONER_TEST_SCAN_REPEAT in the release child"
    );
}

/// `cargo tree -e normal --target all -p <package>` (the dependency graph a build of it links on any target,
/// dev-dependencies excluded).
fn tree(package: &str, args: &[&str]) -> String {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(env!("CARGO"))
        .current_dir(&repo)
        // Every target's dependency tables, not only this host's: a macOS-only edge is checked on Linux too.
        .args([
            "tree",
            "--offline",
            "-e",
            "normal",
            "--target",
            "all",
            "-p",
            package,
        ])
        .args(args)
        .output()
        .expect("cargo tree");
    assert!(
        out.status.success(),
        "cargo tree {package}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The reason the host child links no UI surface: summoner-sys-ui is not in its dependency graph, release or test
/// build (the probe's graph has it: the control). `cargo tree` only; the link check itself is
/// `macos_release_hygiene.rs`.
#[test]
fn the_host_child_graph_has_no_ui_surfaces() {
    let (child, child_release, probe_tree) = (
        tree("summoner-host", &["--features", "test-hooks"]),
        tree("summoner-host", &["--no-default-features"]),
        tree("summoner-probe-bin", &[]),
    );
    assert!(
        !child.contains("summoner-sys-ui"),
        "summoner-sys-ui in the child's graph:\n{child}"
    );
    assert!(
        !child_release.contains("summoner-sys-ui"),
        "summoner-sys-ui in the release child's graph:\n{child_release}"
    );
    assert!(
        probe_tree.contains("summoner-sys-ui"),
        "the control: the probe's graph has it:\n{probe_tree}"
    );
}
