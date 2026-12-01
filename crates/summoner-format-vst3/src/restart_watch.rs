//! The latency watch: a `kLatencyChanged` that arrives before the processor's latency moves.
//!
//! A plugin may raise `restartComponent (kLatencyChanged)` from its controller before its processor reports the new
//! latency (two threads of its own, or a controller that announces first). Taken as "nothing changed" at that poll,
//! the announcement would be gone by the time the latency moves, and the change would never be applied. So an
//! announcement at the active latency arms a watch: each later poll reads the latency again, until it moves (then
//! the re-activation, as if the announcement had just arrived) or [`RESTART_WATCH`] passes since the newest
//! announcement (then [`Step::Expired`] once, and the watch ends). A newer announcement re-arms it; nothing stacks.
//! Message thread only; the clock is the caller's, so the steps are tested with no waiting.

use std::time::Instant;
use summoner_proc::RESTART_WATCH;

/// One poll's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// No announcement and no watch: nothing to do.
    Idle,
    /// The latency moved (at the announcement, or while watched): re-activate.
    Moved,
    /// Watched, unmoved, inside the bound: poll again soon.
    Awaiting,
    /// Watched past the bound with no move: the watch ends here, once.
    Expired,
}

/// The watch's state: the newest announcement still waiting for the latency to move, if any.
#[derive(Debug, Default)]
pub(crate) struct LatencyWatch {
    since: Option<Instant>,
}

impl LatencyWatch {
    /// One poll at `now`. `announced`: a `kLatencyChanged` (alone) arrived since the last poll. `moved`: whether the
    /// plugin's latency now differs from the active processor's; called only when there is an announcement or a watch,
    /// so an idle slot costs no query.
    pub(crate) fn step(
        &mut self,
        now: Instant,
        announced: bool,
        moved: impl FnOnce() -> bool,
    ) -> Step {
        if announced {
            // The mutant: the announcement taken as nothing when the latency has not moved yet (the lost restart).
            if cfg!(mutant_restart_watch_off) {
                self.since = None;
                return if moved() { Step::Moved } else { Step::Idle };
            }
            self.since = Some(now);
        }
        let Some(since) = self.since else {
            return Step::Idle;
        };
        if moved() {
            self.since = None;
            Step::Moved
        } else if now.saturating_duration_since(since) >= RESTART_WATCH {
            self.since = None;
            Step::Expired
        } else {
            Step::Awaiting
        }
    }

    /// The watch ends without a step (a full re-activation was asked for anyway, which reads the latency again).
    pub(crate) fn clear(&mut self) {
        self.since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use summoner_proc::RESTART_WATCH_POLL;

    /// Polls `w` from `t0` at the host's watch pace for `span`, the latency moving at `moves_at` (never: `None`), with
    /// one announcement at `t0`. Returns every non-idle step and its offset.
    fn run(
        w: &mut LatencyWatch,
        t0: Instant,
        span: Duration,
        moves_at: Option<Duration>,
    ) -> Vec<(Duration, Step)> {
        let mut out = Vec::new();
        let mut at = Duration::ZERO;
        while at <= span {
            let moved = moves_at.is_some_and(|m| at >= m);
            let s = w.step(t0 + at, at.is_zero(), || moved);
            if s != Step::Idle {
                out.push((at, s));
            }
            at += RESTART_WATCH_POLL;
        }
        out
    }

    #[test]
    fn an_announcement_before_the_latency_moves_is_applied_when_it_moves() {
        let t0 = Instant::now();
        let mut w = LatencyWatch::default();
        let steps = run(
            &mut w,
            t0,
            Duration::from_secs(3),
            Some(Duration::from_millis(150)),
        );
        let moved: Vec<_> = steps.iter().filter(|(_, s)| *s == Step::Moved).collect();
        assert_eq!(
            moved,
            [&(Duration::from_millis(150), Step::Moved)],
            "{steps:?}"
        );
        assert!(
            steps.iter().all(|(at, s)| *s == Step::Moved
                || (*s == Step::Awaiting && *at < Duration::from_millis(150))),
            "{steps:?}"
        );
        assert!(!steps.iter().any(|(_, s)| *s == Step::Expired), "{steps:?}");
    }

    #[test]
    fn an_announcement_that_never_shows_expires_exactly_once_at_the_bound() {
        let t0 = Instant::now();
        let mut w = LatencyWatch::default();
        let steps = run(&mut w, t0, RESTART_WATCH * 3, None);
        let expired: Vec<_> = steps.iter().filter(|(_, s)| *s == Step::Expired).collect();
        assert_eq!(expired, [&(RESTART_WATCH, Step::Expired)], "{steps:?}");
        assert!(
            steps
                .iter()
                .all(|(at, s)| *s == Step::Expired || *at < RESTART_WATCH),
            "nothing after the end: {steps:?}"
        );
    }

    #[test]
    fn a_newer_announcement_re_arms_the_watch_from_itself() {
        let t0 = Instant::now();
        let mut w = LatencyWatch::default();
        assert_eq!(w.step(t0, true, || false), Step::Awaiting);
        let again = t0 + Duration::from_millis(1500);
        assert_eq!(w.step(again, true, || false), Step::Awaiting);
        // Past the first announcement's bound, inside the newer one's: still watched.
        assert_eq!(
            w.step(
                t0 + RESTART_WATCH + Duration::from_millis(10),
                false,
                || false
            ),
            Step::Awaiting
        );
        assert_eq!(
            w.step(again + RESTART_WATCH, false, || false),
            Step::Expired
        );
        assert_eq!(
            w.step(again + RESTART_WATCH * 2, false, || false),
            Step::Idle
        );
    }

    #[test]
    fn an_announcement_at_a_moved_latency_applies_at_once_and_an_idle_slot_is_never_queried() {
        let t0 = Instant::now();
        let mut w = LatencyWatch::default();
        assert_eq!(w.step(t0, true, || true), Step::Moved);
        assert_eq!(
            w.step(t0 + RESTART_WATCH_POLL, false, || panic!(
                "queried with no announcement and no watch"
            )),
            Step::Idle
        );
        assert_eq!(w.step(t0, true, || false), Step::Awaiting);
        w.clear();
        assert_eq!(
            w.step(t0 + RESTART_WATCH_POLL, false, || panic!(
                "queried after clear"
            )),
            Step::Idle
        );
    }
}
