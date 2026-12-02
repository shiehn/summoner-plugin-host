//! Native Linux system boundaries, exercised without a device or a desktop session.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use summoner_sys::{exit_watch::ExitWatch, images, qos};

#[test]
fn pidfd_detects_exit_before_reaping() {
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    let watch = ExitWatch::new(child.id());
    let live = watch
        .as_ref()
        .map(|watch| watch.wait(Some(Duration::from_millis(20))));
    child.kill().unwrap();
    let exited = watch
        .as_ref()
        .map(|watch| watch.wait(Some(Duration::from_secs(5))));
    child.wait().unwrap();

    assert!(!live.unwrap().unwrap());
    assert!(exited.unwrap().unwrap());
    assert!(watch.unwrap().wait(Some(Duration::ZERO)).unwrap());
    assert!(
        ExitWatch::new(child.id())
            .unwrap()
            .wait(Some(Duration::ZERO))
            .unwrap()
    );
}

#[test]
fn invalid_pid_is_rejected_without_watching_another_process() {
    for invalid in [0, u32::MAX] {
        assert!(matches!(
            ExitWatch::new(invalid),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput
                && error.to_string() == "expected a positive PID"
        ));
    }
}

#[test]
fn the_loader_lists_the_executable_and_distribution_libraries() {
    let loaded = images::try_loaded().unwrap();
    assert!(loaded.contains(&std::env::current_exe().unwrap()));
    assert!(
        loaded.iter().any(|path| {
            path.file_name().is_some_and(|name| name == "libc.so.6")
                && images::is_system_image(path)
        }),
        "{loaded:?}"
    );
    for untrusted in [
        "/usr/local/lib/foreign.so",
        "/usr/lib/vst3/foreign.so",
        "/tmp/foreign.so",
    ] {
        assert!(
            !images::is_system_image(Path::new(untrusted)),
            "{untrusted}"
        );
    }
}

#[test]
fn qos_readback_is_unsupported() {
    assert_eq!(
        qos::current().unwrap_err().kind(),
        std::io::ErrorKind::Unsupported
    );
}

#[test]
fn a_fatal_signal_writes_the_shared_crash_record() {
    use std::os::unix::process::ExitStatusExt;
    use summoner_sys::crash;

    const RUN_CRASH_CHILD: &str = "SUMMONER_TEST_LINUX_CRASH_CHILD";
    if std::env::var_os(RUN_CRASH_CHILD).is_some() {
        crash::install_to_stderr();
        crash::raise_segv();
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_fatal_signal_writes_the_shared_crash_record",
            "--nocapture",
        ])
        .env(RUN_CRASH_CHILD, "1")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.signal(), Some(libc::SIGSEGV), "{report}");
    assert_eq!(
        report.matches("==== summoner-host crash ====").count(),
        1,
        "{report}"
    );
    assert!(
        report.contains("Signal: SIGSEGV (11)") && report.contains("Backtrace:"),
        "{report}"
    );
    assert!(report.contains("[summoner-host] FATAL SIGSEGV"), "{report}");
}
