//! The safe API over the host program's system calls: watch a child process exit through the kernel (a kqueue
//! `NOTE_EXIT` on macOS, a pidfd on Linux, a process handle on Windows, so a reused pid is never mistaken for it), read
//! the calling thread's QoS class, and take a SHA-256. The child is this program itself, run again in its short-lived
//! child mode, so the example is the same on every OS.
//! Run it with `cargo run -p summoner-sys --example summoner_sys_quickstart`.
use std::process::{Command, Stdio};
use std::time::Duration;

use summoner_sys::exit_watch::ExitWatch;

/// Set in the child's environment: the program sleeps briefly and exits instead of running the example.
const CHILD: &str = "SUMMONER_QUICKSTART_CHILD";

fn main() {
    if std::env::var_os(CHILD).is_some() {
        std::thread::sleep(Duration::from_millis(200));
        return;
    }
    let me = std::env::current_exe().expect("this program's path");
    let mut child = Command::new(me)
        .env(CHILD, "1")
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn the child");
    // Registered once on this pid: the watch fires at the exit, before the child is reaped.
    let watch = ExitWatch::new(child.id()).expect("the exit watch");
    let gone = watch.wait(Some(Duration::from_secs(10))).expect("the wait");
    assert!(gone, "the child exits within the timeout");
    child.wait().expect("reap the child");

    match summoner_sys::qos::current() {
        Ok((qos, priority)) => {
            println!("the child exited; this thread runs at {qos:?} (relative priority {priority})")
        }
        // Linux and Windows have no thread QoS class: the read is a typed Unsupported, never a made-up class.
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
            println!("the child exited; this OS has no thread QoS class ({e})")
        }
        Err(e) => panic!("this thread's QoS class: {e}"),
    }

    let digest = summoner_sys::sha256::hex(b"abc");
    // The well-known test vector: 64 hex digits, starting `ba7816bf`.
    assert!(digest.len() == 64 && digest.starts_with("ba7816bf"));
    println!("sha256(\"abc\") = {digest}");
}

#[test]
fn the_example_runs() {
    main();
}
