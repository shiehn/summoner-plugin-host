//! The plugin gate's macOS-only test: a pin with an `Icon\r` file against `/usr/bin/shasum`'s own manifest.
use super::*;

/// A pin whose bundle holds `Icon\r` (and names `shasum` escapes) verifies against the
/// manifest `shasum -a 256` itself writes, run inside the pin; one changed byte is refused.
/// The scratch pin lives in this repo's target.noindex/tmp, never under the real pins.
/// Mutation: `mutant_manifest_strips_cr` fails it.
#[test]
fn a_pin_with_an_icon_cr_file_verifies_against_shasums_own_manifest() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let s = repo.join(format!(
        "target.noindex/tmp/pin-check-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&s);
    let stage = s.join("stage");
    let contents = stage.join("vst3/X.vst3/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::write(contents.join("Info.plist"), b"<plist/>").unwrap();
    std::fs::write(contents.join("MacOS/X"), b"exe").unwrap();
    std::fs::write(stage.join("vst3/X.vst3/Icon\r"), b"").unwrap();
    std::fs::write(contents.join("back\\slash"), b"b").unwrap();
    std::fs::write(contents.join("new\nline"), b"n").unwrap();
    let mut files = Vec::new();
    files_under(&stage, &stage, &mut files).unwrap();
    let mut names: Vec<String> = files
        .iter()
        .map(|f| format!("./{}", f.to_str().unwrap()))
        .collect();
    names.sort();
    let out = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .args(&names)
        .current_dir(&stage)
        .output()
        .unwrap();
    assert!(out.status.success(), "shasum");
    let manifest = out.stdout;
    assert!(
        manifest.windows(6).any(|w| w == b"Icon\r\n"),
        "shasum writes the \\r raw"
    );
    assert_eq!(
        manifest.iter().filter(|&&c| c == b'\n').count(),
        5,
        "one line per file (the newline name escaped)"
    );
    std::fs::write(stage.join("manifest.sha256"), &manifest).unwrap();
    let pin = s.join(&crate::sha256::hex(&manifest)[..8]);
    std::fs::rename(&stage, &pin).unwrap();
    let bundle = pin.join("vst3/X.vst3");
    assert_eq!(verify_pin(&pin, &bundle), Ok(()));
    let icon = bundle.join("Icon\r");
    std::fs::write(&icon, b"x").unwrap();
    assert_eq!(verify_pin(&pin, &bundle), Err(Refusal::PinMismatch(icon)));
    std::fs::remove_dir_all(&s).unwrap();
}
