//! A running loop's natural wrap release, on the shipped `ChainState` and a real region: a note or a pedal sounding
//! across a loop's end is released at the first sample of the next pass, for a loop starting at zero as for one starting
//! inside the timeline, and a loop whose events all end before its end sends nothing extra there. A test peer
//! acknowledges each block itself, so nothing depends on a child.
#![cfg(not(loom))]
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
use summoner_proto::layout::*;
use summoner_rt::{
    AudioCounters, ChainLink, ChainState, ChildPage, MidiEvent, Region, Tempo, Visit,
};

const B: usize = 64;
const ON: [u8; 3] = [0x90, 60, 100];
const OFF: [u8; 3] = [0x80, 60, 0];
const RELEASE: [[u8; 3]; 3] = [OFF, [0xb0, 66, 0], [0xb0, 64, 0]];

fn ev(frame: u64, bytes: [u8; 3]) -> MidiEvent {
    MidiEvent::new(frame, bytes)
}

fn at(offset: usize, bytes: &[[u8; 3]]) -> Vec<(usize, [u8; 3])> {
    bytes.iter().map(|&e| (offset, e)).collect()
}

/// A running visit of a loop `[start, end)` at `pos`.
fn visit(pos: u64, start: u64, end: u64) -> Visit {
    Visit {
        block: 1,
        offset: 0,
        len: B,
        total: B,
        pos,
        block_pos: pos,
        loop_start: start,
        loop_frames: end,
        sample_rate: 48_000.0,
        tempo: Tempo::default(),
        playing: true,
        release: false,
    }
}

struct Harness {
    link: ChainLink,
    state: ChainState,
    counters: AudioCounters,
    block: u64,
}

impl Harness {
    fn new() -> Self {
        let geo = Geometry::stereo(B as u32);
        let (region, _) = Region::create(geo, 7, 48_000.0, 0).unwrap();
        let (page, _) = ChildPage::create().unwrap();
        let state = ChainState::new(region.instance_id(), 1, 0, B, 0);
        let mut link = ChainLink::new(
            Arc::new(region),
            Arc::new(page),
            0,
            1,
            false,
            0,
            Arc::from([]),
        );
        link.render = None;
        Self {
            link,
            state,
            counters: AudioCounters::default(),
            block: 0,
        }
    }

    fn ack(&self) {
        let r = &self.link.region;
        let seq = r.seq().load(Ordering::Acquire);
        r.slot(seq).u64(R_ECHO).store(seq, Ordering::Relaxed);
        r.slot(seq)
            .u32(R_STATUS)
            .store(ST_PROCESSED, Ordering::Relaxed);
        r.ack().store(seq, Ordering::Release);
    }

    /// One block: the MIDI the chain staged for it (offset, bytes), then the peer's acknowledgement.
    fn step(&mut self, mut v: Visit, events: &[MidiEvent]) -> Vec<(usize, [u8; 3])> {
        self.block += 1;
        v.block = self.block;
        let mut left = [0.0; B];
        let mut right = [0.0; B];
        let published = self.state.visit(
            &self.link,
            &v,
            [&mut left[..], &mut right[..]],
            events,
            &[],
            &self.counters,
        );
        assert!(published, "a whole block publishes");
        let r = &self.link.region;
        let slot = r.slot(r.seq().load(Ordering::Acquire));
        let midi = (0..slot.u32(S_MIDI_COUNT).load(Ordering::Relaxed) as usize)
            .map(|i| {
                let words = slot.midi(i);
                let b = words[2].load(Ordering::Relaxed).to_le_bytes();
                (
                    words[0].load(Ordering::Relaxed) as usize,
                    [b[0], b[1], b[2]],
                )
            })
            .collect();
        self.ack();
        midi
    }
}

/// A loop starting inside the timeline: the note sounding across its end is released at the wrap.
#[test]
fn a_ranged_loop_releases_a_crossing_note_at_its_wrap() {
    let mut h = Harness::new();
    assert_eq!(h.step(visit(64, 32, 128), &[ev(100, ON)]), at(36, &[ON]));
    assert_eq!(h.step(visit(32, 32, 128), &[]), at(0, &RELEASE));
    assert!(h.state.held().is_empty());
}

/// A loop starting at zero releases a note sounding across its end at the wrap, as a ranged one does (the deferred
/// edge of a visit ending at the end included). Mutation `mutant_zero_start_no_wrap_release` fails it.
#[test]
fn a_zero_start_loop_releases_a_crossing_note_at_its_wrap() {
    let mut h = Harness::new();
    assert_eq!(h.step(visit(64, 0, 128), &[ev(100, ON)]), at(36, &[ON]));
    assert_eq!(h.step(visit(128, 0, 128), &[]), at(0, &RELEASE));
    assert!(h.state.held().is_empty());
}

/// Several zero-start wraps in one block: each releases, then the same key at zero is admitted again. Mutation
/// `mutant_zero_start_no_wrap_release` fails it.
#[test]
fn several_zero_start_wraps_retrigger_the_same_key_after_each_release() {
    let mut h = Harness::new();
    let mut want = at(0, &[ON]);
    for k in [16, 32, 48] {
        want.extend(at(k, &RELEASE));
        want.extend(at(k, &[ON]));
    }
    assert_eq!(h.step(visit(0, 0, 16), &[ev(0, ON)]), want);
}

/// A pedal held across a zero-start loop's end with no note held is lifted at the wrap (only the sustain controller, off). Mutation
/// `mutant_zero_start_no_wrap_release` fails it.
#[test]
fn a_pedal_across_a_zero_start_wrap_is_lifted() {
    let mut h = Harness::new();
    h.step(
        visit(64, 0, 128),
        &[
            ev(80, [0xb2, 64, 127]),
            ev(81, [0x92, 60, 100]),
            ev(90, [0x82, 60, 0]),
        ],
    );
    assert!(h.state.held().is_pedal_down(2));
    assert_eq!(h.step(visit(128, 0, 128), &[]), at(0, &[[0xb2, 64, 0]]));
    assert!(h.state.held().is_empty());
}

/// A whole loop whose notes end inside it sends nothing extra at its wrap: the release finds nothing held.
#[test]
fn a_whole_loop_with_contained_notes_sends_nothing_extra_at_its_wrap() {
    let mut h = Harness::new();
    let events = [ev(10, ON), ev(50, OFF)];
    assert_eq!(h.step(visit(0, 0, 128), &events), vec![(10, ON), (50, OFF)]);
    assert!(h.step(visit(64, 0, 128), &events).is_empty());
    assert_eq!(
        h.step(visit(128, 0, 128), &events),
        vec![(10, ON), (50, OFF)]
    );
    assert!(h.state.held().is_empty());
}
