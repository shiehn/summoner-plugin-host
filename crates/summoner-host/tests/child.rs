//! The child's own behaviour, beyond what the host application's bridge tests cover: the orphan watch,
//! `latency.changed`, the crash log. The child runs under the summoner supervisor (`summoner::supervisor`, the
//! pinned crate) where a supervisor is the right parent; the orphan test needs a parent it can kill, so it re-runs this
//! test binary as that parent.
//!
//! Every process a test starts is ended by its recorded pid (never by name).
// The host over a unix socket on fd 3 (socketpairs, descriptor passing, process groups): unix only. The
// Windows host is driven through the supervisor (the other tests) and tests/windows_*.rs.
#![cfg(unix)]
#![forbid(unsafe_code)]

use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use summoner::supervisor::{Command, Config, Event};
use summoner_proto::layout::Geometry;
use summoner_sys::exit_watch::ExitWatch;

mod common;
use common::*;

/// One block for the orphan watch's bound: 512 frames at 48 kHz (10.7 ms).
const BLOCK: Duration = Duration::from_micros(512 * 1_000_000 / 48_000);

/// The parent role of the orphan test: a no-op in a normal run. Re-run by the test with `HC_ORPHAN_PARENT_OUT` set
/// and the socket's child end on fd 3, it spawns the child on that end, writes the child's pid, and waits to be
/// killed.
#[test]
fn orphan_parent_role() {
    let Some(out) = std::env::var_os("HC_ORPHAN_PARENT_OUT") else {
        return;
    };
    let fd = runecraft_ipc::process::unix::take_fd3().expect("fd 3");
    let env: Vec<_> = std::env::vars_os()
        .filter(|(k, _)| k != "HC_ORPHAN_PARENT_OUT")
        .collect();
    let pid =
        runecraft_ipc::process::unix::spawn_stdio_only(&child_bin(), &[], &env, fd.as_fd(), None)
            .expect("spawn the child");
    std::fs::write(out, pid.to_string()).unwrap();
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// The orphan watch, measured: a parent killed with SIGKILL, then how long the child outlived it (None: more than
/// 2 s). The child must go by the kernel's exit note, not by the control socket's EOF: the test holds the socket's
/// other end open throughout, so the child never sees EOF.
fn child_outlives_a_killed_parent_by() -> Option<Duration> {
    let dir = scratch("orphan");
    let out = dir.join("child.pid");
    let (core_end, child_end) = UnixStream::pair().unwrap();
    let mut env: Vec<_> = std::env::vars_os().collect();
    env.push(("HC_ORPHAN_PARENT_OUT".into(), out.clone().into()));
    let args = [
        "--exact",
        "orphan_parent_role",
        "--nocapture",
        "--test-threads=1",
    ]
    .map(Into::into);
    let me = std::env::current_exe().unwrap();
    let parent =
        runecraft_ipc::process::unix::spawn_stdio_only(&me, &args, &env, child_end.as_fd(), None)
            .unwrap();
    drop(child_end);
    let until = Instant::now() + Duration::from_secs(10);
    let child: u32 = loop {
        if let Some(p) = std::fs::read_to_string(&out)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            break p;
        }
        assert!(Instant::now() < until, "the parent never spawned the child");
        std::thread::sleep(Duration::from_millis(5));
    };
    let cw = ExitWatch::new(child).unwrap();
    let pw = ExitWatch::new(parent).unwrap();
    assert!(
        !cw.wait(Some(Duration::from_millis(300))).unwrap(),
        "the child is up"
    );
    assert!(common::sigkill(parent), "SIGKILL the parent (recorded pid)");
    assert!(pw.wait(Some(Duration::from_secs(5))).unwrap());
    let t0 = Instant::now();
    let gone = cw.wait(Some(Duration::from_secs(2))).unwrap();
    let dt = t0.elapsed();
    let _ = runecraft_ipc::process::unix::wait_child(parent);
    if !gone {
        common::sigkill(child); // recorded pid
    }
    drop(core_end);
    let _ = std::fs::remove_dir_all(&dir);
    gone.then_some(dt)
}

/// The orphan watch's correctness half (the default run): the child ends after its parent's SIGKILL, within a hang
/// bound of 1 s. Mutation "no watch at all" fails it; a poll instead of the exit note (250 ms) passes it, and fails
/// the timing half below.
#[test]
fn a_killed_parent_ends_the_child() {
    let dt = child_outlives_a_killed_parent_by();
    println!("orphan watch: the child ended {dt:?} after its parent (hang bound 1 s)");
    let dt = dt.expect("the child outlived its parent by 2 s");
    assert!(
        dt < Duration::from_secs(1),
        "the child ended {dt:?} after its parent"
    );
}

/// The orphan watch's timing half (out of the default run): the child ends within one block of its
/// parent's SIGKILL. A wall-clock bound, so it is judged only on an idle machine, with `--ignored` (load at
/// most 4).
#[test]
#[ignore = "timing: run on an idle machine with --ignored"]
fn a_killed_parent_ends_the_child_within_one_block() {
    let dt = child_outlives_a_killed_parent_by();
    println!("orphan watch: the child ended {dt:?} after its parent (bound {BLOCK:?})");
    let dt = dt.expect("the child outlived its parent by 2 s");
    assert!(
        dt < BLOCK,
        "the child ended {dt:?} after its parent, more than one block"
    );
}

/// `latency.changed`: a hosted slot whose reported latency moves at run time changes the chain's PDC; the host
/// application hears the new sum before the state's receipt, and a state that leaves it alone sends nothing.
#[test]
fn a_slot_latency_change_reaches_the_core_as_the_chains_new_sum() {
    let (bridge, rx) = start(Config::new(child_bin(), SR, crate::common::state_hasher()));
    let mut seen = Vec::new();
    let key = 7;
    bridge
        .send(Command::Load {
            key,
            spec: spec(&[
                r#"{"format":"fake","fake":{"name":"lat","delay":"3","latency":"5"}}"#,
                r#"{"format":"fake","fake":{"name":"b","delay":"2"}}"#,
            ]),
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let Event::ChainReady { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::ChainReady { key: k, .. } if *k == key),
    ) else {
        unreachable!()
    };
    assert_eq!(link.plugin_latency, 7, "chain.loaded: 5 (reported) + 2");

    let set = |generation, text: &str| {
        bridge
            .send(Command::SetState {
                key,
                state: state(0, generation, text),
            })
            .map_err(|_| "busy")
            .unwrap();
    };
    set(1, "latency=9");
    let Event::LatencyChanged { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::LatencyChanged { key: k, .. } if *k == key),
    ) else {
        unreachable!()
    };
    assert_eq!(link.plugin_latency, 11, "latency.changed: 9 + 2");
    wait_for(&rx, &mut seen, |e| {
        matches!(e, Event::StateApplied { generation: 1, .. })
    });

    seen.clear();
    set(2, "gain=0.5");
    wait_for(&rx, &mut seen, |e| {
        matches!(e, Event::StateApplied { generation: 2, .. })
    });
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, Event::LatencyChanged { .. })),
        "a state that keeps the latency sends no latency.changed: {seen:?}"
    );
    drop(bridge);
}

/// The crash log: a SIGSEGV inside a plugin's set_state is logged under the crash log's file name, with its lines,
/// and the breadcrumb names the op and the plugin. The child's HOME is a scratch directory, so the log lands there.
#[test]
fn a_segv_in_a_plugin_is_logged_with_the_op_in_flight() {
    let home = scratch("crash-home");
    let logs = home.join("Library/Logs");
    std::fs::create_dir_all(&logs).unwrap();
    let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
    for (k, v) in cfg.env.iter_mut() {
        if k == "HOME" || k == "CFFIXED_USER_HOME" {
            *v = home.clone().into();
        }
    }
    let (bridge, rx) = start(cfg);
    let pid = bridge.counters().child_pid();
    let mut seen = Vec::new();
    bridge
        .send(Command::Load {
            key: 9,
            spec: spec(&[r#"{"format":"fake","fake":{"name":"segv"}}"#]),
            states: vec![state(0, 1, "SEGV")],
        })
        .map_err(|_| "busy")
        .unwrap();
    wait_for(&rx, &mut seen, |e| {
        matches!(e, Event::ChainDown { key: 9, .. })
    });
    drop(bridge); // before its backoff respawns the child into the same state
    let log = logs.join(summoner_proto::host_names::crash_log_name(pid));
    let text = std::fs::read_to_string(&log).unwrap_or_else(|e| panic!("{}: {e}", log.display()));
    let _ = std::fs::remove_dir_all(&home);
    println!("{text}");
    assert!(
        text.contains(&format!(
            "\n{}\nSignal: SIGSEGV (11)\n",
            summoner_proto::host_names::CRASH_BANNER
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("\nPID: {pid}\nBacktrace:\n")),
        "{text}"
    );
    assert!(text.ends_with("plugin-op: setState segv\n"), "{text}");
}

/// `latency.changed` from the plugin itself, and the re-activation that makes it true: the hostile VST3's
/// `LATER=<ms>:<frames>` changes its reported latency later, on a thread of its own, and its controller raises
/// `restartComponent (kLatencyChanged)`; the hostile DSP applies a latency (as a delay) only when re-activated. So:
/// - the state's receipt carries no change; the poll sends `latency.changed` with the new sum (4096);
/// - the output proves the re-activation, through the re-activation handover (protocol 3.1,
///   `summoner_plugin::handover`): every block is the input at delay 0, then one bounded transition (the drain fade,
///   the bypass signal while the processor is out, the return fade, then the plugin's own fresh 4096-frame delay line:
///   4096 / 64 blocks plus at most 16), then the input at delay 4096, and nothing else (it never goes back);
/// - `slot.reactivated` (latency 4096, bypassed blocks > 0, no forced take) comes before `latency.changed`;
/// - the slot's counters show one re-activation (`--counters`); the child runs under the file-access recorder.
///
/// Mutation: without the re-activation, no block is ever at delay 4096, and the timing assertion fails.
#[test]
fn a_latency_change_the_plugin_raises_on_its_own_is_applied_and_reaches_the_core() {
    if lab_plugins::absent(
        "a_latency_change_the_plugin_raises_on_its_own_is_applied_and_reaches_the_core",
    ) {
        return;
    }
    // With the file-access recorder and without it: the interposer's cost must not change the
    // shape. Each run asserts the bounded transition itself; the lengths are printed (a cycle may fall a block apart).
    let recorded = latency_later_run(true);
    let bare = latency_later_run(false);
    println!("transition: {recorded} blocks recorded, {bare} bare");
}

/// One run of the test above; returns the transition's length in blocks (after its own assertions).
fn latency_later_run(recorded: bool) -> usize {
    use crate::common::drive::{Bridged, Drive};
    const B: usize = 64;
    let bundle = lab_plugins::dir().join("vst3/summoner-lab-hostile.vst3");
    let fswatch = lab_plugins::dir().join("libsummoner_lab_fswatch.dylib");
    assert!(
        bundle.is_dir() && fswatch.is_file(),
        "tools/build-plugins.sh"
    );
    let dir = scratch("latency-later");
    let log = dir.join("fswatch.log");
    let counters = dir.join("counters.txt");
    let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
    cfg.args = vec!["--counters".into(), counters.clone().into()];
    if recorded {
        cfg.env
            .push(("DYLD_INSERT_LIBRARIES".into(), fswatch.clone().into()));
        cfg.env
            .push(("SUMMONER_FSWATCH_LOG".into(), log.clone().into()));
    }
    let (bridge, rx) = start(cfg);
    let mut seen = Vec::new();
    let xml = vst3_ref(&bundle, &hostile_cid(), "Summoner Lab Hostile");
    let key = 11;
    let mut sp = spec(&[&xml]);
    sp.geometry = Geometry {
        ch_in: 2,
        ..Geometry::stereo(B as u32)
    };
    bridge
        .send(Command::Load {
            key,
            spec: sp,
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let Event::ChainReady { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::ChainReady { key: k, .. } if *k == key),
    ) else {
        unreachable!()
    };
    assert_eq!(link.plugin_latency, 0);

    // The engine (noise → the bridged slot → out) and a reference without the bridge (noise → out).
    let frames = 48_000 * 3;
    let mut eng = Drive::new(
        noise(frames),
        vec![Bridged {
            params: vec![1.0],
            ..Bridged::fx(&link)
        }],
        B,
    );
    let mut reference = Drive::dry(noise(frames), B);

    bridge
        .send(Command::SetState {
            key,
            state: vst3_state(0, 1, b"LATER=150:4096"),
        })
        .map_err(|_| "busy")
        .unwrap();
    let settle = || {
        let until = Instant::now() + Duration::from_secs(5);
        let reg = &link.region;
        while reg.ack().load(std::sync::atomic::Ordering::Acquire)
            < reg.seq().load(std::sync::atomic::Ordering::Acquire)
        {
            assert!(Instant::now() < until, "the chain never acked");
            std::thread::yield_now();
        }
    };
    // Blocks at about real time, until the latency change has arrived and 200 blocks more have run.
    let (mut y, mut x) = (Vec::new(), Vec::new());
    let mut changed: Option<usize> = None;
    let mut applied = false;
    // the slot.reactivated that must come before the latency.changed.
    let mut reactivated: Option<(u32, u32, bool, bool)> = None;
    let mut k = 0;
    // The handover's take bound at this geometry: a take is forced only when no block began on the chain thread for
    // that long after the drain was announced. The longest span this driver saw from one block's send to the NEXT
    // block's completion, up to the slot.reactivated, is the evidence for that (a block's begin lies between its
    // send and its completion, so a window of the bound with no begin needs such a span at least as long).
    let bound = summoner_plugin::handover::take_bound(B as u32, SR);
    let mut prev_send: Option<Instant> = None;
    let mut longest_span = Duration::ZERO;
    while changed.is_none_or(|c| k < c + 200) {
        let sent = Instant::now();
        y.extend(eng.block());
        x.extend(reference.block());
        settle();
        if let (None, Some(p)) = (reactivated, prev_send) {
            longest_span = longest_span.max(p.elapsed());
        }
        prev_send = Some(sent);
        // The pace stays a fixed sleep after each block, the cadence the shape below was made at: a deadline pace at
        // real time was measured to put one block at delay 4096 inside the transition, in about 1 run in 10.
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            match e {
                Event::StateApplied { generation: 1, .. } => applied = true,
                Event::SlotReactivated {
                    key: kk,
                    slot: 0,
                    latency,
                    bypassed_blocks,
                    forced_take,
                    abandoned,
                    ..
                } if kk == key => {
                    reactivated = Some((latency, bypassed_blocks, forced_take, abandoned));
                }
                Event::LatencyChanged { key: kk, link: l } if kk == key => {
                    assert!(
                        applied,
                        "the change came after the state's receipt, not with it"
                    );
                    assert!(
                        reactivated.is_some(),
                        "slot.reactivated comes before latency.changed"
                    );
                    assert_eq!(
                        l.plugin_latency, 4096,
                        "the plugin's own change, through the poll"
                    );
                    changed = Some(k);
                }
                _ => {}
            }
        }
        k += 1;
        assert!(k < 48_000 * 3 / B - 1, "no latency.changed in 3 s");
    }
    drop(bridge);

    let (latency, bypassed_blocks, forced, abandoned) = reactivated.expect("slot.reactivated");
    assert_eq!(
        latency, 4096,
        "slot.reactivated: the latency after the cycle"
    );
    assert!(
        !abandoned,
        "the handover is never abandoned: {reactivated:?}"
    );
    // The clean handover is the normal case: no forced take, and the slot passed its bypass signal. A forced take
    // (the handover's deadline path: no block began on the chain thread within the take bound, ~5.3 ms at B = 64)
    // is legitimate only when this driver itself left such a gap, as a loaded machine's scheduler can; it is
    // accepted then and only then, and a forced take has no bypassed block. Without the gap a forced take is a
    // fault and fails here. Either way the latency and the event order (above) and the output's shape (below) hold.
    let deadline_path = longest_span >= bound;
    println!(
        "handover: forced {forced}, longest driver span {longest_span:?} (take bound {bound:?}), bypassed {bypassed_blocks}"
    );
    if forced {
        assert!(
            deadline_path,
            "a forced take with no driver gap past the take bound: {reactivated:?} (longest span {longest_span:?}, bound {bound:?})"
        );
    } else {
        assert!(
            bypassed_blocks > 0,
            "slot.reactivated: the slot passed its bypass signal (ST_BYPASSED): {reactivated:?} (latency, bypassed, forced, abandoned)"
        );
    }

    // The pipeline delay P: the bridge's depth, found on the first blocks (delay 0 at the plugin).
    let p = (0..4 * B)
        .find(|p| (4 * B..8 * B).all(|t| y[t] == x[t - p]))
        .expect("the early blocks are the input at a fixed pipeline delay");
    // Each block: 'a' at delay 0, 'b' at delay 4096, '-' anything else (the reactivation handover: the drain fade, the
    // bypass signal while the processor is out, the return fade, then the plugin's own fresh 4096-frame delay line).
    let class: String = (8..y.len() / B)
        .map(|blk| {
            let ts = blk * B..(blk + 1) * B;
            if ts.clone().all(|t| y[t] == x[t - p]) {
                'a'
            } else if ts.clone().all(|t| t >= p + 4096 && y[t] == x[t - p - 4096]) {
                'b'
            } else {
                '-'
            }
        })
        .collect();
    // The handover's shape: delay 0, one bounded transition, then delay 4096 to the end and nothing else. Inside the
    // transition the bypass signal at the old latency (0) IS delay 0, so 'a' blocks may appear there; a 'b' may not.
    let head = class.len() - class.trim_start_matches('a').len();
    let tail = class.len() - class.trim_end_matches('b').len();
    let middle = &class[head..class.len() - tail];
    let transition = middle.len();
    assert!(
        head > 0 && tail >= 100 && !middle.contains('b'),
        "the output must be delay 0, a transition, then delay 4096 and nothing else: {class}"
    );
    // The transition: the plugin's own fresh delay (4096 / B blocks) plus the fades and the cycle, a few blocks.
    assert!(
        (4096 / B..=4096 / B + 16).contains(&transition),
        "a transition of {transition} blocks: {class}"
    );
    let until = Instant::now() + Duration::from_secs(5);
    let text = loop {
        match std::fs::read_to_string(&counters) {
            Ok(t) if !t.is_empty() => break t,
            _ if Instant::now() > until => panic!("no counters"),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    println!("counters: {text}");
    assert!(
        text.contains(&format!("chain {key} slot 0 reactivations 1 ")),
        "{text}"
    );
    let watched = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    if recorded {
        assert!(
            watched.contains("summoner-lab-hostile.vst3"),
            "the recorder saw the load"
        );
        for bad in [
            "/Library/Audio/Plug-Ins",
            "/System/Library/Components",
            "Library/Audio/Plug-Ins",
        ] {
            assert!(
                !watched.lines().any(|l| l.contains(bad)),
                "{bad} touched:\n{watched}"
            );
        }
    }
    transition
}

/// The plugin's own latency change through the re-activation handover, on a sine (where a jump in the bypass
/// signal's delay is a step in the output, unlike on noise): every sample-to-sample step of the transition, from the
/// drain to the plugin's own fresh delay line starting at delay 4096, stays within the handover's bound
/// `max|Δb| + (π / (2F))·max|y − b|` (`summoner_plugin::handover`). The bypass signal keeps the latency the processor
/// ran with for the whole handover (drain, out and return): before, the chain thread read the slot's latency every
/// block, so the cycle's new latency (stored before the give-back) moved the bypass signal by 4096 frames at the
/// return fade's first frame, where its gain is 1: a step of nearly the sine's whole swing, every cycle.
///
/// Mutation: the bypass signal read at the slot's current latency again: the step is past the bound.
#[test]
fn a_latency_change_handover_has_no_step_past_the_fade_bound() {
    if lab_plugins::absent("a_latency_change_handover_has_no_step_past_the_fade_bound") {
        return;
    }
    handover_steps(&[], false);
}

/// The test above on a slot disabled (`--test-slot-enabled 0:off@10`, the fader's fade over long before the cycle):
/// the slot's output is its bypass signal before and after the cycle, at delay 0 and then 4096, and the handover in
/// between must stay within the same bound, up to and including the first frame at delay 4096 (here the bypass
/// signal's, not a plugin's fresh delay line). Before the fix the return faded to the plugin's fresh (silent) output
/// and the fader's bypass then cut in at once: a step of up to the signal's whole swing.
#[test]
fn a_latency_change_handover_on_a_disabled_slot_has_no_step_past_the_fade_bound() {
    if lab_plugins::absent(
        "a_latency_change_handover_on_a_disabled_slot_has_no_step_past_the_fade_bound",
    ) {
        return;
    }
    handover_steps(&["--test-slot-enabled", "0:off@10"], true);
}

/// How many times the handover tests below run their scenario for a clean take (no forced take, no merged restarts)
/// before they fail. A forced take is the handover's deadline path: no block began on the chain thread within the
/// take bound after the drain was announced, which a slow or virtualised runner's scheduler can cause between two of
/// this driver's blocks. It is legitimate only with that driver gap as evidence (checked on every attempt), and the
/// latch's bound is proved on a clean take, so a forced attempt is checked for its own shape and the scenario is run
/// again.
const CLEAN_TAKE_ATTEMPTS: usize = 8;

/// The driver's evidence for a forced take (the rule of `latency_later_run`): the longest span from one block's send
/// to the NEXT block's completion, up to the slot.reactivated (a block's begin lies between its send and its
/// completion, so a window of the take bound with no begin needs such a span at least as long).
#[derive(Default)]
struct DriverSpan {
    prev_send: Option<Instant>,
    longest: Duration,
}

impl DriverSpan {
    /// After a block completed (sent at `sent`); `counting`: the slot.reactivated has not been seen yet.
    fn completed(&mut self, sent: Instant, counting: bool) {
        if let (true, Some(p)) = (counting, self.prev_send) {
            self.longest = self.longest.max(p.elapsed());
        }
        self.prev_send = Some(sent);
    }

    /// Asserts a forced take had the driver gap that alone makes it legitimate.
    fn assert_gap_for_forced(&self, bound: Duration, what: &str) {
        assert!(
            self.longest >= bound,
            "{what}: a forced take with no driver gap past the take bound (longest span {:?}, bound {bound:?}): a \
             fault, not the deadline path",
            self.longest
        );
    }
}

/// One attempt's outcome: a clean take (the bound held), or a legitimate forced take (its own shape held).
enum Attempt {
    Clean,
    Forced(String),
}

/// The two tests above with `args` for the child: attempts until a clean take, which must stay within the bound; a
/// forced attempt must have the driver gap and the forced take's own shape. `disabled`: the first frame at delay 4096
/// is the bypass signal's, so its step is the handover's too.
fn handover_steps(args: &[&str], disabled: bool) {
    let mut forced = Vec::new();
    for attempt in 1..=CLEAN_TAKE_ATTEMPTS {
        match handover_steps_once(args, disabled) {
            Attempt::Clean => return,
            Attempt::Forced(note) => {
                println!("attempt {attempt}: a forced take (its shape held), run again: {note}");
                forced.push(note);
            }
        }
    }
    panic!(
        "no clean handover in {CLEAN_TAKE_ATTEMPTS} attempts, every one a forced take (each with a driver gap past \
         the take bound): the bound was never proved: {forced:?}"
    );
}

/// One run of the scenario; asserts the bound on a clean take, the gap and the forced shape on a forced one.
fn handover_steps_once(args: &[&str], disabled: bool) -> Attempt {
    use crate::common::drive::{Bridged, Drive, Input};
    const B: usize = 64;
    const A: f32 = 0.5;
    // The state (its latency change 150 ms later) is sent after this many blocks, so the early blocks the pipeline
    // delay is found on precede it at any driver cadence.
    const STATE_AT: usize = 16;
    // 100 Hz: 4096 frames are 8.53 periods, so the two delays differ by about half a period.
    let w = 2.0 * std::f64::consts::PI * 100.0 / SR;
    let frames = 48_000 * 3;
    let sine: std::sync::Arc<[f32]> = (0..frames)
        .map(|t| A * (w * t as f64).sin() as f32)
        .collect();
    let bundle = lab_plugins::dir().join("vst3/summoner-lab-hostile.vst3");
    let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
    cfg.args = args.iter().map(Into::into).collect();
    let (bridge, rx) = start(cfg);
    let mut seen = Vec::new();
    let xml = vst3_ref(&bundle, &hostile_cid(), "Summoner Lab Hostile");
    let key = 12;
    let mut sp = spec(&[&xml]);
    sp.geometry = Geometry {
        ch_in: 2,
        ..Geometry::stereo(B as u32)
    };
    bridge
        .send(Command::Load {
            key,
            spec: sp,
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let Event::ChainReady { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::ChainReady { key: k, .. } if *k == key),
    ) else {
        unreachable!()
    };
    let mut eng = Drive::new(
        Input::Once(sine.clone()),
        vec![Bridged {
            params: vec![1.0],
            ..Bridged::fx(&link)
        }],
        B,
    );
    let settle = || {
        let until = Instant::now() + Duration::from_secs(5);
        let reg = &link.region;
        while reg.ack().load(std::sync::atomic::Ordering::Acquire)
            < reg.seq().load(std::sync::atomic::Ordering::Acquire)
        {
            assert!(Instant::now() < until, "the chain never acked");
            std::thread::yield_now();
        }
    };
    let take_bound = summoner_plugin::handover::take_bound(B as u32, SR);
    let mut span = DriverSpan::default();
    let mut y = Vec::new();
    let mut reactivated: Option<(u32, bool)> = None;
    let mut done: Option<usize> = None;
    let mut k = 0;
    let mut events: Vec<String> = Vec::new();
    while done.is_none_or(|d| k < d + 200) {
        if k == STATE_AT {
            bridge
                .send(Command::SetState {
                    key,
                    state: vst3_state(0, 1, b"LATER=150:4096"),
                })
                .map_err(|_| "busy")
                .unwrap();
        }
        let sent = Instant::now();
        y.extend(eng.block());
        settle();
        span.completed(sent, reactivated.is_none());
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            if let Event::SlotReactivated {
                key: kk,
                slot: 0,
                latency,
                forced_take,
                ..
            } = e
                && kk == key
            {
                reactivated = Some((latency, forced_take));
                done = Some(k);
            } else if events.len() < 40 {
                let mut d = format!("{e:?}");
                d.truncate(120);
                events.push(format!("block {k}: {d}"));
            }
        }
        k += 1;
        assert!(
            k < frames / B - 1,
            "no slot.reactivated in 3 s of blocks; the other events: {events:#?}"
        );
    }
    drop(bridge);
    let (latency, forced) = reactivated.expect("slot.reactivated");
    assert_eq!(latency, 4096);
    let x = |t: usize, d: usize| if t >= d { sine[t - d] } else { 0.0 };
    // The pipeline delay P on the early blocks (delay 0 at the plugin), all before the state.
    let p = (0..4 * B)
        .find(|p| (4 * B..8 * B).all(|t| y[t] == x(t, *p)))
        .expect("the early blocks are the input at a fixed pipeline delay");
    // The transition: from the first sample that is not delay 0 to the plugin's own delay line, delay 4096 from there
    // to the end.
    // (The fader's fade between two equal signals rounds: a deviation below 1e-6 is no transition.)
    let first = (0..y.len())
        .find(|&t| (y[t] - x(t, p)).abs() > 1e-6)
        .expect("the output leaves delay 0");
    let onset = (first..y.len())
        .find(|&t| (t..y.len()).all(|u| y[u] == x(u, p + 4096)))
        .expect("the output ends at delay 4096");
    // The steps inside it (the onset's own step, silence to the plugin's fresh output, is the plugin's, not the
    // handover's), and the bound: the bypass signal's own largest step plus the crossfade's term on the largest
    // |y − b| (y and b each within ±A). A forced take's one edge, at its first frame, is checked apart (below).
    let end = if disabled { onset + 1 } else { onset };
    // A forced take's block: the one the first deviation is in (its first frame is silence; where the input is within
    // 1e-6 of 0 there, the deviation shows a frame or so later).
    let edge = first - first % B;
    let from = if forced { edge + 1 } else { first.max(1) };
    let (at, step) = (from..end)
        .map(|t| (t, (y[t] - y[t - 1]).abs()))
        .fold((0, 0.0f32), |m, s| if s.1 > m.1 { s } else { m });
    let db = A * w as f32;
    let bound =
        db + std::f32::consts::PI / (2.0 * summoner_plugin::handover::FADE as f32) * (2.0 * A);
    println!(
        "handover steps: largest {step} at frame {at} ({} after the transition's start, onset at {}), bound {bound}, \
         forced {forced}, longest driver span {:?} (take bound {take_bound:?})",
        at.saturating_sub(first),
        onset - first,
        span.longest
    );
    assert!(
        step <= bound,
        "a step of {step} at frame {at} inside the handover (bound {bound}, forced {forced}): the bypass signal jumped"
    );
    if !forced {
        return Attempt::Clean;
    }
    // The forced take's designed shape (`handover::ChainSide`: the take forced before the chain saw the drain, so its
    // next block fades the bypass signal in from silence): the transition starts at a block's first frame, at
    // silence, and that one edge is its only step past the bound (every later one was checked above).
    span.assert_gap_for_forced(take_bound, "handover steps");
    assert!(
        edge > 0 && y[edge] == 0.0,
        "a forced take's transition starts at its block's first frame, at silence: frame {edge} (the first deviation \
         at {first}), y {}",
        y[edge]
    );
    Attempt::Forced(format!(
        "edge {} at frame {edge}, longest driver span {:?}",
        (y[edge] - y[edge - 1]).abs(),
        span.longest
    ))
}

/// Two latency changes back to back: the plugin's latency goes 0 -> 4096 (the first handover) and, while that handover's
/// processor is out (`--test-cycle-hold-ms 600`: a known window), 4096 -> 2048; the message thread re-announces at the
/// first handover's end, and `--test-hold-after-return` makes the chain's next block see that announce, so the second
/// handover starts with no plugin-only block between the two. The second handover's bypass signal must play at the
/// latency the first one left (4096, what the host application's compensation already is), never at the first
/// handover's stale 0: every block is the input at delay 0 until the first handover leaves it, then never again; the
/// second handover's time out is at delay 4096; the plugin's own delay line ends it at 2048.
///
/// After the first handover's report no block is at delay 0 again, on every run: the latch's clear decides it, forced
/// take or not. A forced take (the handover's deadline path; legitimate only with this driver's gap past the take
/// bound, checked) fades its bypass in from silence at the latency it latched, 4096 or already 2048, so a forced run
/// is not held to a time out at 4096; a clean one is.
///
/// The two changes are the plugin's own timers (wall clock): a slow runner can announce the first one after the second
/// one's restart, and the child then runs ONE cycle for both (a restart raised before the announce is one, by
/// design), seen as a single slot.reactivated at 2048. Such a run is not the scenario and is run again, up to
/// [`CLEAN_TAKE_ATTEMPTS`].
///
/// Mutation: the latch not cleared at the first handover's end: the second handover's time out plays at delay 0.
#[test]
fn back_to_back_latency_handovers_each_play_their_own_starting_latency() {
    if lab_plugins::absent("back_to_back_latency_handovers_each_play_their_own_starting_latency") {
        return;
    }
    let mut missed = Vec::new();
    for attempt in 1..=CLEAN_TAKE_ATTEMPTS {
        match back_to_back_once() {
            Attempt::Clean => return,
            Attempt::Forced(note) => {
                println!("attempt {attempt}: not the scenario, run again: {note}");
                missed.push(note);
            }
        }
    }
    panic!(
        "no back-to-back run in {CLEAN_TAKE_ATTEMPTS} attempts (each one with the restarts merged): the latch's \
         clear was never proved: {missed:?}"
    );
}

/// One run of the back-to-back scenario: `Clean` with its assertions held (a forced take's included), or `Forced` when
/// the run was not the scenario (the restarts merged into one cycle, or the second change reached the host
/// application only through the latency poll).
fn back_to_back_once() -> Attempt {
    use crate::common::drive::{Bridged, Drive, Input};
    const B: usize = 64;
    // As in `handover_steps_once`: the states after the early blocks the pipeline delay is found on.
    const STATE_AT: usize = 16;
    let w = 2.0 * std::f64::consts::PI * 100.0 / SR;
    let frames = 48_000 * 3;
    let sine: std::sync::Arc<[f32]> = (0..frames)
        .map(|t| 0.5 * (w * t as f64).sin() as f32)
        .collect();
    let bundle = lab_plugins::dir().join("vst3/summoner-lab-hostile.vst3");
    let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
    cfg.args = vec![
        "--test-cycle-hold-ms".into(),
        "600".into(),
        "--test-hold-after-return".into(),
    ];
    let (bridge, rx) = start(cfg);
    let mut seen = Vec::new();
    let xml = vst3_ref(&bundle, &hostile_cid(), "Summoner Lab Hostile");
    let key = 13;
    let mut sp = spec(&[&xml]);
    sp.geometry = Geometry {
        ch_in: 2,
        ..Geometry::stereo(B as u32)
    };
    bridge
        .send(Command::Load {
            key,
            spec: sp,
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let Event::ChainReady { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::ChainReady { key: k, .. } if *k == key),
    ) else {
        unreachable!()
    };
    let mut eng = Drive::new(
        Input::Once(sine.clone()),
        vec![Bridged {
            params: vec![1.0],
            ..Bridged::fx(&link)
        }],
        B,
    );
    let settle = || {
        let until = Instant::now() + Duration::from_secs(5);
        let reg = &link.region;
        while reg.ack().load(std::sync::atomic::Ordering::Acquire)
            < reg.seq().load(std::sync::atomic::Ordering::Acquire)
        {
            assert!(Instant::now() < until, "the chain never acked");
            std::thread::yield_now();
        }
    };
    let take_bound = summoner_plugin::handover::take_bound(B as u32, SR);
    let mut span = DriverSpan::default();
    let mut y = Vec::new();
    // (latency, forced) of each slot.reactivated.
    let mut reactivated: Vec<(u32, bool)> = Vec::new();
    // The plugin's latency as each latency.changed reported it.
    let mut changed: Vec<u32> = Vec::new();
    let mut first_at: Option<usize> = None;
    let mut done: Option<usize> = None;
    let mut k = 0;
    while done.is_none_or(|d| k < d + 200) {
        // The second cycle runs at most a hold (600 ms) after the first one's report: 800 blocks past it are about
        // a second at this driver's fastest cadence, and longer at any slower one.
        if done.is_none() && first_at.is_some_and(|f| k > f + 800) {
            break;
        }
        if k == STATE_AT {
            // 0 -> 4096 at 150 ms (its restart at 170 ms, the cycle then, held out until about 770 ms); 4096 -> 2048
            // at 450 ms (its restart at 470 ms, inside that hold, 300 ms from either end).
            for (generation, text) in [(1, &b"LATER=150:4096"[..]), (2, &b"LATER=450:2048"[..])] {
                bridge
                    .send(Command::SetState {
                        key,
                        state: vst3_state(0, generation, text),
                    })
                    .map_err(|_| "busy")
                    .unwrap();
            }
        }
        let sent = Instant::now();
        y.extend(eng.block());
        settle();
        span.completed(sent, reactivated.len() < 2);
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            if let Event::SlotReactivated {
                key: kk,
                slot: 0,
                latency,
                forced_take,
                ..
            } = e
                && kk == key
            {
                reactivated.push((latency, forced_take));
                first_at.get_or_insert(k);
                // Two cycles, or one cycle that already carries the second change (the restarts merged).
                if reactivated.len() == 2 || (reactivated.len() == 1 && latency == 2048) {
                    done = Some(k);
                }
            } else if let Event::LatencyChanged { key: kk, link: l } = e
                && kk == key
            {
                changed.push(l.plugin_latency);
            }
        }
        k += 1;
        assert!(
            k < frames / B - 1,
            "two slot.reactivated not seen in 3 s of blocks: {reactivated:?}"
        );
    }
    drop(bridge);
    let latencies: Vec<u32> = reactivated.iter().map(|r| r.0).collect();
    let forced = reactivated.iter().any(|r| r.1);
    if forced {
        span.assert_gap_for_forced(take_bound, "back to back");
    }
    if latencies == [2048] {
        return Attempt::Forced(format!(
            "the two restarts merged into one cycle: {reactivated:?}"
        ));
    }
    // One cycle at 4096 and no second: the second change must still have reached the host application (the latency
    // poll's latency.changed at 2048), which happens when the test double's two threads for it (the processor's
    // latency at 450 ms, the controller's restart 20 ms later) ran out of order on a starved scheduler: the restart
    // came first, folded into the first cycle, and the latency moved after that cycle with no restart of its own.
    // Not the scenario; without that report the second change was lost, a fault.
    if latencies == [4096] {
        assert!(
            changed.contains(&2048),
            "the second latency change never reached the host application: cycles {reactivated:?}, latency.changed \
             {changed:?}"
        );
        return Attempt::Forced(format!(
            "one cycle, the second change only through the latency poll (the test double's restart before its \
             latency moved): cycles {reactivated:?}, latency.changed {changed:?}"
        ));
    }
    assert_eq!(latencies, [4096, 2048], "the two cycles' latencies");
    let x = |t: usize, d: usize| if t >= d { sine[t - d] } else { 0.0 };
    let p = (0..4 * B)
        .find(|p| (4 * B..8 * B).all(|t| y[t] == x(t, *p)))
        .expect("the early blocks are the input at a fixed pipeline delay");
    // Each block: 'a' delay 0, 'b' delay 4096, 'c' delay 2048, '-' anything else (within 1e-6: a crossfade between
    // two equal signals rounds).
    let class: String = (8..y.len() / B)
        .map(|blk| {
            let ts = blk * B..(blk + 1) * B;
            let at = |d: usize| ts.clone().all(|t| (y[t] - x(t, p + d)).abs() <= 1e-6);
            if at(0) {
                'a'
            } else if at(4096) {
                'b'
            } else if at(2048) {
                'c'
            } else {
                '-'
            }
        })
        .collect();
    println!("back to back (forced {forced}): {class}");
    // Every run: nothing at delay 0 from a few blocks after the first handover's report on (its return fade starts
    // within a block or two of the report, measured; the second handover's time out lasts its 150 ms hold, about 100
    // blocks): the second handover's bypass is never at the first one's stale latency. `class` starts at block 8, so
    // its index at the report's block number is 8 blocks after the report.
    let returned = first_at.expect("the first slot.reactivated");
    assert!(
        !class[returned.min(class.len())..].contains('a'),
        "delay 0 again after the first handover's return (from block {}): the second handover played its bypass at \
         the first one's stale latency: {class}",
        returned + 8
    );
    let first_b = class.find('b').unwrap_or(class.len());
    assert!(
        !class[first_b..].contains('a'),
        "delay 0 again after the second handover began: {class}"
    );
    let tail = class.len() - class.trim_end_matches('c').len();
    assert!(tail >= 100, "the plugin at delay 2048 to the end: {class}");
    if !forced {
        // A clean run: the second handover's time out (its pure bypass blocks, after the first handover's return) at
        // delay 4096.
        assert!(
            class.matches('b').count() >= 20,
            "the second handover played its bypass at the first one's stale latency, not at 4096: {class}"
        );
    }
    Attempt::Clean
}

/// The re-activation cycle, through the test double's `REACTIVATE[=<ms>]` (a plugin
/// asking to be re-activated, as a VST3 `kLatencyChanged` does; no VST3 is loaded): the message thread takes the slot's
/// processor through the re-activation handover (`summoner_plugin::handover`), re-activates it, gives it back, and
/// counts it; a cycle longer than `handover::cycle_budget` (4 block budgets, here 4 × 64 frames at 48 kHz = 5.3 ms) is
/// a stall. The counters come from `--counters` at shutdown.
#[test]
fn a_reactivation_is_run_counted_and_a_slow_one_is_a_stall() {
    for (state_text, want_stalls) in [("REACTIVATE", 0), ("REACTIVATE=100", 1)] {
        let dir = scratch("reactivate");
        let counters = dir.join("counters.txt");
        let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
        cfg.args = vec!["--counters".into(), counters.clone().into()];
        let (bridge, rx) = start(cfg);
        let mut seen = Vec::new();
        bridge
            .send(Command::Load {
                key: 5,
                spec: spec(&[r#"{"format":"fake","fake":{"name":"r","gain":"1"}}"#]),
                states: vec![],
            })
            .map_err(|_| "busy")
            .unwrap();
        wait_for(&rx, &mut seen, |e| {
            matches!(e, Event::ChainReady { key: 5, .. })
        });
        bridge
            .send(Command::SetState {
                key: 5,
                state: state(0, 1, state_text),
            })
            .map_err(|_| "busy")
            .unwrap();
        wait_for(&rx, &mut seen, |e| {
            matches!(e, Event::StateApplied { generation: 1, .. })
        });
        std::thread::sleep(Duration::from_millis(400)); // the 50 ms poll, then the cycle
        drop(bridge); // shutdown: the child writes its counters
        let until = Instant::now() + Duration::from_secs(5);
        let text = loop {
            match std::fs::read_to_string(&counters) {
                Ok(t) if !t.is_empty() => break t,
                _ if Instant::now() > until => panic!("no counters at {}", counters.display()),
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            text.contains(&format!(
                "chain 5 slot 0 reactivations 1 bypassed 0 stalls {want_stalls}"
            )),
            "{state_text}: {text}"
        );
    }
}

/// A hostile-VST3 chain (key `key`, stereo in, 64-frame blocks) under a child with `--log-dir <logs>` (its own home),
/// running; returns the bridge, its events, the link and the log folder.
fn restart_watch_chain(
    name: &str,
    key: u64,
) -> (
    summoner::supervisor::Bridge,
    std::sync::mpsc::Receiver<Event>,
    std::sync::Arc<summoner_rt::rt::ChainLink>,
    std::path::PathBuf,
) {
    let bundle = lab_plugins::dir().join("vst3/summoner-lab-hostile.vst3");
    assert!(bundle.is_dir(), "tools/build-plugins.sh");
    let home = scratch(&format!("{name}-home"));
    std::fs::create_dir_all(home.join("Library/Logs")).unwrap();
    let logs = scratch(&format!("{name}-logs")).canonicalize().unwrap();
    let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
    for (k, v) in cfg.env.iter_mut() {
        if k == "HOME" || k == "CFFIXED_USER_HOME" {
            *v = home.clone().into();
        }
    }
    // The host area at debug for `state.set` (the state's own record, the restart's time); plugin warnings are on.
    cfg.env.retain(|(k, _)| k != "SUMMONER_LOG");
    cfg.env
        .push(("SUMMONER_LOG".into(), "host=debug,plugin=warn".into()));
    cfg.args = vec!["--log-dir".into(), logs.clone().into()];
    let (bridge, rx) = start(cfg);
    let mut seen = Vec::new();
    let xml = vst3_ref(&bundle, &hostile_cid(), "Summoner Lab Hostile");
    let mut sp = spec(&[&xml]);
    sp.geometry = Geometry {
        ch_in: 2,
        ..Geometry::stereo(64)
    };
    bridge
        .send(Command::Load {
            key,
            spec: sp,
            states: vec![],
        })
        .map_err(|_| "busy")
        .unwrap();
    let Event::ChainReady { link, .. } = wait_for(
        &rx,
        &mut seen,
        |e| matches!(e, Event::ChainReady { key: k, .. } | Event::ChainDown { key: k, .. } if *k == key),
    ) else {
        panic!("the chain: {seen:?}")
    };
    assert_eq!(link.plugin_latency, 0);
    (bridge, rx, link, logs)
}

/// The child's diagnostic records in `dir` (the `current` file), one JSON value per line.
fn restart_watch_records(dir: &std::path::Path) -> Vec<serde_json::Value> {
    let cur = std::fs::read_link(dir.join("current")).expect("a current link");
    std::fs::read_to_string(dir.join(cur))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}")))
        .collect()
}

/// A latency restart that arrives BEFORE the plugin's latency moves is not lost. The hostile VST3's controller raises
/// `restartComponent (kLatencyChanged)` at once on the state `RAISE_LATENCY` (the latency still the active one); the
/// state `SET_LATENCY=4096` then moves the processor's latency and raises nothing. The order is the test's own (two
/// states, one after the other's receipt), with no timing in it: the host's poll after the first state takes the
/// restart while nothing has moved, and watches; the second state moves the latency, and the watch re-activates the
/// slot (`slot.reactivated` at 4096). Nothing re-activates before the latency moved.
///
/// Mutation: `mutant_restart_watch_off` (summoner-format-vst3) takes the early restart as nothing, as before the watch:
/// no `slot.reactivated` ever comes.
#[test]
fn a_latency_restart_raised_before_the_latency_moves_still_reactivates_the_slot() {
    if lab_plugins::absent(
        "a_latency_restart_raised_before_the_latency_moves_still_reactivates_the_slot",
    ) {
        return;
    }
    use crate::common::drive::{Bridged, Drive};
    let key = 13;
    let (bridge, rx, link, _logs) = restart_watch_chain("restart-early", key);
    let mut eng = Drive::new(
        noise(48_000 * 3),
        vec![Bridged {
            params: vec![1.0],
            ..Bridged::fx(&link)
        }],
        64,
    );
    bridge
        .send(Command::SetState {
            key,
            state: vst3_state(0, 1, b"RAISE_LATENCY"),
        })
        .map_err(|_| "busy")
        .unwrap();
    let mut events = Vec::new();
    let mut moved_sent = false;
    let mut reactivated: Option<(u32, bool)> = None;
    let until = Instant::now() + Duration::from_secs(10);
    while reactivated.is_none() {
        assert!(
            Instant::now() < until,
            "no slot.reactivated within 10 s; the events: {events:#?}"
        );
        eng.block();
        assert!(
            null_harness::settle(&link, Duration::from_millis(600)),
            "the chain never acked"
        );
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            match &e {
                Event::StateApplied {
                    generation: 1, ok, ..
                } => {
                    assert!(ok, "RAISE_LATENCY applied: {e:?}");
                    // The restart is taken by the poll after that state's op, before the next op runs.
                    bridge
                        .send(Command::SetState {
                            key,
                            state: vst3_state(0, 2, b"SET_LATENCY=4096"),
                        })
                        .map_err(|_| "busy")
                        .unwrap();
                    moved_sent = true;
                }
                Event::SlotReactivated {
                    key: kk,
                    slot: 0,
                    latency,
                    abandoned,
                    ..
                } if *kk == key => {
                    assert!(
                        moved_sent,
                        "a re-activation before the latency moved: {e:?}"
                    );
                    reactivated = Some((*latency, *abandoned));
                }
                _ => {}
            }
            events.push(format!("{e:?}"));
        }
    }
    assert_eq!(
        reactivated,
        Some((4096, false)),
        "the watched restart re-activated the slot at the moved latency; the events: {events:#?}"
    );
    drop(bridge);
}

/// A latency restart whose latency never moves ends its watch with exactly one record, after the bound: the state
/// `RAISE_LATENCY` alone (the hostile VST3's controller raises `kLatencyChanged`, the latency unchanged). The record
/// `slot.restart_unapplied` (warn, plugin area, the chain and slot) comes once, no sooner than
/// `summoner_proc::RESTART_WATCH` after the restart, and no `slot.reactivated` comes at all.
///
/// Mutation: `mutant_restart_watch_off` (summoner-format-vst3): no watch, so no record.
#[test]
fn a_latency_restart_that_never_moves_the_latency_is_recorded_once_after_the_bound() {
    if lab_plugins::absent(
        "a_latency_restart_that_never_moves_the_latency_is_recorded_once_after_the_bound",
    ) {
        return;
    }
    use crate::common::drive::{Bridged, Drive};
    let key = 14;
    let (bridge, rx, link, logs) = restart_watch_chain("restart-unmoved", key);
    let mut eng = Drive::new(noise(48_000 * 6), vec![Bridged::fx(&link)], 64);
    bridge
        .send(Command::SetState {
            key,
            state: vst3_state(0, 1, b"RAISE_LATENCY"),
        })
        .map_err(|_| "busy")
        .unwrap();
    let mut applied_at: Option<Instant> = None;
    let mut events = Vec::new();
    // Blocks until the bound and a margin past it have passed since the state's receipt (the record lands within a
    // watch poll of the bound; the margin shows no second one follows).
    let margin = summoner_proc::RESTART_WATCH + Duration::from_millis(600);
    let until = Instant::now() + Duration::from_secs(10);
    while applied_at.is_none_or(|t| t.elapsed() < margin) {
        assert!(Instant::now() < until, "the state's receipt: {events:#?}");
        eng.block();
        assert!(
            null_harness::settle(&link, Duration::from_millis(600)),
            "the chain never acked"
        );
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            match &e {
                Event::StateApplied { generation: 1, .. } => applied_at = Some(Instant::now()),
                Event::SlotReactivated { .. } => {
                    panic!("no re-activation: the latency never moved: {e:?}")
                }
                _ => {}
            }
            events.push(format!("{e:?}"));
        }
    }
    drop(bridge); // shutdown: the child's orderly exit flushes its records
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end
        && restart_watch_records(&logs)
            .last()
            .is_none_or(|l| l["msg"] != "session.end")
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let records = restart_watch_records(&logs);
    let unapplied: Vec<&serde_json::Value> = records
        .iter()
        .filter(|l| l["msg"] == "slot.restart_unapplied")
        .collect();
    assert_eq!(unapplied.len(), 1, "exactly one record: {unapplied:#?}");
    let r = unapplied[0];
    assert_eq!(r["fields"]["chain"], key);
    assert_eq!(r["fields"]["slot"], 0);
    assert_eq!(
        r["fields"]["watchedMs"],
        summoner_proc::RESTART_WATCH.as_millis() as u64
    );
    // No sooner than the bound: the record's monotonic offset (ns) from the state's own record, both the child's.
    let set = records
        .iter()
        .find(|l| l["msg"] == "state.set" && l["fields"]["chain"] == key)
        .expect("state.set (host=debug)");
    let gap_ns = r["mono"].as_u64().unwrap() - set["mono"].as_u64().unwrap();
    assert!(
        gap_ns >= summoner_proc::RESTART_WATCH.as_nanos() as u64,
        "the record came {gap_ns} ns after the state, before the bound"
    );
}

/// A `kLatencyChanged` the plugin raises from inside the host's OWN activation (many real plugins announce from their
/// own `setActive`) is answered by the latency the cycle reads, and is dropped: no watch, no `slot.restart_unapplied`,
/// no second re-activation. The hostile VST3's `ACTIVATE_RAISES` makes its processor raise the restart inside each
/// `setActive (true)`; `RAISE_LATENCY` then `SET_LATENCY=4096` (each after the previous one's receipt) make the host
/// re-activate the slot once; the blocks then run past `summoner_proc::RESTART_WATCH` and a margin.
///
/// Mutation: `mutant_cycle_restart_kept` (summoner-format-vst3) keeps the cycle's own restart: it is then watched, and
/// recorded as unapplied after the bound.
#[test]
fn a_latency_restart_raised_inside_the_hosts_own_activation_is_dropped() {
    if lab_plugins::absent("a_latency_restart_raised_inside_the_hosts_own_activation_is_dropped") {
        return;
    }
    use crate::common::drive::{Bridged, Drive};
    let key = 15;
    let (bridge, rx, link, logs) = restart_watch_chain("restart-in-activation", key);
    let mut eng = Drive::new(
        noise(48_000 * 8),
        vec![Bridged {
            params: vec![1.0],
            ..Bridged::fx(&link)
        }],
        64,
    );
    let states: [&[u8]; 3] = [b"ACTIVATE_RAISES", b"RAISE_LATENCY", b"SET_LATENCY=4096"];
    let send = |generation: u64| {
        bridge
            .send(Command::SetState {
                key,
                state: vst3_state(0, generation, states[generation as usize - 1]),
            })
            .map_err(|_| "busy")
            .unwrap();
    };
    send(1);
    let mut events = Vec::new();
    let mut reactivations = Vec::new();
    let mut first_at: Option<Instant> = None;
    let margin = summoner_proc::RESTART_WATCH + Duration::from_millis(600);
    let until = Instant::now() + Duration::from_secs(15);
    while first_at.is_none_or(|t| t.elapsed() < margin) {
        assert!(Instant::now() < until, "no re-activation: {events:#?}");
        eng.block();
        assert!(
            null_harness::settle(&link, Duration::from_millis(600)),
            "the chain never acked"
        );
        std::thread::sleep(Duration::from_micros(1333));
        while let Ok(e) = rx.try_recv() {
            match &e {
                Event::StateApplied { generation, ok, .. } => {
                    assert!(ok, "{e:?}");
                    if *generation < 3 {
                        send(generation + 1);
                    }
                }
                Event::SlotReactivated {
                    key: kk,
                    slot: 0,
                    latency,
                    ..
                } if *kk == key => {
                    reactivations.push(*latency);
                    first_at.get_or_insert_with(Instant::now);
                }
                _ => {}
            }
            events.push(format!("{e:?}"));
        }
    }
    drop(bridge);
    assert_eq!(
        reactivations,
        [4096],
        "one re-activation, none from the cycle's own restart: {events:#?}"
    );
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end
        && restart_watch_records(&logs)
            .last()
            .is_none_or(|l| l["msg"] != "session.end")
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let records = restart_watch_records(&logs);
    let unapplied: Vec<_> = records
        .iter()
        .filter(|l| l["msg"] == "slot.restart_unapplied")
        .collect();
    assert!(unapplied.is_empty(), "no unapplied record: {unapplied:#?}");
    assert!(
        records.iter().any(|l| l["msg"] == "session.end"),
        "the child's records were flushed"
    );
}

/// One render set of the lab hostile VST3 (an effect, `ch_in` 2, a block of `b` frames) driven as a render worker
/// drives it: publish, wake `seq`, wait on `ack` (`summoner_rt::render`). The child gets `args`.
struct RenderSet {
    bridge: summoner::supervisor::Bridge,
    rx: std::sync::mpsc::Receiver<Event>,
    link: std::sync::Arc<summoner_rt::rt::ChainLink>,
    eng: crate::common::drive::Drive,
    key: u64,
    incarnation: u64,
}

impl RenderSet {
    fn start(key: u64, b: usize, args: &[&str], input: std::sync::Arc<[f32]>) -> RenderSet {
        use crate::common::drive::{Bridged, Drive, Input};
        use summoner_sys::bundle::{Bundle, Format};

        let bundle = lab_plugins::dir().join("vst3/summoner-lab-hostile.vst3");
        Bundle::check_dev(&bundle, Format::Vst3).unwrap_or_else(|error| {
            panic!(
                "hostile fixture {} is unavailable: {error}",
                bundle.display()
            );
        });
        let mut cfg = Config::new(child_bin(), SR, crate::common::state_hasher());
        cfg.args = args.iter().map(Into::into).collect();
        let (bridge, rx) = start(cfg);
        let mut seen = Vec::new();
        let xml = vst3_ref(&bundle, &hostile_cid(), "Summoner Lab Hostile");
        let mut sp = spec(&[&xml]);
        sp.geometry = Geometry {
            ch_in: 2,
            ..Geometry::stereo(b as u32)
        };
        sp.role = summoner_proto::codec::Role::Render;
        bridge
            .send(Command::Load {
                key,
                spec: sp,
                states: vec![],
            })
            .map_err(|_| "busy")
            .unwrap();
        let ready = wait_for(&rx, &mut seen, |event| {
            matches!(event,
                Event::ChainReady { key: which, .. } | Event::ChainDown { key: which, .. }
                    if *which == key)
        });
        let Event::ChainReady {
            link,
            incarnation,
            slots,
            ..
        } = ready
        else {
            panic!("the render chain did not become ready: {ready:?}");
        };
        assert!(
            slots.len() == 1 && slots[0].ok && !slots[0].quarantined,
            "hostile fixture did not load: {slots:?}"
        );
        let eng = Drive::new(
            Input::Once(input),
            vec![Bridged {
                params: vec![1.0],
                ..Bridged::fx(&link)
            }],
            b,
        );
        RenderSet {
            bridge,
            rx,
            link,
            eng,
            key,
            incarnation,
        }
    }

    fn finalize(&self, ack: u64) -> summoner_proto::codec::RenderVerdict {
        let (reply, verdict) = std::sync::mpsc::sync_channel(1);
        self.bridge
            .send(Command::FinalizeRender {
                incarnation: self.incarnation,
                pass: summoner_proto::codec::FinalizeRender {
                    chain_key: self.key,
                    last_ack: ack,
                },
                deadline: Instant::now() + Duration::from_secs(4),
                cancel: std::sync::Arc::default(),
                reply,
            })
            .map_err(|_| "busy")
            .unwrap();
        verdict
            .recv_timeout(Duration::from_secs(4))
            .unwrap()
            .unwrap()
    }

    fn set_state(&self, generation: u64, text: &[u8]) {
        self.bridge
            .send(Command::SetState {
                key: self.key,
                state: vst3_state(0, generation, text),
            })
            .map_err(|_| "busy")
            .unwrap();
    }

    /// One render block; the left channel.
    fn block(&mut self) -> Vec<f32> {
        use runecraft_ipc::bridge::sync::Waited;
        use std::sync::atomic::Ordering;
        let y = self.eng.block();
        let r = &self.link.region;
        let _ = r.seq_waker().wake();
        let until = Instant::now() + Duration::from_secs(5);
        while r.ack().load(Ordering::Acquire) < r.seq().load(Ordering::Acquire) {
            assert!(Instant::now() < until, "the render set never acked");
            if let Waited::Failed(e) = r.ack_waker().wait(
                r.ack().load(Ordering::Acquire),
                Some(Instant::now() + Duration::from_millis(50)),
            ) {
                panic!("the render set's ack wait failed: {e}");
            }
        }
        y
    }

    /// This set's slot.reactivated events so far: (latency, forced, abandoned).
    fn reactivated(&self, into: &mut Vec<(u32, bool, bool)>) {
        while let Ok(e) = self.rx.try_recv() {
            if let Event::SlotReactivated {
                key,
                slot: 0,
                latency,
                forced_take,
                abandoned,
                ..
            } = e
                && key == self.key
            {
                into.push((latency, forced_take, abandoned));
            }
        }
    }
}

/// A render set's latency handover is never forced (`summoner_plugin::handover::force_bound`): with every gap
/// between two render blocks past the take bound (a render worker held by a slower chain: 30 ms at B = 64, where the
/// bound is 5.33 ms, and at B = 512, where it is 21.33 ms), the take waits for the chain's own drain, every time. The
/// rendered sine has no step past the handover's bound anywhere in the transition (a forced take's drop to silence at
/// its block's first frame is a step of up to the sine's whole amplitude).
///
/// Mutation: the force bound applied to a render set too: the take is forced in a gap, `forced_take`, and the drop.
#[test]
fn a_render_sets_handover_waits_for_its_drain_past_any_block_gap() {
    if lab_plugins::absent("a_render_sets_handover_waits_for_its_drain_past_any_block_gap") {
        return;
    }
    const A: f32 = 0.5;
    let w = 2.0 * std::f64::consts::PI * 100.0 / SR;
    let frames = 48_000 * 6;
    let sine: std::sync::Arc<[f32]> = (0..frames)
        .map(|t| A * (w * t as f64).sin() as f32)
        .collect();
    for b in [64usize, 512] {
        let mut set = RenderSet::start(21, b, &[], sine.clone());
        let mut y = Vec::new();
        let mut events = Vec::new();
        let mut done: Option<usize> = None;
        let mut k = 0;
        while done.is_none_or(|d| k < d + 20) {
            if k == 4 {
                set.set_state(1, b"LATER=50:4096");
            }
            y.extend(set.block());
            // A gap past the take bound after every block.
            std::thread::sleep(Duration::from_millis(30));
            set.reactivated(&mut events);
            if done.is_none() && !events.is_empty() {
                done = Some(k);
            }
            k += 1;
            assert!(
                k * b < frames - b,
                "B = {b}: no slot.reactivated: {events:?}"
            );
        }
        drop(set);
        assert_eq!(
            events,
            [(4096, false, false)],
            "B = {b}: one cycle, never forced, never abandoned"
        );
        let x = |t: usize, d: usize| if t >= d { sine[t - d] } else { 0.0 };
        let p = (0..4 * b)
            .find(|p| (b..4 * b).all(|t| y[t] == x(t, *p)))
            .expect("the early blocks are the input at a fixed pipeline delay");
        let first = (0..y.len())
            .find(|&t| (y[t] - x(t, p)).abs() > 1e-6)
            .expect("the output leaves delay 0");
        let onset = (first..y.len())
            .find(|&t| (t..y.len()).all(|u| y[u] == x(u, p + 4096)))
            .expect("the output ends at delay 4096");
        let (at, step) = (first.max(1)..onset)
            .map(|t| (t, (y[t] - y[t - 1]).abs()))
            .fold((0, 0.0f32), |m, s| if s.1 > m.1 { s } else { m });
        let bound = A * w as f32
            + std::f32::consts::PI / (2.0 * summoner_plugin::handover::FADE as f32) * (2.0 * A);
        println!("render set B = {b}: largest step {step} at frame {at} (bound {bound})");
        assert!(
            step <= bound,
            "B = {b}: a step of {step} at frame {at} inside a render set's handover (bound {bound}): a forced take's \
             drop to silence"
        );
    }
}

/// A render set whose blocks stop while its slot is announced (the render paused past its horizon, here
/// `--test-render-take-horizon-ms 300`) is never taken by force: the cycle is abandoned at the horizon
/// (`slot.reactivated {abandoned, not forced}`), so no block is ever handed a forced take's drop to silence, and the
/// host application fails the render on that report.
///
/// Mutations: the horizon not applied to a render set (an unbounded wait): no report; the take forced at the horizon
/// (silence written on expiry): a report with `forced_take`, not abandoned.
#[test]
fn a_render_sets_handover_without_blocks_is_abandoned_at_its_horizon_never_forced() {
    if lab_plugins::absent(
        "a_render_sets_handover_without_blocks_is_abandoned_at_its_horizon_never_forced",
    ) {
        return;
    }
    let sine: std::sync::Arc<[f32]> = (0..48_000)
        .map(|t| 0.5 * (2.0 * std::f64::consts::PI * 100.0 / SR * t as f64).sin() as f32)
        .collect();
    let mut set = RenderSet::start(22, 512, &["--test-render-take-horizon-ms", "300"], sine);
    for _ in 0..4 {
        set.block();
    }
    // The restart at 20 ms; then no block at all.
    set.set_state(1, b"LATER=0:4096");
    let mut events = Vec::new();
    let until = Instant::now() + Duration::from_secs(3);
    while events.is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        set.reactivated(&mut events);
    }
    assert_eq!(
        events.first().map(|e| (e.1, e.2)),
        Some((false, true)),
        "the render set's cycle abandoned at its horizon, never forced: {events:?}"
    );
    use std::sync::atomic::Ordering;
    use summoner_proto::codec::{IncompleteTake, RenderVerdict};
    let ack = set.link.region.ack().load(Ordering::Acquire);
    assert_eq!(set.finalize(ack - 1), RenderVerdict::WrongAck);
    assert_eq!(
        set.finalize(ack),
        RenderVerdict::Incomplete {
            slot: 0,
            reason: IncompleteTake::Abandoned,
        }
    );
}

#[test]
fn a_fresh_prepare_preserves_the_render_sequence_and_rejects_the_previous_pass() {
    if lab_plugins::absent(
        "a_fresh_prepare_preserves_the_render_sequence_and_rejects_the_previous_pass",
    ) {
        return;
    }
    use std::sync::atomic::Ordering;
    use summoner_proto::codec::RenderVerdict;
    let input = vec![0.25; 8192].into();
    let mut set = RenderSet::start(23, 512, &[], input);
    set.block();
    let old_ack = set.link.region.ack().load(Ordering::Acquire);
    assert_eq!(set.finalize(old_ack), RenderVerdict::Clean);
    set.bridge
        .send(Command::PrepareFresh { key: set.key })
        .map_err(|_| "busy")
        .unwrap();
    let mut seen = Vec::new();
    wait_for(
        &set.rx,
        &mut seen,
        |e| matches!(e, Event::PreparedFresh { key, ok: true, .. } if *key == set.key),
    );
    assert_eq!(set.finalize(old_ack), RenderVerdict::WrongAck);
    set.block();
    let ack = set.link.region.ack().load(Ordering::Acquire);
    assert!(ack > old_ack);
    assert_eq!(set.finalize(old_ack), RenderVerdict::WrongAck);
    assert_eq!(set.finalize(ack), RenderVerdict::Clean);
}

/// Render finalization: a restart the plugin raises on the pass's last block (the hostile VST3's `LATER=0:4096`
/// right after the last block: its latency moves at once, its controller raises `kLatencyChanged` 20 ms later) is
/// answered `Incomplete {Pending}` at the pass's final verdict: the take needs another block, and a render set never
/// forces one (its horizon here is the default 33 s, so nothing abandons it during the test). The verdict is asked at
/// the last ack until the restart has been raised: before it the pass is clean, from it on pending, never clean
/// again inside the test. The finalize reads the plugin's restart notices itself (it never waits for the message
/// thread's poll).
#[test]
fn a_restart_on_the_last_block_is_pending_at_the_final_verdict() {
    if lab_plugins::absent("a_restart_on_the_last_block_is_pending_at_the_final_verdict") {
        return;
    }
    use std::sync::atomic::Ordering;
    use summoner_proto::codec::{IncompleteTake, RenderVerdict};
    let sine: std::sync::Arc<[f32]> = (0..48_000)
        .map(|t| 0.5 * (2.0 * std::f64::consts::PI * 100.0 / SR * t as f64).sin() as f32)
        .collect();
    let mut set = RenderSet::start(24, 512, &[], sine);
    for _ in 0..4 {
        set.block();
    }
    let ack = set.link.region.ack().load(Ordering::Acquire);
    assert_eq!(
        set.finalize(ack),
        RenderVerdict::Clean,
        "before the restart"
    );
    set.set_state(1, b"LATER=0:4096");
    let pending = RenderVerdict::Incomplete {
        slot: 0,
        reason: IncompleteTake::Pending,
    };
    let until = Instant::now() + Duration::from_secs(3);
    let mut verdict = RenderVerdict::Clean;
    while verdict == RenderVerdict::Clean && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        verdict = set.finalize(ack);
    }
    assert_eq!(
        verdict, pending,
        "a restart on the last block needs another block"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        set.finalize(ack),
        pending,
        "still pending: no block ran, nothing forced"
    );
}
