//! A mismatched host/child pair through the summoner supervisor: a child that exits 6 (`EXIT_PAIR_MISMATCH`: its
//! `hello` carried more descriptors than it takes, `reader_edges` shows the real child doing so) before its `hello` is
//! verified is the pairing's fault. One loud error, every chain down as `PairMismatch` (`incompatible` on the wire),
//! the exhausted state at once, no attempt counted, no respawn however far the clock moves, no slot blamed; counted
//! with the incompatible children. `plugin.restartHost` respawns exactly once (the same pair fails the same way).
//! Mutation `--cfg mutant_pair_mismatch_respawns` (an ordinary death: the backoff armed) fails it.
#![cfg(unix)]
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod common;

use common::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};
use summoner::supervisor::{Bridge, ChildState, Command, Config, DownReason, Event};

fn until_exhausted(rx: &Receiver<Event>) -> Vec<Event> {
    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
            let done = matches!(e, Event::Exhausted);
            seen.push(e);
            if done {
                return seen;
            }
        }
    }
    panic!("not exhausted in 10 s: {seen:?}");
}

fn barrier_after(bridge: &Bridge, clock: &summoner::clock::ManualClock) {
    for _ in 0..4 {
        clock.advance(Duration::from_secs(10));
        let (btx, brx) = sync_channel(1);
        bridge
            .send(Command::Barrier(btx))
            .map_err(|_| "busy")
            .unwrap();
        brx.recv_timeout(Duration::from_secs(10)).unwrap();
    }
}

#[test]
fn a_pair_mismatch_exit_before_hello_is_terminal_and_unblamed() {
    let dir = scratch("pair-mismatch");
    let child = dir.join("mismatched-child");
    std::fs::write(&child, "#!/bin/sh\nexit 6\n").unwrap();
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::new(child, SR, state_hasher());
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    bridge
        .send(Command::Load {
            key: 5,
            spec: spec(&[r#"{"format":"fake","fake":{"name":"g"}}"#]),
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let seen = until_exhausted(&rx);
    assert!(
        seen.iter().any(|e| matches!(
            e,
            Event::ChainDown {
                key: 5,
                reason: DownReason::PairMismatch
            }
        )),
        "{seen:?}"
    );
    assert_eq!(DownReason::PairMismatch.wire_word(), "incompatible");
    assert!(!seen.iter().any(|e| matches!(e, Event::ChildUp { .. })));
    assert!(!seen.iter().any(|e| matches!(e, Event::Quarantined { .. })));
    assert_eq!(c.child_incompatible(), 1);
    assert_eq!(c.attempts(), 0, "no attempt counted");
    assert_eq!(c.child_state(), ChildState::Exhausted);
    barrier_after(&bridge, &clock);
    assert_eq!(c.child_respawns(), 0, "however far the clock moves");
    // plugin.restartHost: one respawn, the same exit, exhausted again; never a loop.
    bridge
        .send(Command::RestartHost)
        .map_err(|_| "busy")
        .unwrap();
    until_exhausted(&rx);
    assert_eq!(c.child_incompatible(), 2);
    barrier_after(&bridge, &clock);
    assert_eq!(c.child_incompatible(), 2, "no loop");
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
