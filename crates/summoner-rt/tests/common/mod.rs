//! The tests' harness: the shipped `ChainState` on a real region, one block per step, and a test peer that acknowledges
//! each block itself (nothing depends on a child).
#![allow(dead_code, clippy::disallowed_methods, clippy::disallowed_types)]

use std::sync::Arc;
use std::sync::atomic::Ordering;
pub use summoner_proto::layout::*;
pub use summoner_rt::{
    AudioCounters, ChainLink, ChainState, ChildPage, MidiEvent, Region, Tempo, Visit,
};

pub const B: usize = 64;
pub const ON: [u8; 3] = [0x90, 60, 100];
pub const OFF: [u8; 3] = [0x80, 60, 0];
pub const RELEASE: [[u8; 3]; 3] = [OFF, [0xb0, 66, 0], [0xb0, 64, 0]];

pub fn ev(frame: u64, bytes: [u8; 3]) -> MidiEvent {
    MidiEvent::new(frame, bytes)
}

pub fn at(offset: usize, bytes: &[[u8; 3]]) -> Vec<(usize, [u8; 3])> {
    bytes.iter().map(|&e| (offset, e)).collect()
}

/// A running visit of a loop `[start, end)` at `pos`.
pub fn visit(pos: u64, start: u64, end: u64) -> Visit {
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

pub struct Harness {
    pub link: ChainLink,
    pub state: ChainState,
    pub counters: AudioCounters,
    pub block: u64,
}

impl Harness {
    pub fn new() -> Self {
        Self::with_midi(Geometry::stereo(B as u32).max_midi)
    }

    /// A region whose slots hold at most `capacity` MIDI events.
    pub fn with_midi(capacity: u32) -> Self {
        let mut geo = Geometry::stereo(B as u32);
        geo.max_midi = capacity;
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

    pub fn ack(&self) {
        let r = &self.link.region;
        let seq = r.seq().load(Ordering::Acquire);
        r.slot(seq).u64(R_ECHO).store(seq, Ordering::Relaxed);
        r.slot(seq)
            .u32(R_STATUS)
            .store(ST_PROCESSED, Ordering::Relaxed);
        r.ack().store(seq, Ordering::Release);
    }

    /// One block: the MIDI the chain staged for it (offset, bytes), then the peer's acknowledgement.
    pub fn step(&mut self, mut v: Visit, events: &[MidiEvent]) -> Vec<(usize, [u8; 3])> {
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
