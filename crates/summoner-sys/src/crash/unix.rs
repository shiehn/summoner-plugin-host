//! unix: the fatal-signal handler (moved unchanged from crash.rs; the record's format and the breadcrumb are the
//! facade's).
use super::*;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod alt_stack;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod alt_stack;

use std::cell::UnsafeCell;

/// Tests and the lab only ([`lab_nested_fault`]): the handler raises SIGBUS after its header (a fault inside the
/// handler).
#[cfg(any(test, feature = "lab-deaths"))]
static FAULT_IN_HANDLER: AtomicBool = AtomicBool::new(false);
/// Tests only: dying is `_exit(100 + signal)`, so the test sees the signal and macOS writes no crash report.
#[cfg(test)]
static EXIT_INSTEAD: AtomicBool = AtomicBool::new(false);

const SIGNALS: [libc::c_int; 5] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGABRT,
    libc::SIGFPE,
    libc::SIGILL,
];

/// The handler's working memory: its formatted lines and its backtrace frames. It lives in a static, not on the
/// handler's stack, because the handler runs on the thread's alternate signal stack, which can be small (8 KiB on
/// some systems), and a nested fatal signal pushes its own frame onto that same stack.
struct Scratch {
    path: Line<640>,
    head: Line<160>,
    diag: Line<320>,
    crumb: Line<288>,
    notice: Line<800>,
    frames: [*mut libc::c_void; 64],
}

/// [`Scratch`] behind the handler's one admitted run.
struct HandlerScratch(UnsafeCell<Scratch>);

// SAFETY: the cell is only reached through `handler` after `IN_HANDLER` flipped from false to true, which happens
// once per process; every later entry (a nested fatal signal, or another thread's) leaves through `die_of` before
// touching it. So at most one execution context ever holds the reference.
unsafe impl Sync for HandlerScratch {}

static SCRATCH: HandlerScratch = HandlerScratch(UnsafeCell::new(Scratch {
    path: Line::new(),
    head: Line::new(),
    diag: Line::new(),
    crumb: Line::new(),
    notice: Line::new(),
    frames: [std::ptr::null_mut(); 64],
}));

fn write_all(fd: libc::c_int, s: &[u8]) {
    let mut off = 0;
    while off < s.len() {
        // SAFETY: the pointer and length name the live, initialised tail of `s`; write(2) only reads it.
        let n = unsafe { libc::write(fd, s[off..].as_ptr().cast(), s.len() - off) };
        if n <= 0 {
            return;
        }
        off += n as usize;
    }
}

fn signal_name(sig: libc::c_int) -> &'static [u8] {
    match sig {
        libc::SIGSEGV => b"SIGSEGV",
        libc::SIGBUS => b"SIGBUS",
        libc::SIGABRT => b"SIGABRT",
        libc::SIGFPE => b"SIGFPE",
        libc::SIGILL => b"SIGILL",
        _ => b"UNKNOWN",
    }
}

/// The way out: the default action for `sig`, then `sig` again. Raised from inside its own handler, `sig` is blocked
/// (no `SA_NODEFER`), so it is delivered as the handler returns, and the process dies of it.
fn die_of(sig: libc::c_int) {
    #[cfg(test)]
    if EXIT_INSTEAD.load(Ordering::Relaxed) {
        // SAFETY: _exit(2) is async-signal-safe and has no memory preconditions; it does not return.
        unsafe { libc::_exit(100 + sig) };
    }
    // SAFETY: restoring the default action and re-raising are the documented way out of a fatal-signal handler; the
    // process dies of `sig` once this handler returns.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

extern "C" fn handler(sig: libc::c_int) {
    if IN_HANDLER.swap(true, Ordering::AcqRel) {
        return die_of(sig); // a fault inside the handler: no second log on a stack we no longer trust
    }
    // SAFETY: IN_HANDLER was false and is now true, so this is the process's one admitted handler run and nothing
    // else reaches SCRATCH (see `HandlerScratch`); the reference lives only until this run dies.
    let Scratch {
        path,
        head,
        diag,
        crumb,
        notice,
        frames,
    } = unsafe { &mut *SCRATCH.0.get() };
    let pid = std::process::id() as i64; // getpid(2): async-signal-safe
    path.clear()
        .atomics(&DIR, &DIR_LEN)
        .bytes(b"/")
        .bytes(CRASH_LOG_STEM.as_bytes())
        .bytes(b"-")
        .num(pid)
        .bytes(b".log\0");
    // A log file refused at install: straight to stderr, nothing opened.
    let mut fd = if NO_FILE.load(Ordering::Acquire) {
        -1
    } else {
        // SAFETY: `path` is NUL-terminated just above (a truncated path loses its NUL only past 640 bytes, which
        // DIR_CAP rules out: 512 + 40, and `install` refuses a longer folder); open(2) reads it as a C string.
        unsafe {
            libc::open(
                path.as_slice().as_ptr().cast(),
                // No link followed at the file name, and not inherited by anything exec'd.
                libc::O_WRONLY
                    | libc::O_CREAT
                    | libc::O_APPEND
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC,
                0o644 as libc::c_uint,
            )
        }
    };
    // The child makes no directory in its HOME (the launcher's or the OS's business); a log that cannot be opened (no
    // $HOME/Library/Logs, say) is never lost: the whole report goes to stderr instead, where the supervisor's capture
    // has it.
    let to_stderr = fd < 0;
    if to_stderr {
        fd = libc::STDERR_FILENO;
    }
    head.clear()
        .bytes(b"\n")
        .bytes(CRASH_BANNER.as_bytes())
        .bytes(b"\nSignal: ")
        .bytes(signal_name(sig))
        .bytes(b" (")
        .num(sig as i64)
        .bytes(b")\nPID: ")
        .num(pid)
        .bytes(b"\nBacktrace:\n");
    write_all(fd, head.as_slice());
    if DIAG_LEN.load(Ordering::Acquire) > 0 {
        // The diagnostic log's file and the last seq it flushed (no ring is formatted here), in the host application's
        // token: `diag <file name> seq <n>`.
        diag.clear()
            .bytes(b"diag ")
            .atomics(&DIAG, &DIAG_LEN)
            .bytes(b" seq ")
            .num(DIAG_SEQ.get().map_or(0, |f| f()) as i64)
            .bytes(b"\n");
        write_all(fd, diag.as_slice());
    }
    #[cfg(any(test, feature = "lab-deaths"))]
    if FAULT_IN_HANDLER.load(Ordering::Relaxed) {
        // SAFETY: raise(2) has no memory preconditions; SIGBUS is not blocked here, so it re-enters the handler.
        unsafe { libc::raise(libc::SIGBUS) };
    }
    // SAFETY: `frames` holds 64 writable pointers; backtrace writes at most that many and returns the count, which
    // backtrace_symbols_fd reads back from the same buffer.
    unsafe {
        let n = libc::backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int);
        libc::backtrace_symbols_fd(frames.as_ptr(), n, fd);
    }
    crumb.clear();
    breadcrumb_line(crumb);
    write_all(fd, crumb.as_slice());
    if fd != libc::STDERR_FILENO {
        // SAFETY: fd was opened above by this handler and is closed once.
        unsafe { libc::close(fd) };
    }
    notice
        .clear()
        .bytes(b"[summoner-host] FATAL ")
        .bytes(signal_name(sig))
        .bytes(if to_stderr {
            b", crash log NOT written (cannot open " as &[u8]
        } else {
            b", crash log: "
        })
        .bytes(&path.as_slice()[..path.n - 1])
        .bytes(if to_stderr {
            b"): the report is above, on stderr\n" as &[u8]
        } else {
            b"\n"
        });
    write_all(libc::STDERR_FILENO, notice.as_slice());
    if !to_stderr {
        write_all(libc::STDERR_FILENO, crumb.as_slice()); // (already on stderr when the report is)
    }
    die_of(sig);
}

/// The handler's calls that may initialise lazily (allocate) on first use, made once here, outside any signal
/// context: `backtrace`, `backtrace_symbols_fd` (into /dev/null) and `getpid`.
fn prime() {
    let _ = std::process::id();
    let mut frames = [std::ptr::null_mut::<libc::c_void>(); 8];
    // SAFETY: the path is a NUL-terminated literal; `frames` holds 8 writable pointers and backtrace writes at most
    // that many; backtrace_symbols_fd reads back the count it returned; the descriptor is opened here and closed once.
    unsafe {
        let n = libc::backtrace(frames.as_mut_ptr(), frames.len() as libc::c_int);
        let fd = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        if fd >= 0 {
            libc::backtrace_symbols_fd(frames.as_ptr(), n, fd);
            libc::close(fd);
        }
    }
}

pub(super) fn arm_this_thread() -> usize {
    if cfg!(mutant_crash_thread_unarmed) {
        return alt_stack::current_bytes();
    }
    alt_stack::ensure()
}

#[cfg(feature = "lab-deaths")]
pub(super) fn lab_nested_fault() -> ! {
    FAULT_IN_HANDLER.store(true, Ordering::Relaxed);
    raise_segv()
}

pub(super) fn arm() {
    prime();
    let _ = alt_stack::ensure_for_process();
    for sig in SIGNALS {
        // SAFETY: an all-zero sigaction is a valid starting value (no flags, empty mask) that is filled in before use;
        // `handler` is an `extern "C" fn(c_int)`, the shape sa_sigaction takes without SA_SIGINFO.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handler as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_ONSTACK;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

/// The existing crash-log file at install, if any, is a plain regular file with one link (as the host application's
/// crash-log install requires); anything else refuses the install.
pub(super) fn plain_or_absent(file: &Path) -> Result<(), String> {
    if let Ok(m) = std::fs::symlink_metadata(file) {
        use std::os::unix::fs::MetadataExt;
        if !m.file_type().is_file() || m.nlink() != 1 {
            return Err(format!(
                "{} exists and is not a plain regular file",
                file.display()
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "lab-deaths")]
pub(super) fn kill_self() -> ! {
    // SAFETY: kill(2) on our own pid with SIGKILL has no memory preconditions; the process ends at once.
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
    }
    loop {
        std::hint::spin_loop();
    }
}

/// No record yet on unix (today's behaviour: an abort's SIGABRT is the signal handler's).
pub(super) fn record_fatal(_reason: Fatal, _message: &[u8]) {}

/// `f` alone (today's behaviour).
pub(super) fn fatal_on_escape<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// A SIGSEGV on the calling thread, as a bad pointer inside a plugin gives.
pub(super) fn raise_segv() -> ! {
    // SAFETY: raise(2) has no memory preconditions; with the handler installed it logs and re-raises, without it the
    // default action ends the process. Either way control does not return here.
    unsafe {
        libc::raise(libc::SIGSEGV);
    }
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `install` refuses this process's log file when it already exists as a symlink or a multi-link file (as a host
    /// application's own crash-log install does), and a folder longer than the handler's buffer; a plain
    /// existing log, or none, is accepted.
    #[test]
    fn install_refuses_a_planted_log_file_and_a_too_long_folder() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target.noindex/tmp")
            .join(format!("crash-n1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let name = dir.join(crash_log_name(std::process::id()));
        assert!(install(&dir).is_ok(), "no file yet");
        std::fs::write(&name, b"old").unwrap();
        assert!(install(&dir).is_ok(), "a plain existing log is appended to");
        std::fs::remove_file(&name).unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), &name).unwrap();
        assert!(install(&dir).is_err(), "a symlink at the name");
        std::fs::remove_file(&name).unwrap();
        std::fs::write(dir.join("other"), b"x").unwrap();
        std::fs::hard_link(dir.join("other"), &name).unwrap();
        assert!(install(&dir).is_err(), "a hard link at the name");
        let long = Path::new("/").join("d".repeat(600));
        assert!(
            install(&long).is_err(),
            "longer than DIR_CAP: refused, never truncated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fault inside the handler (SIGBUS while it logs a SIGSEGV) dies of the second signal with one log, instead of
    /// re-entering. Run in a forked child of this test (waited for by its pid), which exits 100 + signal.
    #[test]
    fn a_fault_inside_the_handler_dies_at_once_with_one_log() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp")
            .join(format!("crash-reentry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: fork(2) in a test process; the child only stores atomics, installs the handler and raises, then
        // leaves by _exit (from die_of), never returning into the test harness.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            EXIT_INSTEAD.store(true, Ordering::Relaxed);
            FAULT_IN_HANDLER.store(true, Ordering::Relaxed);
            install(&dir).expect("install");
            // SAFETY: as raise_segv; with EXIT_INSTEAD the handler leaves by _exit.
            unsafe {
                libc::raise(libc::SIGSEGV);
                libc::_exit(0);
            }
        }
        let mut st = 0;
        // SAFETY: pid is this process's child; st is a live out-parameter.
        assert_eq!(unsafe { libc::waitpid(pid, &mut st, 0) }, pid);
        let log = std::fs::read_to_string(dir.join(crash_log_name(pid as u32))).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(libc::WIFEXITED(st), "status {st}");
        assert_eq!(
            libc::WEXITSTATUS(st),
            100 + libc::SIGBUS,
            "died of the second signal"
        );
        assert_eq!(log.matches(CRASH_BANNER).count(), 1, "{log}");
        assert!(log.contains("Signal: SIGSEGV (11)"), "{log}");
    }

    /// The nested fault of [`a_fault_inside_the_handler_dies_at_once_with_one_log`], on a thread the test spawns and
    /// arms with [`arm_this_thread`] (as the host arms its chain threads): it too dies of the second signal with one
    /// log. A death-path check: it proves the size of the stack only on a CPU whose signal frames outgrow std's (AMX);
    /// the size itself is `alt_stack::tests`'. Linux only: there a spawned thread's own stack is std's, which one
    /// kernel signal frame can fill.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_fault_inside_the_handler_on_an_armed_spawned_thread_dies_of_the_second_signal() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp")
            .join(format!("crash-reentry-thread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: fork(2) in a test process; the child installs the handler, starts one thread that faults, and leaves
        // by _exit (from die_of), never returning into the test harness.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            EXIT_INSTEAD.store(true, Ordering::Relaxed);
            FAULT_IN_HANDLER.store(true, Ordering::Relaxed);
            install(&dir).expect("install");
            let faulting = std::thread::spawn(|| {
                assert!(arm_this_thread() > 0, "the spawned thread is armed");
                // SAFETY: as raise_segv; with EXIT_INSTEAD the handler leaves the process by _exit.
                unsafe { libc::raise(libc::SIGSEGV) };
            });
            let _ = faulting.join();
            // SAFETY: _exit(2) has no memory preconditions; reached only if the handler did not end the process.
            unsafe { libc::_exit(0) };
        }
        let mut st = 0;
        // SAFETY: pid is this process's child; st is a live out-parameter.
        assert_eq!(unsafe { libc::waitpid(pid, &mut st, 0) }, pid);
        let log = std::fs::read_to_string(dir.join(crash_log_name(pid as u32))).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(libc::WIFEXITED(st), "status {st}");
        assert_eq!(
            libc::WEXITSTATUS(st),
            100 + libc::SIGBUS,
            "died of the second signal"
        );
        assert_eq!(log.matches(CRASH_BANNER).count(), 1, "{log}");
        assert!(log.contains("Signal: SIGSEGV (11)"), "{log}");
    }
}
