//! Evidence for negotiated host parameter edits. The edit and process clocks each have one writer.
//! An exhausted clock is permanently uncertain for the life of this instance.
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

#[derive(Default)]
struct Epoch(AtomicU64);

impl Epoch {
    fn begin(&self) {
        let current = self.0.load(SeqCst);
        let next = if current < u64::MAX - 1 && current.is_multiple_of(2) {
            current + 1
        } else {
            u64::MAX
        };
        self.0.store(next, SeqCst);
    }

    fn finish(&self) {
        let current = self.0.load(SeqCst);
        self.0.store(current.saturating_add(1), SeqCst);
    }

    fn idle(&self) -> Option<u64> {
        let stamp = self.0.load(SeqCst);
        stamp.is_multiple_of(2).then_some(stamp)
    }

    fn poison(&self) {
        self.0.store(u64::MAX, SeqCst);
    }
}

#[derive(Default)]
pub(super) struct Parameter {
    // The message thread publishes the accepted sequence and normalized f32 bits together.
    wanted: AtomicU64,
    delivered: AtomicU32,
}

impl Parameter {
    fn accept(&self, sequence: u32, value: f32) {
        self.wanted.store(
            (u64::from(sequence) << 32) | u64::from(value.to_bits()),
            SeqCst,
        );
    }

    pub(super) fn matching(&self, value: f32) -> Option<u32> {
        let wanted = self.wanted.load(SeqCst);
        let sequence = (wanted >> 32) as u32;
        (sequence != 0 && wanted as u32 == value.to_bits()).then_some(sequence)
    }

    pub(super) fn delivered(&self, sequence: u32) {
        self.delivered.store(sequence, SeqCst);
    }

    fn is_covered(&self) -> bool {
        (self.wanted.load(SeqCst) >> 32) as u32 <= self.delivered.load(SeqCst)
    }

    pub(super) fn invalidate(&self) {
        self.delivered.store(0, SeqCst);
    }
}

#[derive(Default)]
pub(super) struct Receipts {
    edit: Epoch,
    process: Epoch,
    /// Moved only by a replaced component state or processor ([`Receipts::invalidate`]), never by an edit: what a
    /// block's delivery re-check judges ([`Delivery::state_stable`]).
    state: Epoch,
    accepted: AtomicU32,
}

#[derive(PartialEq, Eq)]
pub(super) struct Snapshot {
    edit: u64,
    process: u64,
    accepted: u32,
}

impl Receipts {
    /// On the message thread. Hold its epoch open until queue publication is complete.
    pub(super) fn accept(
        &self,
        parameter: &Parameter,
        value: f32,
        queue: impl FnOnce(),
    ) -> Option<u64> {
        self.edit.begin();
        let seq = self.accepted.load(SeqCst).checked_add(1);
        if let Some(seq) = seq.filter(|_| self.edit.0.load(SeqCst) != u64::MAX) {
            parameter.accept(seq, value);
            self.accepted.store(seq, SeqCst);
        } else {
            self.edit.poison();
        }
        queue();
        self.edit.finish();
        seq.filter(|_| self.edit.idle().is_some()).map(u64::from)
    }

    pub(super) fn block(&self) -> Option<Delivery<'_>> {
        if self.accepted.load(SeqCst) == 0 {
            return None;
        }
        self.process.begin();
        Some(Delivery {
            receipts: self,
            edit: self.edit.idle(),
            state: self.state.idle(),
        })
    }

    pub(super) fn snapshot(&self) -> Option<Snapshot> {
        let process = self.process.idle()?;
        let edit = self.edit.idle()?;
        let accepted = self.accepted.load(SeqCst);
        (accepted != 0).then_some(Snapshot {
            edit,
            process,
            accepted,
        })
    }

    pub(super) fn captured<'a>(
        &self,
        snapshot: Option<Snapshot>,
        parameters: impl Iterator<Item = &'a Parameter>,
    ) -> Option<u64> {
        let snapshot = snapshot?;
        (parameters.into_iter().all(Parameter::is_covered) && self.snapshot()? == snapshot)
            .then_some(u64::from(snapshot.accepted))
    }

    /// A replaced component state or processor invalidates earlier proof.
    pub(super) fn invalidate<'a>(&self, parameters: impl Iterator<Item = &'a Parameter>) {
        if self.accepted.load(SeqCst) != 0 {
            self.edit.begin();
            self.state.begin();
            parameters.for_each(Parameter::invalidate);
            self.state.finish();
            self.edit.finish();
        }
    }
}

pub(super) struct Delivery<'a> {
    receipts: &'a Receipts,
    edit: Option<u64>,
    state: Option<u64>,
}

impl Delivery<'_> {
    pub(super) fn stable(&self) -> bool {
        self.edit.is_some() && self.edit == self.receipts.edit.idle()
    }

    /// No component state or processor replaced since the block began (an edit of another parameter meanwhile does
    /// not void this block's deliveries: its own sequence is not among them). The re-check after a block's delivery
    /// stores. `--cfg mutant_recheck_any_epoch` (never in a normal build): judged by the edit epoch too, as before;
    /// `an_edit_meanwhile_keeps_the_blocks_deliveries_and_a_state_set_voids_them` fails.
    pub(super) fn state_stable(&self) -> bool {
        if cfg!(mutant_recheck_any_epoch) {
            return self.stable();
        }
        self.state.is_some() && self.state == self.receipts.state.idle()
    }

    // A failed processor call may have partially changed the component.
    pub(super) fn invalidate<'a>(&self, parameters: impl Iterator<Item = &'a Parameter>) {
        parameters.for_each(Parameter::invalidate);
    }
}

impl Drop for Delivery<'_> {
    fn drop(&mut self) {
        self.receipts.process.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn superseded_value_and_second_parameter_require_real_delivery() {
        let r = Receipts::default();
        let gain = Parameter::default();
        let other = Parameter::default();
        assert_eq!(r.accept(&gain, 0.5, || {}), Some(1));
        assert_eq!(r.accept(&other, 0.25, || {}), Some(2));
        assert_eq!(r.accept(&gain, 0.75, || {}), Some(3));
        assert_eq!(gain.matching(0.5), None);
        assert_eq!(gain.matching(0.75), Some(3));
        {
            let block = r.block().unwrap();
            assert!(block.stable());
            gain.delivered(3);
            assert!(r.snapshot().is_none());
        }
        assert_eq!(r.captured(r.snapshot(), [&gain, &other].into_iter()), None);
        other.delivered(2);
        assert_eq!(
            r.captured(r.snapshot(), [&gain, &other].into_iter()),
            Some(3)
        );
        r.invalidate([&gain, &other].into_iter());
        assert_eq!(r.captured(r.snapshot(), [&gain, &other].into_iter()), None);
    }

    #[test]
    fn overlapping_processing_or_editing_cannot_certify_the_same_snapshot() {
        let r = Receipts::default();
        let p = Parameter::default();
        r.accept(&p, 0.5, || {});
        p.delivered(1);
        let snapshot = r.snapshot();
        {
            let block = r.block().unwrap();
            r.accept(&p, 0.75, || {});
            assert!(!block.stable());
        }
        p.delivered(2);
        assert_eq!(r.captured(snapshot, [&p].into_iter()), None);
        let snapshot = r.snapshot();
        drop(r.block());
        assert_eq!(r.captured(snapshot, [&p].into_iter()), None);
        assert_eq!(r.captured(r.snapshot(), [&p].into_iter()), Some(2));
    }

    #[test]
    fn a_failed_block_invalidates_previously_delivered_edits() {
        let r = Receipts::default();
        let p = Parameter::default();
        r.accept(&p, 0.5, || {});
        p.delivered(1);
        assert_eq!(r.captured(r.snapshot(), [&p].into_iter()), Some(1));
        {
            let block = r.block().unwrap();
            block.invalidate([&p].into_iter());
        }
        assert_eq!(r.captured(r.snapshot(), [&p].into_iter()), None);
    }

    #[test]
    fn sequence_and_snapshot_clocks_cannot_wrap() {
        let r = Receipts::default();
        let p = Parameter::default();
        r.accepted.store(u32::MAX, SeqCst);
        let mut queued = false;
        assert_eq!(r.accept(&p, 0.75, || queued = true), None);
        assert!(queued);
        assert!(r.snapshot().is_none());
        r.process.0.store(u64::MAX - 1, SeqCst);
        drop(r.block());
        assert_eq!(r.process.0.load(SeqCst), u64::MAX);
        assert!(r.snapshot().is_none());
    }

    /// The delivery re-check: an edit of another parameter during the block keeps the block's
    /// deliveries (`state_stable`), while a replaced component state voids them.
    #[test]
    fn an_edit_meanwhile_keeps_the_blocks_deliveries_and_a_state_set_voids_them() {
        let r = Receipts::default();
        let (a, b) = (Parameter::default(), Parameter::default());
        r.accept(&a, 0.5, || {});
        {
            let block = r.block().unwrap();
            r.accept(&b, 0.25, || {});
            assert!(!block.stable(), "the edit epoch moved");
            assert!(
                block.state_stable(),
                "no state was replaced: a's delivery stands"
            );
        }
        {
            let block = r.block().unwrap();
            r.invalidate([&a, &b].into_iter());
            assert!(
                !block.state_stable(),
                "a replaced state voids the block's deliveries"
            );
        }
    }
}
