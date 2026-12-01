//! The fatal-fault handler and the plugin breadcrumb (a crash is attributed to the plugin op in flight).
//!
//! One log format and one breadcrumb, two bodies: on unix a signal handler (`crash/unix.rs`, with the per-OS alternate
//! stack in `crash/linux.rs` and `crash/macos.rs`), on Windows a vectored exception filter plus a panic hook
//! (`crash/windows.rs`), which writes the same record with the exception's name and code on the `Signal:` line. The
//! signal-handling notes below are the unix body's.
//!
//! The file and its lines are the crash-log format the app reads:
//!
//! ```text
//! <log dir>/summoner-host-crash-<pid>.log   (appended; stderr when it cannot be opened)
//!
//! ==== summoner-host crash ====
//! Signal: SIGSEGV (11)
//! PID: <pid>
//! Backtrace:
//! <backtrace_symbols_fd lines>
//! plugin-op: <op> <detail>                    (only while a plugin op is in flight)
//! ```
//!
//! then `[summoner-host] FATAL <signal>, crash log: <path>` and the breadcrumb on stderr, and the signal re-raised
//! with its default action, so the process still dies of it (the supervisor reads the signal).
//!
//! Async-signal-safety: the handler only reads atomics and fixed buffers and calls `open`, `write`, `close`,
//! `backtrace`, `backtrace_symbols_fd`, `signal` and `raise` (the two backtrace calls are not on POSIX's list). The
//! breadcrumb's writer is the message thread only; a torn read can at worst garble the one breadcrumb line, never
//! memory. `backtrace` and `backtrace_symbols_fd` may allocate on their first call (lazy initialisation in libunwind /
//! dyld), so [`install`] makes that first call, outside any signal context.
//!
//! Reentrancy: a second fatal signal while the handler runs (a SIGBUS inside the SIGSEGV handler, say) goes straight
//! to the default action; the handler's own stack is not trusted twice.
//!
//! **The alternate stack's limit.** The handler runs on the thread's alternate signal stack (`SA_ONSTACK`), which
//! Rust's std gives every thread *it* creates (and the main thread), so a stack overflow there is logged. On Linux,
//! std's stack holds one kernel signal frame, and on a CPU with a large extended register state (AMX: about 12 KiB a
//! frame) a nested fault's second frame overflows it. Arming the handler therefore gives the arming thread a stack
//! sized for two frames and the handler (`crash/linux.rs`, at least 64 KiB), kept for the process's lifetime (a
//! plugin's exit-time destructor still has it), and every other thread the host starts calls [`arm_this_thread`]
//! first thing, which gives it the same until that thread ends. A thread that never calls it keeps std's stack:
//! there a nested fault can still end in the kernel's SIGSEGV instead of the second signal (the one log is usually
//! still written, as a single fault fits, but that is not proven on every CPU). A thread a
//! plugin creates itself (`pthread_create`) has no alternate stack: a stack overflow on it faults again inside the
//! handler and the kernel ends the process without a log. A fix (a `sigaltstack` per foreign thread, installed by a
//! `pthread_create` interposer or at the thread's first call into the host) is future work, if a real plugin shows it.
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use summoner_proto::host_names::{CRASH_BANNER, CRASH_LOG_STEM, crash_log_name};

// The fatal-fault handler of each OS (the format and the breadcrumb are this file's, shared): unix's signal handler,
// Windows' unhandled-exception filter.
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

const OP_CAP: usize = 63;
const DETAIL_CAP: usize = 191;
const DIR_CAP: usize = 512;

static OP: [AtomicU8; OP_CAP] = [const { AtomicU8::new(0) }; OP_CAP];
static OP_LEN: AtomicUsize = AtomicUsize::new(0);
static DETAIL: [AtomicU8; DETAIL_CAP] = [const { AtomicU8::new(0) }; DETAIL_CAP];
static DETAIL_LEN: AtomicUsize = AtomicUsize::new(0);
static SET: AtomicBool = AtomicBool::new(false);
static DIR: [AtomicU8; DIR_CAP] = [const { AtomicU8::new(0) }; DIR_CAP];
static DIR_LEN: AtomicUsize = AtomicUsize::new(0);
/// The diagnostic log file the drainer writes (its name, set before it is opened) and the
/// last `seq` it flushed: the crash handler adds them as one line, atomics only.
const DIAG_CAP: usize = 256;
static DIAG: [AtomicU8; DIAG_CAP] = [const { AtomicU8::new(0) }; DIAG_CAP];
static DIAG_LEN: AtomicUsize = AtomicUsize::new(0);
/// The last flushed `seq`'s source (`runecraft_log::flushed_seq`: one relaxed atomic load, async-signal-safe).
static DIAG_SEQ: std::sync::OnceLock<fn() -> u64> = std::sync::OnceLock::new();

/// Names the diagnostic log file for the crash handler's line: its FILE NAME (as the host application's fatal-signal
/// line, `diag <file name> seq <n>`), truncated to 256 bytes.
pub fn set_diag_file(path: &Path) {
    let name = path.file_name().unwrap_or(path.as_os_str());
    store(&DIAG, &DIAG_LEN, name.as_encoded_bytes());
}

/// Where the crash handler reads the last `seq` the diagnostic log flushed (`runecraft_log::flushed_seq`, set once
/// at the log's install). The function must be an atomic load and nothing else: the handler calls it.
pub fn set_diag_seq_source(f: fn() -> u64) {
    let _ = DIAG_SEQ.set(f);
}

/// The log file at install was refused (not a plain, single-link regular file): the report goes to stderr.
static NO_FILE: AtomicBool = AtomicBool::new(false);
/// Set by the first fatal signal; a second one, while the handler runs, dies at once.
static IN_HANDLER: AtomicBool = AtomicBool::new(false);
fn store(dst: &[AtomicU8], len: &AtomicUsize, src: &[u8]) {
    let n = src.len().min(dst.len());
    for (d, s) in dst.iter().zip(&src[..n]) {
        d.store(*s, Ordering::Relaxed);
    }
    len.store(n, Ordering::Release);
}

/// Records the plugin op in flight (the message thread only): `op` and `detail` (the plugin's name), truncated to
/// caps of 63 and 191 bytes.
pub fn set_breadcrumb(op: &str, detail: &str) {
    SET.store(false, Ordering::Release);
    store(&OP, &OP_LEN, op.as_bytes());
    store(&DETAIL, &DETAIL_LEN, detail.as_bytes());
    SET.store(true, Ordering::Release);
}

/// No plugin op in flight.
pub fn clear_breadcrumb() {
    SET.store(false, Ordering::Release);
}

/// A fixed buffer the handler formats into (no allocation).
struct Line<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Line<N> {
    const fn new() -> Self {
        Line { b: [0; N], n: 0 }
    }
    // The unix handler reuses its static lines; the Windows filter builds fresh ones.
    #[cfg_attr(windows, allow(dead_code))]
    fn clear(&mut self) -> &mut Self {
        self.n = 0;
        self
    }
    fn bytes(&mut self, s: &[u8]) -> &mut Self {
        let k = s.len().min(N - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s[..k]);
        self.n += k;
        self
    }
    fn atomics(&mut self, src: &[AtomicU8], len: &AtomicUsize) -> &mut Self {
        let l = len.load(Ordering::Acquire).min(src.len());
        for a in &src[..l] {
            if self.n < N {
                self.b[self.n] = a.load(Ordering::Relaxed);
                self.n += 1;
            }
        }
        self
    }
    fn num(&mut self, v: i64) -> &mut Self {
        if v < 0 {
            self.bytes(b"-");
        }
        let mut d = [0u8; 20];
        let mut i = d.len();
        let mut u = v.unsigned_abs();
        loop {
            i -= 1;
            d[i] = b'0' + (u % 10) as u8;
            u /= 10;
            if u == 0 {
                break;
            }
        }
        self.bytes(&d[i..])
    }
    fn as_slice(&self) -> &[u8] {
        &self.b[..self.n]
    }
}

/// "plugin-op: <op> <detail>\n", or empty when no op is in flight.
fn breadcrumb_line(out: &mut Line<288>) {
    if !SET.load(Ordering::Acquire) {
        return;
    }
    out.bytes(b"plugin-op: ")
        .atomics(&OP, &OP_LEN)
        .bytes(b" ")
        .atomics(&DETAIL, &DETAIL_LEN)
        .bytes(b"\n");
}

/// Installs the handler (unix: SIGSEGV, SIGBUS, SIGABRT, SIGFPE and SIGILL; Windows: fatal exceptions and uncaught
/// panics), logging into `log_dir`, which the caller chooses (for example `$HOME/Library/Logs` on macOS, the user's
/// local application data on Windows, `/tmp` without a home). The directory is not created: if it is missing, the log
/// goes to stderr. Call once, at start, before any thread that hosts a plugin.
/// `Err` (nothing installed) when `log_dir` does not fit the handler's buffer (longer than 512 bytes: never
/// truncated), or when this process's log file already exists as anything but a plain regular file with one link (as
/// the host application's crash log does). The caller decides: with `--crash-log` a usage
/// error; without it, [`install_to_stderr`].
pub fn install(log_dir: &Path) -> Result<(), crate::Error> {
    install_why(log_dir).map_err(crate::Error::from)
}

fn install_why(log_dir: &Path) -> Result<(), String> {
    let dir = log_dir.as_os_str().as_encoded_bytes();
    if dir.len() > DIR_CAP {
        return Err(format!(
            "the crash-log folder is {} bytes, longer than {DIR_CAP}",
            dir.len()
        ));
    }
    let file = log_dir.join(crash_log_name(std::process::id()));
    os::plain_or_absent(&file)?;
    store(&DIR, &DIR_LEN, dir);
    NO_FILE.store(false, Ordering::Release);
    os::arm();
    Ok(())
}

/// The handler, every report to stderr (the supervisor's capture has it): the no-flag fallback when [`install`]
/// refuses its folder.
pub fn install_to_stderr() {
    NO_FILE.store(true, Ordering::Release);
    os::arm();
}

/// Gives the calling thread the stack the crash handler needs, as [`install`] gives the thread that arms it. Linux: an
/// alternate signal stack sized for two kernel signal frames and the handler (at least 64 KiB, above a guard page),
/// unmapped when the thread ends. macOS: std's alternate stack already suffices; nothing is mapped. Windows: the
/// thread's stack guarantee is raised to what the filter needs after an overflow. Returns the calling thread's handler
/// stack afterwards, in bytes (the alternate stack, or the Windows guarantee; 0: none).
///
/// **It allocates** (an `mmap`, and a thread-local registration on first use): call it first thing in a thread, before
/// any plugin call, and never on an audio callback. Calling it again on the same thread changes nothing.
///
/// The mutation `--cfg mutant_crash_thread_unarmed` (never in a normal build) arms nothing:
/// `a_spawned_thread_that_arms_gets_the_sized_stack_and_it_is_unmapped_at_exit` must fail.
pub fn arm_this_thread() -> usize {
    os::arm_this_thread()
}

/// Why the process ends by its own hand, as [`record_fatal`]'s `Signal:` line names it: `abort (0)`, `panic (101)`
/// (101: the exit code of a panic that escapes `main`). Non-exhaustive: a later cause can be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fatal {
    /// One of this program's own aborts.
    Abort,
    /// A panic that escaped `main` or a thread's entry.
    Panic,
}

impl Fatal {
    #[cfg_attr(unix, allow(dead_code))]
    fn name(self) -> &'static [u8] {
        match self {
            Fatal::Abort => b"abort",
            Fatal::Panic => b"panic",
        }
    }
    #[cfg_attr(unix, allow(dead_code))]
    fn code(self) -> i64 {
        match self {
            Fatal::Abort => 0,
            Fatal::Panic => 101,
        }
    }
}

/// Writes the crash record for a death by this program's own hand, before it happens: `reason` as the `Signal:`
/// line, `message` (truncated) as a `message:` line, then the backtrace, the last panic's `panic:` line and the
/// breadcrumb. Called right before each of this program's own aborts, and by [`fatal_on_escape`]. Windows: the
/// record, into the installed crash folder (or stderr); an abort there is `__fastfail`, which runs no exception
/// filter, so without this it would leave none. unix: nothing yet (the signal handler records an abort's SIGABRT, as
/// before).
pub fn record_fatal(reason: Fatal, message: &str) {
    os::record_fatal(reason, message.as_bytes());
}

/// Runs `f` (the body of `main` or of a thread's entry); a panic that escapes it is recorded ([`record_fatal`],
/// [`Fatal::Panic`]) and then continues as before (the same unwind: `main`'s exit code 101, the same stderr).
/// Windows: caught, recorded, resumed. unix: `f` alone, as before.
pub fn fatal_on_escape<R>(f: impl FnOnce() -> R) -> R {
    os::fatal_on_escape(f)
}

/// The lab's death switch (feature `lab-deaths`, enabled by the test double alone, so the product child never reads
/// it: the release-build link guard checks the name is absent from a build without test-hooks): with
/// `SUMMONER_LAB_DEATH=kill` in the environment, every lab death (the test double's, the lab plugins') is a SIGKILL,
/// which leaves no crash report in the user's real `~/Library/Logs/DiagnosticReports`. Tests that only need "the child
/// died" set it; the few that test a signal's kind or its handler do not. The supervisor maps any death to a crash
/// either way.
#[cfg(feature = "lab-deaths")]
pub fn quiet_deaths() -> bool {
    static Q: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *Q.get_or_init(|| {
        std::env::var_os(summoner_proto::host_names::LAB_DEATH_ENV).is_some_and(|v| v == "kill")
    })
}

/// A lab death by `abort()`, or a SIGKILL under [`quiet_deaths`].
#[cfg(feature = "lab-deaths")]
pub fn lab_abort() -> ! {
    if quiet_deaths() {
        os::kill_self();
    }
    record_fatal(Fatal::Abort, "lab death: abort");
    std::process::abort()
}

/// A lab death by a nested fatal signal (unix): SIGSEGV, whose handler then faults (SIGBUS) while it logs. The process
/// must die of the second signal with one log. Never turned into a SIGKILL under [`quiet_deaths`]: it exists to test
/// the handler on the calling thread's alternate stack.
#[cfg(all(unix, feature = "lab-deaths"))]
pub fn lab_nested_fault() -> ! {
    os::lab_nested_fault()
}

/// A lab death by SIGSEGV ([`raise_segv`]), or a SIGKILL under [`quiet_deaths`].
#[cfg(feature = "lab-deaths")]
pub fn lab_segv() -> ! {
    if quiet_deaths() {
        os::kill_self();
    }
    raise_segv()
}

/// The test double's hostile state `SEGV`: a fatal memory fault on the calling thread, as a bad pointer inside a
/// plugin gives (unix: SIGSEGV; Windows: an access violation). With the handler installed it is logged and the process
/// still dies of it.
pub fn raise_segv() -> ! {
    os::raise_segv()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_breadcrumb_line_is_the_oracle_childs_and_truncates_to_its_caps() {
        set_breadcrumb("setState", "segv");
        let mut l = Line::<288>::new();
        breadcrumb_line(&mut l);
        assert_eq!(l.as_slice(), b"plugin-op: setState segv\n");
        clear_breadcrumb();
        let mut l = Line::<288>::new();
        breadcrumb_line(&mut l);
        assert!(l.as_slice().is_empty());
        let long = "x".repeat(400);
        set_breadcrumb(&long, &long);
        let mut l = Line::<288>::new();
        breadcrumb_line(&mut l);
        assert_eq!(l.n, "plugin-op: ".len() + OP_CAP + 1 + DETAIL_CAP + 1);
        clear_breadcrumb();
        let mut n = Line::<32>::new();
        n.num(0).bytes(b" ").num(-42).bytes(b" ").num(1234567890123);
        assert_eq!(n.as_slice(), b"0 -42 1234567890123");
    }
}
