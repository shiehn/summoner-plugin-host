//! The reader thread: frames in. Inline ops are answered here. Unpark completion waits for the worker. Every
//! other op is receipt-acked here (before it runs) and posted to the message thread, which runs them in
//! arrival order. A protocol error exits 4, as does a truncated control message (MSG_CTRUNC) or a refused record;
//! a frame without its descriptor exits 5; a `hello` with another number of objects than [`HELLO_OBJECTS`] exits 6
//! ([`EXIT_PAIR_MISMATCH`]); EOF or a recv error (the host application is gone) exits 0. (Exit 2 is a usage error,
//! before fd 3; exit 3 the orphan watch, or on Windows a host outside a kill-on-close job.)
use crate::host::{Op, Posted, Shared};
use crate::transport;
use crate::wire::{self, die, empty};
use runecraft_ipc::bridge::{MachReceive, MachSend};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::Duration;
use summoner_proto::codec::{self, Direction, Frame, kind};
use summoner_rt::region::ChildPage;

/// The typed meta; a meta that is not a JSON object is a protocol error (fields of the wrong type read as
/// defaults).
fn meta<T: for<'de> serde::Deserialize<'de> + Default>(f: &Frame) -> T {
    if let Err(e) = f.meta_as::<serde_json::Value>() {
        die(4, &format!("protocol error: {e}"));
    }
    f.meta_as::<T>().unwrap_or_default()
}

/// The descriptors a frame carries come off the queue in order: `fds` of them (default 1); the first is kept.
/// A descriptor received with a frame, as the object the region views map.
#[cfg(unix)]
pub(crate) fn received(fd: transport::Object) -> runecraft_ipc::channel::Transferable {
    runecraft_ipc::channel::unix::TransferableExt::from_fd(
        fd,
        runecraft_ipc::channel::Access::ReadWrite,
    )
}

/// An object received with a frame: on Windows already the handle the parent duplicated in, with its kind and rights.
#[cfg(windows)]
pub(crate) fn received(o: transport::Object) -> runecraft_ipc::channel::Transferable {
    o
}

/// The objects a `hello` carries: the child page; on Windows also its hub set's section (any one member's opens the
/// whole set). Another number is a mismatched pair.
#[cfg(unix)]
pub(crate) const HELLO_OBJECTS: u32 = 1;
/// The objects a `hello` carries: the child page; on Windows also its hub set's section (any one member's opens the
/// whole set). Another number is a mismatched pair.
#[cfg(windows)]
pub(crate) const HELLO_OBJECTS: u32 = 2;
/// The objects a `chain.load` carries: the region; on Windows also its two doorbells' events (seq, ack) and the
/// chain's waiter event (its `fanSlot`). Another number is a mismatched pair.
#[cfg(unix)]
pub(crate) const LOAD_OBJECTS: u32 = 1;
/// The objects a `chain.load` carries: the region; on Windows also its two doorbells' events (seq, ack) and the
/// chain's waiter event (its `fanSlot`). Another number is a mismatched pair.
#[cfg(windows)]
pub(crate) const LOAD_OBJECTS: u32 = 4;
/// This platform's name in a pair-mismatch reason.
const OS_NAME: &str = if cfg!(windows) { "Windows" } else { "unix" };

/// The child's exit when a `hello` carries more than one descriptor: a unix pair hands over one mapping per frame
/// and no hub object, so more means the host application and this child are a mismatched pair. Before any reply;
/// the summoner supervisor's `EXIT_PAIR_MISMATCH` (the same value) makes it terminal (no respawn, no blame).
pub(crate) const EXIT_PAIR_MISMATCH: i32 = 6;

/// A frame's objects off the queue: the `fds` it names (0 reads as the legacy default, 1), all of them, in order
/// (none is left for the next frame). The callers refuse a count other than their frame's ([`HELLO_OBJECTS`],
/// [`LOAD_OBJECTS`]), closing them all.
fn take_fds(
    fds: &mut VecDeque<transport::Object>,
    want: u32,
    what: &str,
) -> Vec<transport::Object> {
    let n = want.max(1);
    if fds.len() < n as usize {
        die(5, &format!("{what} without its descriptor"));
    }
    fds.drain(..n as usize).collect()
}

/// The exit for a child page `hello` could not open. On unix always 5 (the page itself). On Windows the hub set's
/// object is taken by the floor, which refuses a missing or mistyped one (`InvalidData`): with the count already
/// right, that is a mismatched pair (exit 6); any other failure stays 5.
fn page_refusal_exit(e: &std::io::Error) -> i32 {
    if cfg!(windows) && e.kind() == std::io::ErrorKind::InvalidData {
        EXIT_PAIR_MISMATCH
    } else {
        5
    }
}

pub fn reader_thread(
    mut sock: transport::Rx,
    sh: Arc<Shared>,
    ops: Sender<Posted>,
    slot0: Option<MachSend>,
    own: Option<Arc<MachReceive>>,
) {
    let w = sh.w.clone();
    let mut dec = codec::Decoder::new(Direction::ToChild);
    let mut buf = vec![0u8; 64 * 1024];
    let mut fds: VecDeque<transport::Object> = VecDeque::new();
    let mut slot0 = slot0;
    // The `corr` of the frame being read, given to every op it posts.
    let corr_now: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let post = |op: Op| {
        // The message thread gone means we are exiting anyway.
        let _ = ops.send(Posted {
            corr: corr_now.borrow().clone(),
            op,
        });
    };
    loop {
        let mut got = Vec::new();
        let n = wire::recv_or_exit(&mut sock, &mut buf, &mut got);
        fds.extend(got);
        let mut frames: Vec<Frame> = Vec::new();
        if let Err(e) = dec.feed(&buf[..n], &mut |f| frames.push(f)) {
            die(4, &format!("protocol error: {e}"));
        }
        for f in frames {
            let (k, id) = (f.header.kind, f.header.id);
            // The request's `corr` (any kind; a child struct ignores the key), read before the typed decode with
            // summoner-proto's lenient reader and the log's corr grammar (`runecraft_log::corr_ok`, the one check every
            // hop makes). An invalid one is ignored and counted, with one line and one warning record; the op runs.
            *corr_now.borrow_mut() = corr_of_request(&sh, k, id, &f);
            match k {
                kind::HELLO => {
                    if sh.opts.hang_at_hello {
                        // Wedged before its first answer (the orphan watch still ends it with the parent).
                        loop {
                            std::thread::sleep(Duration::from_secs(3600));
                        }
                    }
                    let m: codec::Hello = meta(&f);
                    let objs = take_fds(&mut fds, m.fds, "hello");
                    let n = objs.len();
                    // A mismatched pair: refused before any reply, every object closed.
                    // Mutation `mutant_hello_extra_fd_accepted`: the page is opened from the first, as before.
                    if n != HELLO_OBJECTS as usize && !cfg!(mutant_hello_extra_fd_accepted) {
                        drop(objs);
                        die(
                            EXIT_PAIR_MISMATCH,
                            &format!(
                                "hello carries {n} descriptors; a {OS_NAME} hello carries {HELLO_OBJECTS} (a mismatched host/child pair)"
                            ),
                        );
                    }
                    // The page, then its hub set's objects (none on unix).
                    let mut objs = objs.into_iter().map(received);
                    let pfd = objs.next().expect("take_fds takes at least one");
                    let mut bells: Vec<_> = objs.collect();
                    let page = ChildPage::open(pfd, &mut bells).unwrap_or_else(|e| {
                        die(page_refusal_exit(&e), &format!("the child page: {e}"))
                    });
                    drop(bells);
                    // The child page wired in place at hello, counted.
                    if let Err(e) = page.wire() {
                        eprintln!(
                            "[summoner-host] the child page was not wired ({e:?}); it runs unwired"
                        );
                        sh.page_unwired.store(e.bytes as u64, Ordering::Relaxed);
                    }
                    sh.set_page(Arc::new(page));
                    // The channel hello goes to slot 0's port before the reply.
                    let mut b = false;
                    if let (Some(s0), Some(own)) = (slot0.take(), own.as_ref()) {
                        b = s0.send_making(std::process::id() as u64, own, 1000).is_ok();
                    }
                    // The formats this child hosts, by the names the host application expects (the test double first,
                    // listed only under the test hooks). The supervisor does not read them.
                    let mut formats = Vec::new();
                    if cfg!(feature = "test-hooks") {
                        formats.push("summoner-test".to_string());
                    }
                    formats.extend(["VST3".to_string(), "AudioUnit".to_string()]);
                    // The child-wide memory wired at hello (the page), and what a refusal left unwired.
                    let (wired_bytes, unwired_bytes) = (
                        sh.page().map_or(0, |p| p.wired_bytes()),
                        sh.page_unwired.load(Ordering::Relaxed),
                    );
                    let r = {
                        let mut msg = codec::HelloReply::default();
                        msg.pid = std::process::id();
                        msg.protocol = if m.param_edit_receipts {
                            wire::PROTOCOL.max(codec::PARAM_EDIT_RECEIPTS_PROTOCOL)
                        } else {
                            wire::PROTOCOL
                        };
                        msg.child_id = m.child_id;
                        msg.host = "native".to_string();
                        msg.formats = formats;
                        msg.mach_slot0 = b;
                        msg.wired_bytes = wired_bytes;
                        msg.unwired_bytes = unwired_bytes;
                        msg.finalize_render = true;
                        msg.param_edit_receipts = m.param_edit_receipts;
                        sh.param_edit_receipts
                            .store(msg.param_edit_receipts, Ordering::Release);
                        msg
                    };
                    wire::reply(&w, k, id, &r, &[]);
                    if std::env::var_os("SUMMONER_PLUGIN_HOST_VERBOSE").is_some_and(|v| v == "1") {
                        eprintln!(
                            "[summoner-host] up: pid {}, route {}",
                            std::process::id(),
                            if b { "B" } else { "A (or none yet)" }
                        );
                    }
                }
                kind::PING => wire::reply(&w, k, id, &empty(), &[]),
                // Inline, on this thread, so it lands even while the message thread is inside a
                // plugin.
                kind::LOG_SET => log_set(&sh, id, &f, corr_now.borrow().as_deref()),
                kind::STATE_GENERATIONS => wire::reply(&w, k, id, &sh.generations(), &[]),
                kind::SHUTDOWN => post(Op::Shutdown(id)),
                kind::CHAIN_LOAD => {
                    let m: codec::ChainLoad = meta(&f);
                    // Whether `instanceId` is in the meta at all (any present value is checked, 0 included).
                    let given = f
                        .meta_as::<serde_json::Value>()
                        .is_ok_and(|v| v.get("instanceId").is_some());
                    let objs = take_fds(&mut fds, m.fds, "chain.load");
                    let n = objs.len();
                    wire::reply(&w, k, id, &empty(), &[]);
                    // A mismatched pair: this load fails (`chain.loaded {ok: false}`, reason `pairMismatch`), every
                    // object closed; the child and its other chains go on. Mutation
                    // `mutant_load_extra_fd_accepted`: the region is mapped from the first, as before.
                    if n != LOAD_OBJECTS as usize && !cfg!(mutant_load_extra_fd_accepted) {
                        drop(objs);
                        post(Op::LoadRefused(
                            m.chain_key,
                            format!(
                                "pairMismatch: chain.load carries {n} descriptors; a {OS_NAME} chain.load carries {LOAD_OBJECTS}"
                            ),
                        ));
                    } else if cfg!(windows)
                        && m.fan_slot.is_none()
                        && !cfg!(mutant_fan_slot_optional)
                    {
                        // Windows: the chain's waiter event rides with the load, at the slot `fanSlot` names; a load
                        // without one cannot wait on its hubs. Mutation `mutant_fan_slot_optional`: slot 0 is taken.
                        drop(objs);
                        post(Op::LoadRefused(
                            m.chain_key,
                            "fan_slot_missing: a Windows chain.load names its waiter slot (fanSlot)".into(),
                        ));
                    } else {
                        post(Op::Load(m, objs, given));
                    }
                }
                kind::CHAIN_PARK | kind::CHAIN_UNPARK => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    let m: codec::ChainUnpark = meta(&f);
                    let unpark = k == kind::CHAIN_UNPARK;
                    park(&sh, m, !unpark, corr_now.borrow().as_deref());
                    // Wake the message thread: it sends chain.unparked once the worker has switched.
                    if unpark && !cfg!(mutant_unpark_no_nudge) {
                        post(Op::UnparkPending);
                    }
                }
                kind::CHAIN_PREPARE_FRESH => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    let m: codec::ChainRef = meta(&f);
                    post(Op::PrepareFresh(m.chain_key));
                }
                kind::CHAIN_FINALIZE_RENDER => match f.meta_as::<codec::FinalizeRender>() {
                    Ok(pass) => post(Op::FinalizeRender(id, pass)),
                    Err(e) => wire::error(&w, k, id, -32602, &format!("chain.finalizeRender: {e}")),
                },
                kind::CHAIN_UNLOAD | kind::CHAIN_PREPARE => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    let m: codec::ChainRef = meta(&f);
                    post(if k == kind::CHAIN_UNLOAD {
                        if let Some(chain) = sh.chain(m.chain_key) {
                            chain.cancel_unpark();
                        }
                        Op::Unload(m.chain_key)
                    } else {
                        Op::Prepare(m.chain_key)
                    });
                }
                kind::STATE_SET => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    let m: codec::StateSet = meta(&f);
                    post(Op::SetState(m, f.blob));
                }
                kind::EDITOR_OPEN | kind::EDITOR_CLOSE => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    let m: codec::EditorRef = meta(&f);
                    post(if k == kind::EDITOR_OPEN {
                        Op::EditorOpen(m)
                    } else {
                        Op::EditorClose(m)
                    });
                }
                kind::WORKGROUP_ATTACH => {
                    wire::reply(&w, k, id, &empty(), &[]);
                    post(Op::Workgroup(meta(&f)));
                }
                kind::STATE_GET => post(Op::GetState(id, meta(&f))),
                kind::PARAM_LIST => post(Op::ParamList(id, meta(&f))),
                // Protocol 3.7: every field of `param.set` is required, so a meta missing one is answered
                // invalid-params, never applied as a default.
                kind::PARAM_SET => match f.meta_as::<codec::ParamSet>() {
                    Ok(m) => post(Op::ParamSet(id, m)),
                    Err(e) => wire::error(&w, k, id, -32602, &format!("param.set: {e}")),
                },
                // Protocol 3.2: every field of `slot.setEnabled` is required (the host application's type has no
                // defaults), so a meta missing one is answered invalid-params, never applied as a default.
                kind::SLOT_SET_ENABLED => {
                    let _: serde_json::Value = meta(&f);
                    match f.meta_as::<codec::SlotEnabled>() {
                        Ok(m) => post(Op::SlotEnabled(id, m)),
                        Err(e) => wire::error(&w, k, id, -32602, &format!("slot.setEnabled: {e}")),
                    }
                }
                kind::SCAN => wire::error(
                    &w,
                    k,
                    id,
                    -32601,
                    "not in the live child (scan is --scan's)",
                ),
                _ => wire::error(&w, k, id, -32601, "not in summoner-host"),
            }
        }
        // A descriptor rides on its frame's first byte. Where the kernel puts the boundary of a descriptor-bearing
        // segment differs (Linux ends a recv after that byte's segment, so one recv can hold the tail of one frame and
        // the head of the next with its descriptor; macOS starts a recv there), so strays are judged only at a frame
        // boundary, once every frame this recv completed has been dispatched: with no frame half read, a descriptor
        // still queued is one no frame claimed (beyond its fds, or on a kind that takes none). It is closed, counted on
        // one stderr line, and never handed to a later frame. Mutation `mutant_stray_fds_kept`: it stays queued and
        // the next `chain.load` maps it.
        if dec.at_boundary() && !fds.is_empty() && !cfg!(mutant_stray_fds_kept) {
            eprintln!(
                "[summoner-host] {} descriptor(s) no frame claimed: closed",
                fds.len()
            );
            fds.clear();
        }
    }
}

/// `chain.park` / `chain.unpark`, inline: park wakes the chain off its hub so it re-checks and waits on its
/// own seq. Unpark requests a hub switch and wakes the old hub and the dedicated seq.
/// The message thread emits completion after the worker applies the request.
fn park(sh: &Shared, m: codec::ChainUnpark, park: bool, corr: Option<&str>) {
    let Some(c) = sh.chain(m.chain_key) else {
        return;
    };
    let old_group = c.request_routing(m.group, park, corr);
    if let Some(page) = sh.page() {
        let _ = page.hub_waker(old_group).wake();
    }
    if park {
        let reply = codec::ChainRef::new(m.chain_key, true);
        wire::answer_event(&sh.w, kind::CHAIN_PARKED, &reply, &[], corr);
    } else {
        let _ = c.region.seq_waker().wake_all();
    }
}

/// A request's `corr`, if it meets the log's corr grammar; an invalid one is ignored and counted (never a refusal: the
/// key is advisory). `--cfg mutant_corr_unchecked` (never in a normal build) takes any string; reader_edges's corr test
/// fails.
fn corr_of_request(sh: &Shared, k: u16, id: u64, f: &Frame) -> Option<String> {
    let read = codec::corr_of_meta(&f.meta);
    #[cfg(mutant_corr_unchecked)]
    let read = match read {
        codec::CorrRead::Invalid => f
            .meta_as::<serde_json::Value>()
            .ok()
            .and_then(|v| v.get("corr").and_then(|c| c.as_str()).map(str::to_string))
            .map_or(codec::CorrRead::Invalid, codec::CorrRead::Valid),
        r => r,
    };
    match read {
        codec::CorrRead::Absent => None,
        codec::CorrRead::Valid(c) => Some(c),
        codec::CorrRead::Invalid => {
            sh.corr_ignored.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "[summoner-host] kind {k} id {id}: corr is not 1..=64 bytes of [A-Za-z0-9._:-] (ignored)"
            );
            use crate::diag::{Level, Value, area, log};
            log(
                Level::Warn,
                area::HOST,
                None,
                "corr.ignored",
                vec![("kind", Value::U64(k as u64)), ("id", Value::U64(id))],
            );
            None
        }
    }
}

/// `log.set {levels, expiresInMs?}`, Inline. Check 1, the decode; checks 2-4, the host application's
/// `LogSet::check` (every nibble a known level, the expiry in 1..=86,400,000 ms); check 5, this child's drainer is
/// installed (it was given `--log-dir`; without one nothing could ever expire a level). Any refusal is `-32602` and
/// applies nothing. Then `runecraft_log::set_levels`: the child's own drainer expires it on the child's clock, back to
/// its launch levels (`SUMMONER_LOG`). The answer echoes the request's corr. Check 5 holds by construction here (`main`
/// installs the drainer with or without a folder; it refuses only after a failed install). `--cfg
/// mutant_log_set_unchecked` (never in a normal build) skips checks 2-4; reader_edges's refusal test fails.
fn log_set(sh: &Shared, id: u64, f: &Frame, corr: Option<&str>) {
    let refuse = |why: &str| {
        sh.log_set_refused.fetch_add(1, Ordering::Relaxed);
        eprintln!("[summoner-host] {why}");
        wire::answer_error(&sh.w, kind::LOG_SET, id, -32602, why, corr);
    };
    let m: codec::LogSet = match f.meta_as() {
        Ok(m) => m,
        Err(e) => return refuse(&format!("log.set: {e}")),
    };
    let checked = if cfg!(mutant_log_set_unchecked) {
        Ok((m.levels, m.expires_in_ms.map(Duration::from_millis)))
    } else {
        m.check()
    };
    let (word, expires) = match checked {
        Ok(v) => v,
        Err(why) => return refuse(why),
    };
    if !crate::diag::installed() {
        return refuse("log.set: no log folder (--log-dir): nothing could expire a level");
    }
    crate::diag::set_levels(word, expires);
    sh.log_set_applied.fetch_add(1, Ordering::Relaxed);
    wire::answer_reply(
        &sh.w,
        kind::LOG_SET,
        id,
        &codec::LogSetReply::new(crate::diag::levels()),
        &[],
        corr,
    );
}
