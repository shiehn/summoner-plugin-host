use super::{fswatch_v2, plugin};
use std::path::Path;
use std::process::{Command, Output};

/// The lookups every lab process makes at start-up (the VST3 baseline, transcripts/vst3-lookwatch).
const START_UP: &[&str] = &[
    "com.apple.logd",
    "com.apple.system.notification_center",
    "com.apple.system.opendirectoryd.libinfo",
];
/// No scan touches a plugin folder (the fswatch recorder's lines; the probe's argument is not a syscall).
const FOLDERS: &[&str] = &["Library/Audio/Plug-Ins", "/System/Library/Components"];

static RUNS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Run under both Darwin recorders and check the file-access and lookup logs.
pub(super) fn run(command: &mut Command, bundle: &Path, home: &Path, allowed: &[&str]) -> Output {
    let n = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (fs, look) = (
        home.join(format!("fs-{}-{n}.log", std::process::id())),
        home.join(format!("look-{}-{n}.log", std::process::id())),
    );
    let recorders = format!(
        "{}:{}",
        plugin("libsummoner_lab_fswatch.dylib").display(),
        plugin("libsummoner_lab_lookwatch.dylib").display()
    );
    let out = command
        .env("CFFIXED_USER_HOME", home)
        .env("DYLD_INSERT_LIBRARIES", recorders)
        .env("SUMMONER_FSWATCH_LOG", &fs)
        .env("SUMMONER_LOOKWATCH_LOG", &look)
        .output()
        .unwrap();
    let (fs_text, look_text) = (
        fswatch_v2::read_log(&fs),
        // Written at the first lookup: a scan refused before any has none (the ok scans are the positive control).
        std::fs::read_to_string(&look).unwrap_or_default(),
    );
    let _ = (std::fs::remove_file(&fs), std::fs::remove_file(&look));
    if String::from_utf8_lossy(&out.stdout).contains(r#""outcome":"ok""#) {
        assert!(
            !look_text.is_empty() && !fs_text.is_empty(),
            "{}: the recorders saw nothing of an ok scan (not injected?)",
            bundle.display()
        );
    }
    // No probe run ever reaches the WindowServer.
    assert!(
        !look_text.contains("windowserver"),
        "{}: a WindowServer lookup (a STOP):\n{look_text}",
        bundle.display()
    );
    for l in look_text.lines() {
        let service = l.rsplit(' ').next().unwrap_or("");
        assert!(
            START_UP.contains(&service) || allowed.contains(&service),
            "{}: a new lookup (a STOP): {l}",
            bundle.display()
        );
    }
    let recs = fswatch_v2::parse(&fs_text); // strict: an old-format log panics
    let u = fswatch_v2::stops(&recs);
    assert!(
        u.is_empty(),
        "{}: the recorder's STOPs (the shared rules): {u:?}",
        bundle.display()
    );
    for l in fs_text.lines() {
        assert!(
            !FOLDERS.iter().any(|f| l.contains(f)),
            "{}: a plugin folder touched: {l}",
            bundle.display()
        );
    }
    out
}
