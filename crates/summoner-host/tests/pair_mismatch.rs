//! A mismatched host/child pair through the summoner supervisor: a child that exits 6 (`EXIT_PAIR_MISMATCH`: its
//! `hello` carried more descriptors than it takes, `reader_edges` shows the real child doing so) before its `hello` is
//! verified is the pairing's fault. One loud error, every chain down as `PairMismatch` (`incompatible` on the wire),
//! the exhausted state at once, no attempt counted, no respawn however far the clock moves, no slot blamed; counted
//! with the incompatible children. `plugin.restartHost` respawns exactly once (the same pair fails the same way).
//! Mutation `--cfg mutant_pair_mismatch_respawns` (an ordinary death: the backoff armed) fails it.
//!
//! Every terminal end says why: `Event::Terminal {reason}` comes just before `Exhausted`, the pair mismatch's own
//! reason here, and the last death's (`Crash`) when a child that keeps dying uses up the attempts. Mutation
//! `--cfg mutant_terminal_unannounced` (`Exhausted` alone) fails both.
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
    // It waits before it exits, so our hello is written and left unread: on Linux the stream then ends in a reset,
    // not an EOF (mutation `mutant_reset_before_hello_is_crash` fails this there).
    std::fs::write(&child, "#!/bin/sh\nsleep 0.3\nexit 6\n").unwrap();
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
    assert_terminal_before_exhausted(&seen, DownReason::PairMismatch);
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

/// How many child exits `seen` holds.
fn exits(seen: &[Event]) -> usize {
    seen.iter()
        .filter(|e| matches!(e, Event::ChildExited { .. }))
        .count()
}

/// `Event::Terminal {reason: want}` is the event just before the last `Exhausted`.
fn assert_terminal_before_exhausted(seen: &[Event], want: DownReason) {
    let at = seen
        .iter()
        .rposition(|e| matches!(e, Event::Exhausted))
        .expect("exhausted");
    assert!(
        at > 0 && matches!(&seen[at - 1], Event::Terminal { reason } if *reason == want),
        "Terminal {{{want:?}}} just before Exhausted: {seen:?}"
    );
}

/// A child that dies before every hello (exit 1: an ordinary death) is respawned until the attempts are used up;
/// the end is terminal with the last death's reason, `Crash`.
#[test]
fn a_crash_loop_ends_terminal_with_the_last_deaths_reason() {
    let dir = scratch("crash-loop");
    let child = dir.join("dying-child");
    std::fs::write(&child, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::new(child, SR, state_hasher());
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    let mut seen = Vec::new();
    let until = Instant::now() + Duration::from_secs(20);
    let exhausted = |seen: &[Event]| seen.iter().any(|e| matches!(e, Event::Exhausted));
    // One child is alive per clock move: the first from the start, then one per move past its backoff (none spawns
    // while the backoff waits on the manual clock). So the exits to wait for are the moves made, plus one.
    let mut moves = 0;
    while !exhausted(&seen) {
        assert!(Instant::now() < until, "not exhausted in 20 s: {seen:?}");
        // That child's own exit first, in real time: a clock moved while the shell is still starting would pass its
        // hello deadline (a deadline kill, `Protocol`), not the crash under test. Then past every backoff.
        while exits(&seen) <= moves && !exhausted(&seen) {
            assert!(Instant::now() < until, "no child exit in 20 s: {seen:?}");
            if let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
                seen.push(e);
            }
        }
        if exhausted(&seen) {
            break;
        }
        clock.advance(Duration::from_secs(60));
        moves += 1;
        let (btx, brx) = sync_channel(1);
        bridge
            .send(Command::Barrier(btx))
            .map_err(|_| "busy")
            .unwrap();
        brx.recv_timeout(Duration::from_secs(10)).unwrap();
        while let Ok(e) = rx.recv_timeout(Duration::from_millis(50)) {
            seen.push(e);
        }
    }
    assert_terminal_before_exhausted(&seen, DownReason::Crash);
    assert_eq!(c.child_state(), ChildState::Exhausted);
    assert!(
        c.child_respawns() >= 1,
        "it was respawned before it gave up"
    );
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// N4 the same way: a child that exits 2 (a usage error) after our hello was written and left unread (on Linux its
/// stream ends in a reset, not an EOF) is the host application's usage error, terminal and unblamed, never a crash.
/// Mutation `mutant_reset_before_hello_is_crash` fails it on Linux.
#[test]
fn a_usage_exit_with_the_hello_unread_is_terminal_not_a_crash() {
    let dir = scratch("usage-unread");
    let child = dir.join("usage-child");
    std::fs::write(&child, "#!/bin/sh\nsleep 0.3\nexit 2\n").unwrap();
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = Config::new(child, SR, state_hasher());
    let clock = summoner::clock::ManualClock::new();
    cfg.clock = clock.clone();
    let (tx, rx) = sync_channel(4096);
    let bridge = Bridge::start(cfg, tx).expect("the supervisor starts");
    let c = bridge.counters().clone();
    bridge
        .send(Command::Load {
            key: 6,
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
                key: 6,
                reason: DownReason::Usage
            }
        )),
        "{seen:?}"
    );
    assert_terminal_before_exhausted(&seen, DownReason::Usage);
    assert!(!seen.iter().any(|e| matches!(e, Event::Quarantined { .. })));
    assert_eq!(c.child_usage_exits(), 1);
    assert_eq!(c.attempts(), 0, "no attempt counted");
    bridge.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
