//! The release build's hygiene that only macOS can check: the linked libraries of the host child and the scan probe
//! (`otool -L`: no AppKit, CoreGraphics or libobjc), and the editor dylib the child resolves. The portable checks are
//! `release_hygiene.rs`.
#![cfg(target_os = "macos")]
use std::path::{Path, PathBuf};
use std::process::Command;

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
    target.join("release/summoner-host")
}

/// Builds `package` in the release dir of its own (as `release_child`, so the outer test build's lock is not needed),
/// with `args`; returns the binary `bin`.
fn release_bin(package: &str, bin: &str, args: &[&str]) -> PathBuf {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = repo.join("target.noindex/release-hygiene");
    let out = Command::new(env!("CARGO"))
        .current_dir(&repo)
        .args(["build", "-q", "--release", "-p", package])
        .args(args)
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .expect("cargo");
    assert!(
        out.status.success(),
        "{package}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    target.join("release").join(bin)
}

/// `otool -L`'s load commands of `bin`.
fn links(bin: &Path) -> String {
    let out = Command::new("otool")
        .arg("-L")
        .arg(bin)
        .output()
        .expect("otool");
    assert!(out.status.success(), "otool -L {}", bin.display());
    String::from_utf8_lossy(&out.stdout).into_owned()
}

const UI_LINKS: [&str; 3] = ["AppKit.framework", "CoreGraphics.framework", "libobjc"];

/// The link guard: the host child, release AND test build, links no AppKit, no
/// CoreGraphics, no libobjc (a summoner-sys feature for the probe's UI surfaces once unified all three into it). The
/// probe links neither AppKit nor CoreGraphics either (sys-ui's surfaces are all off). The reason, that
/// summoner-sys-ui is not in the host child's dependency graph, is `release_hygiene.rs` on every OS. Nothing is
/// executed: builds and `otool -L` only.
#[test]
fn the_host_child_never_links_the_ui_surfaces() {
    let test_build = PathBuf::from(env!("CARGO_BIN_EXE_summoner-host"));
    let release = release_child();
    let probe = release_bin("summoner-probe-bin", "summoner-scan-probe", &[]);
    let (t, r, p) = (links(&test_build), links(&release), links(&probe));
    for l in UI_LINKS {
        assert!(!t.contains(l), "{l} in the test-build child:\n{t}");
        assert!(!r.contains(l), "{l} in the release child:\n{r}");
    }
    // The probe links neither (no WindowServer contact from a scan); the control that otool's list is read at all: every one of these binaries links CoreFoundation.
    for l in ["AppKit.framework", "CoreGraphics.framework"] {
        assert!(
            !p.contains(l),
            "{l} in the probe (no NSApplication, no window listing):\n{p}"
        );
    }
    for (name, list) in [
        ("test-build child", &t),
        ("release child", &r),
        ("probe", &p),
    ] {
        assert!(
            list.contains("CoreFoundation.framework"),
            "the control: {name} links CoreFoundation:\n{list}"
        );
    }
}

/// `--editor-dylib-path` prints the editor dylib the child would load; in the lab build it exists (the
/// compiled-in build path, or a copy beside the executable). The shipped side is tools/build-shipped.sh's check (the
/// installed child resolves the copy beside it).
#[test]
fn the_child_resolves_an_editor_dylib_that_exists() {
    let out = Command::new(env!("CARGO_BIN_EXE_summoner-host"))
        .arg("--editor-dylib-path")
        .output()
        .expect("the child");
    assert!(out.status.success());
    let path = String::from_utf8(out.stdout).unwrap().trim().to_string();
    assert!(path.ends_with("/libsummoner_editor.dylib"), "{path}");
    assert!(Path::new(&path).is_file(), "{path} is not a file");
}
