//! A native scan of the lab's named VST3 fixture through the Windows probe executable.
#![cfg(windows)]
#![forbid(unsafe_code)]

#[path = "../../../testkit/plugins/lab_plugins.rs"]
mod lab_plugins;

use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

#[test]
fn named_vst3_scan_reports_the_fixture_class_and_validation() {
    let bundle = lab_plugins::at("vst3/summoner-lab-named.vst3");
    assert!(
        bundle.is_dir(),
        "build the named lab bundle first: {bundle:?}"
    );
    let plugins = lab_plugins::dir();
    let name = fs::read_to_string(plugins.join("summoner-lab-named.class-name"))
        .expect("the named fixture's class-name file from tools/build-plugins.sh");
    assert!(!name.is_empty() && name.len() < 64, "{name:?}");

    let home = plugins
        .parent()
        .expect("lab build directory")
        .join(format!("windows-named-scan-{}", std::process::id()));
    fs::create_dir(&home).expect("create the probe's isolated home");
    let output = Command::new(env!("CARGO_BIN_EXE_summoner-scan-probe"))
        .arg(&bundle)
        .env("USERPROFILE", &home)
        .env("APPDATA", &home)
        .env("LOCALAPPDATA", &home)
        .env("TEMP", &home)
        .env("TMP", &home)
        .output();
    fs::remove_dir_all(&home).expect("remove the probe's isolated home");
    let output = output.expect("run the Windows scan probe");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("scan JSON");
    assert_eq!(report["outcome"], "ok", "{report}");

    let class_id = "5341534c4c414202000000500000004e";
    let classes = report["classes"].as_array().expect("reported classes");
    assert_eq!(classes.len(), 1, "{report}");
    let class = &classes[0];
    assert_eq!(class["category"], "Audio Module Class", "{report}");
    assert_eq!(class["name"], name, "{report}");
    assert_eq!(class["classId"], class_id, "{report}");
    assert_eq!(
        class["categories"],
        json!(["Instrument", "Synth"]),
        "{report}"
    );
    assert_eq!(
        (class["inputs"].as_i64(), class["outputs"].as_i64()),
        (Some(0), Some(2)),
        "{report}"
    );
    assert_eq!(
        report["probe"]["refs"],
        json!([{"format": "vst3", "path": bundle, "classId": class_id, "name": name}]),
        "{report}"
    );
    assert_eq!(
        report["probe"]["validation"],
        json!([{"name": name, "key": class_id, "ok": true}]),
        "{report}"
    );
    let images = report["probe"]["loadedImages"]
        .as_array()
        .expect("reported loaded images");
    assert!(
        images.iter().any(|image| image
            .as_str()
            .is_some_and(|path| Path::new(path).starts_with(&bundle))),
        "the Windows observer should report the named bundle's module: {report}"
    );
}
