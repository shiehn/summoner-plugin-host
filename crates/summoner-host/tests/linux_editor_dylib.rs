//! Linux has no editor dylib: `--editor-dylib-path` answers the editor's typed `Unsupported` as a usage error (exit
//! 2, nothing on stdout), never a made-up path. The macOS side, a dylib that exists, is `macos_release_hygiene.rs`.
#![cfg(target_os = "linux")]
use std::process::Command;

#[test]
fn the_child_answers_unsupported_for_the_editor_dylib() {
    let out = Command::new(env!("CARGO_BIN_EXE_summoner-host"))
        .arg("--editor-dylib-path")
        .output()
        .expect("the child");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(out.stdout.is_empty(), "a path on stdout: {:?}", out.stdout);
    assert!(stderr.contains("editor library: Unsupported"), "{stderr}");
}
