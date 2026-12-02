//! Overlapping same-pitch notes on a running chain: a later scheduled note-on for a key its channel already holds
//! re-attacks it (a note-off for the key, then the note-on, at the same offset), and the later note's off ends it. The
//! same pitch on another channel is another key. With one free MIDI slot the off is staged and the on is dropped and
//! counted, never an on without its off.
#![cfg(not(loom))]
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use common::*;

fn unlooped(pos: u64) -> Visit {
    visit(pos, 0, 0)
}

/// Mutation `mutant_no_reattack` fails it (the later on refused: the earlier note rings on).
#[test]
fn a_later_same_pitch_on_reattacks_the_held_key() {
    let mut h = Harness::new();
    let got = h.step(unlooped(0), &[ev(10, ON), ev(20, ON), ev(30, OFF)]);
    assert_eq!(got, vec![(10, ON), (20, OFF), (20, ON), (30, OFF)]);
    assert!(h.state.held().is_empty());
}

#[test]
fn the_same_pitch_on_another_channel_is_not_a_reattack() {
    let mut h = Harness::new();
    let on1 = [0x91, 60, 100];
    let got = h.step(unlooped(0), &[ev(10, ON), ev(20, on1)]);
    assert_eq!(got, vec![(10, ON), (20, on1)]);
    assert!(h.state.held().is_held(0, 60) && h.state.held().is_held(1, 60));
}

/// Mutation `mutant_no_reattack` fails it.
#[test]
fn a_reattack_with_one_free_slot_stages_the_off_and_drops_the_on() {
    let mut h = Harness::with_midi(2);
    let got = h.step(unlooped(0), &[ev(10, ON), ev(20, ON)]);
    assert_eq!(got, vec![(10, ON), (20, OFF)]);
    assert_eq!(
        AudioCounters::get(&h.counters.midi_dropped),
        1,
        "the on is dropped and counted"
    );
    assert!(h.state.held().is_empty());
}
