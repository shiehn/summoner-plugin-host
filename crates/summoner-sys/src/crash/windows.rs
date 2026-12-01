//! Windows: the fatal-fault handler is an unhandled-exception filter. It writes the same record as unix's handler
//! (the facade's format: banner, `Signal: <name> (<code>)`, `PID:`, `Backtrace:`, the breadcrumb), with the
//! exception's name and code in place of the signal's.
//!
//! The filter's rule (as the unix handler's async-signal-safety): no heap, no lock, no loader call. It formats into
//! fixed stack buffers, creates the log file with one system call relative to the crash folder's handle (opened at
//! install), writes through handles held since install, and captures the backtrace with `RtlCaptureStackBackTrace`
//! (raw frame addresses: symbol names would need the debug-help library, which allocates and loads). It returns
//! `EXCEPTION_CONTINUE_SEARCH`, so the process still dies of the exception (its exit code is the exception code, which
//! the supervisor reads) and a debugger or Windows Error Reporting still sees it; it never masks one.
//!
//! **Stack overflow:** install gives the calling thread a stack guarantee (`SetThreadStackGuarantee`), so the filter
//! has stack to run on after an overflow; every thread Rust's std creates has its own. A thread a plugin creates
//! itself has none: an overflow there may end the process without a record (unix's alternate-stack limit, the same).
//!
//! **Not caught:** `__fastfail` (Rust's `process::abort`, the C runtime's failure paths) ends the process without
//! running any filter, with exit code `0xC0000409` (`STATUS_STACK_BUFFER_OVERRUN`). This program's own aborts write
//! the record first ([`record_fatal`]); a plugin's `__fastfail` has no record, only that exit code.
//!
//! **Panics** (the program builds with `panic = unwind`): [`arm`] installs a panic hook that only STORES the panic's
//! location and message in a fixed buffer, then runs the hook installed before it (std's, which prints to stderr).
//! It writes no record: a panic may still be caught (a plugin call's guard catches it), and a caught panic is no
//! crash. A record that follows (the filter's, [`record_fatal`]'s) carries the last one as a `panic:` line; a panic
//! that escapes `main` or a thread's entry is recorded by [`fatal_on_escape`].

use super::*;
use std::ffi::c_void;
use std::sync::atomic::AtomicPtr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING, WriteFile,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, RaiseException, RtlCaptureStackBackTrace,
    SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::Threading::SetThreadStackGuarantee;

/// The crash folder, opened at install (the filter creates the log file relative to it).
static DIR_HANDLE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// This process's standard error, as of install.
static STDERR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The stack the filter needs after an overflow (its buffers are a few KiB).
const STACK_GUARANTEE: u32 = 64 * 1024;

const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;

/// The last panic's `<file>:<line>: <message>`, as the hook stored it (a torn read can garble the line, never memory).
const PANIC_CAP: usize = 384;
static PANIC: [AtomicU8; PANIC_CAP] = [const { AtomicU8::new(0) }; PANIC_CAP];
static PANIC_LEN: AtomicUsize = AtomicUsize::new(0);
static PANIC_SET: AtomicBool = AtomicBool::new(false);
/// [`record_fatal`]'s message, truncated to this.
const MESSAGE_CAP: usize = 256;

/// The hook's work: the panic's location and message into the fixed buffer, nothing else.
fn store_panic(info: &std::panic::PanicHookInfo<'_>) {
    let mut l = Line::<PANIC_CAP>::new();
    if let Some(at) = info.location() {
        l.bytes(at.file().as_bytes())
            .bytes(b":")
            .num(i64::from(at.line()))
            .bytes(b": ");
    }
    l.bytes(
        info.payload_as_str()
            .unwrap_or("(a panic payload that is not a string)")
            .as_bytes(),
    );
    PANIC_SET.store(false, Ordering::Release);
    store(&PANIC, &PANIC_LEN, l.as_slice());
    PANIC_SET.store(true, Ordering::Release);
}

/// Installs the store-only hook once, ahead of the hook installed before it, which still runs after it.
fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The mutation check (never in a normal build): the hook writes a record instead of storing.
            // `a_caught_panic_writes_no_record` must fail.
            if cfg!(mutant_panic_hook_records) {
                record_fatal(Fatal::Panic, b"");
            } else {
                store_panic(info);
            }
            previous(info);
        }));
    });
}

pub(super) fn record_fatal(reason: Fatal, message: &[u8]) {
    if IN_HANDLER.load(Ordering::Acquire) {
        return; // the filter is writing a record: one at a time
    }
    write_record(reason.name(), reason.code(), message);
}

pub(super) fn fatal_on_escape<R>(f: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(payload) => {
            record_fatal(Fatal::Panic, b"a panic escaped the entry");
            std::panic::resume_unwind(payload)
        }
    }
}

fn write_all(h: HANDLE, s: &[u8]) {
    let mut off = 0;
    while off < s.len() {
        let mut n = 0u32;
        // SAFETY: a handle held since install (or the one just created); the pointer and length name the live,
        // initialised tail of `s`; WriteFile only reads it.
        let ok = unsafe {
            WriteFile(
                h,
                s[off..].as_ptr(),
                (s.len() - off) as u32,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || n == 0 {
            return;
        }
        off += n as usize;
    }
}

/// An exception's name, for the record's `Signal:` line.
fn exception_name(code: u32) -> &'static [u8] {
    match code {
        0xC000_0005 => b"EXCEPTION_ACCESS_VIOLATION",
        0xC000_00FD => b"EXCEPTION_STACK_OVERFLOW",
        0xC000_001D => b"EXCEPTION_ILLEGAL_INSTRUCTION",
        0xC000_0094 => b"EXCEPTION_INT_DIVIDE_BY_ZERO",
        0xC000_0096 => b"EXCEPTION_PRIV_INSTRUCTION",
        0xC000_0006 => b"EXCEPTION_IN_PAGE_ERROR",
        0xC000_008C => b"EXCEPTION_ARRAY_BOUNDS_EXCEEDED",
        0xC000_008E => b"EXCEPTION_FLT_DIVIDE_BY_ZERO",
        0xC000_0374 => b"STATUS_HEAP_CORRUPTION",
        0xC000_0409 => b"STATUS_STACK_BUFFER_OVERRUN",
        0x8000_0003 => b"EXCEPTION_BREAKPOINT",
        _ => b"EXCEPTION",
    }
}

/// `0x` and the value's 16 hex digits.
fn hex<const N: usize>(l: &mut Line<N>, v: u64) {
    let mut d = [0u8; 18];
    d[0] = b'0';
    d[1] = b'x';
    for i in 0..16 {
        let nib = ((v >> (60 - 4 * i)) & 0xf) as u8;
        d[2 + i] = if nib < 10 {
            b'0' + nib
        } else {
            b'a' + nib - 10
        };
    }
    l.bytes(&d);
}

/// The log file's name in UTF-16, NUL-terminated (`summoner-host-crash-<pid>.log`, ASCII), in a fixed buffer.
fn log_name_wide(pid: i64, out: &mut [u16; 96]) -> usize {
    let mut name = Line::<80>::new();
    name.bytes(CRASH_LOG_STEM.as_bytes())
        .bytes(b"-")
        .num(pid)
        .bytes(b".log");
    let n = name.n.min(out.len() - 1);
    for (o, b) in out.iter_mut().zip(&name.b[..n]) {
        *o = u16::from(*b);
    }
    out[n] = 0;
    n
}

/// The log file, created (or appended to) relative to the crash folder's handle: one `NtCreateFile` call, no link
/// followed at the name. Null when there is no folder or the call fails.
fn create_log(pid: i64) -> HANDLE {
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_NON_DIRECTORY_FILE, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
    };
    use windows_sys::Win32::Foundation::{OBJ_CASE_INSENSITIVE, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    let dir = DIR_HANDLE.load(Ordering::Acquire);
    if dir.is_null() {
        return std::ptr::null_mut();
    }
    let mut w = [0u16; 96];
    let n = log_name_wide(pid, &mut w);
    let us = UNICODE_STRING {
        Length: (n * 2) as u16,
        MaximumLength: (n * 2) as u16,
        Buffer: w.as_mut_ptr(),
    };
    let oa = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir,
        ObjectName: &us,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut h: HANDLE = std::ptr::null_mut();
    // SAFETY: an all-zero IO_STATUS_BLOCK is a valid out-parameter.
    let mut iosb: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: live structures on this stack frame; the folder handle is held since install; `h` receives the file.
    let st = unsafe {
        NtCreateFile(
            &mut h,
            FILE_APPEND_DATA | SYNCHRONIZE,
            &oa,
            &mut iosb,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ,
            FILE_OPEN_IF,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            std::ptr::null(),
            0,
        )
    };
    if st < 0 { std::ptr::null_mut() } else { h }
}

/// The record: the banner, `Signal: <name> (<code>)`, `PID:`, `Backtrace:` and its frames, the last panic's
/// `panic:` line, `message:` (when not empty), the breadcrumb; into this process's log in the crash folder, or stderr;
/// then the FATAL line (and the breadcrumb) on stderr. The filter's rule: no heap, no lock, no loader call.
fn write_record(name: &[u8], code: i64, message: &[u8]) {
    let pid = std::process::id() as i64;
    let stderr = STDERR.load(Ordering::Acquire);
    let file = if NO_FILE.load(Ordering::Acquire) {
        std::ptr::null_mut()
    } else {
        create_log(pid)
    };
    let to_stderr = file.is_null();
    let out = if to_stderr { stderr } else { file };
    let mut path = Line::<640>::new();
    path.atomics(&DIR, &DIR_LEN)
        .bytes(b"\\")
        .bytes(CRASH_LOG_STEM.as_bytes())
        .bytes(b"-")
        .num(pid)
        .bytes(b".log");
    let mut head = Line::<200>::new();
    head.bytes(b"\n")
        .bytes(CRASH_BANNER.as_bytes())
        .bytes(b"\nSignal: ")
        .bytes(name)
        .bytes(b" (")
        .num(code)
        .bytes(b")\nPID: ")
        .num(pid)
        .bytes(b"\nBacktrace:\n");
    write_all(out, head.as_slice());
    if DIAG_LEN.load(Ordering::Acquire) > 0 {
        let mut diag = Line::<320>::new();
        diag.bytes(b"diag ")
            .atomics(&DIAG, &DIAG_LEN)
            .bytes(b" seq ")
            .num(DIAG_SEQ.get().map_or(0, |f| f()) as i64)
            .bytes(b"\n");
        write_all(out, diag.as_slice());
    }
    let mut frames = [std::ptr::null_mut::<c_void>(); 62];
    // SAFETY: `frames` holds 62 writable pointers; the call writes at most that many and returns the count.
    let n = unsafe {
        RtlCaptureStackBackTrace(
            0,
            frames.len() as u32,
            frames.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    for (i, f) in frames.iter().take(n as usize).enumerate() {
        let mut l = Line::<48>::new();
        l.num(i as i64).bytes(b" ");
        hex(&mut l, *f as u64);
        l.bytes(b"\n");
        write_all(out, l.as_slice());
    }
    if PANIC_SET.load(Ordering::Acquire) {
        let mut p = Line::<{ PANIC_CAP + 8 }>::new();
        p.bytes(b"panic: ").atomics(&PANIC, &PANIC_LEN).bytes(b"\n");
        write_all(out, p.as_slice());
    }
    if !message.is_empty() {
        let mut m = Line::<{ MESSAGE_CAP + 10 }>::new();
        m.bytes(b"message: ")
            .bytes(&message[..message.len().min(MESSAGE_CAP)])
            .bytes(b"\n");
        write_all(out, m.as_slice());
    }
    let mut crumb = Line::<288>::new();
    breadcrumb_line(&mut crumb);
    write_all(out, crumb.as_slice());
    if !to_stderr {
        // SAFETY: the file created above by this filter, closed once.
        unsafe { CloseHandle(file) };
    }
    let mut notice = Line::<800>::new();
    notice
        .bytes(b"[summoner-host] FATAL ")
        .bytes(name)
        .bytes(if to_stderr {
            b", crash log NOT written (cannot open " as &[u8]
        } else {
            b", crash log: "
        })
        .bytes(path.as_slice())
        .bytes(if to_stderr {
            b"): the report is above, on stderr\n" as &[u8]
        } else {
            b"\n"
        });
    write_all(stderr, notice.as_slice());
    if !to_stderr {
        write_all(stderr, crumb.as_slice());
    }
}

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if IN_HANDLER.swap(true, Ordering::AcqRel) {
        return EXCEPTION_CONTINUE_SEARCH; // a fault inside the filter: no second record
    }
    // SAFETY: the system passes a live EXCEPTION_POINTERS for the exception being dispatched.
    let code = unsafe {
        if info.is_null() || (*info).ExceptionRecord.is_null() {
            0
        } else {
            (*(*info).ExceptionRecord).ExceptionCode as u32
        }
    };
    write_record(exception_name(code), i64::from(code), b"");
    // The filter installed before ours (another component's), if any, runs next and decides: ours never masks it. The
    // mutation check (never in a normal build): it is not called. `a_previous_filter_still_runs_after_ours` must fail.
    let prev = PREVIOUS.load(Ordering::Acquire);
    if !prev.is_null() && !cfg!(mutant_crash_filter_no_chain) {
        // SAFETY: `prev` is the filter SetUnhandledExceptionFilter returned at install, a function of the filter's
        // shape that stays loaded for the process's life (a filter's module is never unloaded under it).
        let prev: unsafe extern "system" fn(*const EXCEPTION_POINTERS) -> i32 =
            unsafe { std::mem::transmute(prev) };
        // SAFETY: the same exception pointers the system passed this filter.
        return unsafe { prev(info) };
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// The unhandled-exception filter that was installed before ours (null: none).
static PREVIOUS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// The existing crash-log file at install, if any, is a plain regular file with one link; anything else refuses
/// the install (a symbolic link or junction at the name, a hard link to another file).
pub(super) fn plain_or_absent(file: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        GetFileInformationByHandle,
    };
    let refused = || format!("{} exists and is not a plain regular file", file.display());
    let f = match std::fs::OpenOptions::new()
        .access_mode(0x80) // FILE_READ_ATTRIBUTES
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(file)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(refused()),
    };
    // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is a valid out-parameter.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and a live out-parameter.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut info) } == 0 {
        return Err(refused());
    }
    const DIRECTORY: u32 = 0x10;
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | DIRECTORY) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(refused());
    }
    Ok(())
}

/// The calling thread's stack guarantee raised to [`STACK_GUARANTEE`] (std's own threads have a smaller one); returns
/// the guarantee in force afterwards, in bytes.
pub(super) fn arm_this_thread() -> usize {
    let current = || {
        let mut now = 0u32;
        // SAFETY: a live in/out parameter; with 0 in, the call only reports the calling thread's guarantee.
        unsafe { SetThreadStackGuarantee(&mut now) };
        now as usize
    };
    if cfg!(mutant_crash_thread_unarmed) || current() >= STACK_GUARANTEE as usize {
        return current();
    }
    let mut guarantee = STACK_GUARANTEE;
    // SAFETY: a live in/out parameter; the guarantee applies to the calling thread.
    unsafe { SetThreadStackGuarantee(&mut guarantee) };
    current()
}

/// Install the filter: hold the crash folder and standard error, give this thread a stack guarantee, make the
/// backtrace call once (it may initialise lazily), then set the filter. Called once, at start.
pub(super) fn arm() {
    // SAFETY: GetStdHandle has no preconditions.
    STDERR.store(unsafe { GetStdHandle(STD_ERROR_HANDLE) }, Ordering::Release);
    if !NO_FILE.load(Ordering::Acquire) {
        let mut w: Vec<u16> = Vec::with_capacity(DIR_CAP + 1);
        let l = DIR_LEN.load(Ordering::Acquire).min(DIR_CAP);
        let dir: Vec<u8> = DIR[..l].iter().map(|b| b.load(Ordering::Relaxed)).collect();
        match std::str::from_utf8(&dir) {
            Ok(s) => w.extend(s.encode_utf16()),
            Err(_) => NO_FILE.store(true, Ordering::Release),
        }
        w.push(0);
        if !NO_FILE.load(Ordering::Acquire) {
            const FILE_ADD_FILE: u32 = 0x2;
            const FILE_TRAVERSE: u32 = 0x20;
            const SYNCHRONIZE: u32 = 0x0010_0000;
            // SAFETY: a NUL-terminated folder name; the handle is kept for the process's life (the filter uses it).
            let h = unsafe {
                CreateFileW(
                    w.as_ptr(),
                    FILE_ADD_FILE | FILE_TRAVERSE | SYNCHRONIZE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                NO_FILE.store(true, Ordering::Release); // a missing folder: the report goes to stderr
            } else {
                DIR_HANDLE.store(h, Ordering::Release);
            }
        }
    }
    let mut guarantee = STACK_GUARANTEE;
    // SAFETY: a live in/out parameter; the guarantee applies to the calling thread.
    unsafe { SetThreadStackGuarantee(&mut guarantee) };
    let mut frames = [std::ptr::null_mut::<c_void>(); 8];
    // SAFETY: `frames` holds 8 writable pointers.
    unsafe {
        RtlCaptureStackBackTrace(
            0,
            frames.len() as u32,
            frames.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    let _ = std::process::id();
    install_panic_hook();
    // SAFETY: `filter` is an `unsafe extern "system" fn(*const EXCEPTION_POINTERS) -> i32`, the filter's shape.
    let prev = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    if let Some(prev) = prev {
        PREVIOUS.store(prev as *mut c_void, Ordering::Release);
    }
}

/// The lab's quiet death: the process ends at once, with no record (the supervisor maps it to a death).
#[cfg(feature = "lab-deaths")]
pub(super) fn kill_self() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: our own process's pseudo handle; the process ends at once.
    unsafe { TerminateProcess(GetCurrentProcess(), 9) };
    loop {
        std::hint::spin_loop();
    }
}

/// An access violation on the calling thread, as a bad pointer inside a plugin gives.
pub(super) fn raise_segv() -> ! {
    // SAFETY: RaiseException has no memory preconditions (no arguments); with the filter installed it logs and the
    // process dies of it, without one the default handling ends the process. Control does not return.
    unsafe {
        RaiseException(
            STATUS_ACCESS_VIOLATION,
            1, /* EXCEPTION_NONCONTINUABLE */
            0,
            std::ptr::null(),
        )
    };
    record_fatal(Fatal::Abort, b"the access violation returned");
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spawned thread that arms gets a stack guarantee of at least [`STACK_GUARANTEE`], and arming again returns the
    /// same. `--cfg mutant_crash_thread_unarmed` must fail this.
    #[test]
    fn a_spawned_thread_that_arms_gets_the_stack_guarantee() {
        let (first, again) = std::thread::spawn(|| (arm_this_thread(), arm_this_thread()))
            .join()
            .unwrap();
        assert!(
            first >= STACK_GUARANTEE as usize,
            "{first} bytes guaranteed, {STACK_GUARANTEE} wanted"
        );
        assert_eq!(again, first, "arming again changes nothing");
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("summoner-crash-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Runs this test binary's `name` test as a child with `SUMMONER_CRASH_CHILD` = `dir`; its output and exit code.
    fn child(name: &str, dir: &Path) -> (String, String, i32) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env("SUMMONER_CRASH_CHILD", dir)
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            out.status.code().unwrap_or(-1),
        )
    }

    /// The lines of a record, as the app and the tests read them (unix's record has the same lines).
    fn assert_record(log: &str, name: &str, code: u32) {
        let lines: Vec<&str> = log.lines().collect();
        let at = lines
            .iter()
            .position(|l| *l == CRASH_BANNER)
            .expect("the banner");
        assert_eq!(lines[at + 1], format!("Signal: {name} ({code})"), "{log}");
        assert_eq!(
            lines[at + 2].split_once(": ").map(|x| x.0),
            Some("PID"),
            "{log}"
        );
        assert_eq!(lines[at + 3], "Backtrace:", "{log}");
        assert!(lines.len() > at + 4, "frames: {log}");
    }

    /// A crash (an access violation) writes the record (banner, signal line, PID, backtrace, breadcrumb) into the
    /// crash folder's log, names it on stderr, and the process still dies of the exception (its exit code is the
    /// exception's).
    #[test]
    fn a_crash_writes_the_record_and_still_dies_of_the_exception() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            set_breadcrumb("setState", "segv");
            raise_segv();
        }
        let dir = scratch("av");
        let (_out, err, code) = child(
            "crash::windows::tests::a_crash_writes_the_record_and_still_dies_of_the_exception",
            &dir,
        );
        assert_eq!(
            code as u32, STATUS_ACCESS_VIOLATION,
            "the process dies of the exception: {err}"
        );
        let log = std::fs::read_to_string(dir.join(crash_log_name_any(&dir))).unwrap();
        assert_record(&log, "EXCEPTION_ACCESS_VIOLATION", STATUS_ACCESS_VIOLATION);
        assert!(log.contains("plugin-op: setState segv"), "{log}");
        assert!(
            err.contains("[summoner-host] FATAL EXCEPTION_ACCESS_VIOLATION, crash log: "),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic that escapes the entry ([`fatal_on_escape`]) writes a record with its message and still ends the run as
    /// before: std's hook still printed it (the store-only hook chains), and the unwind goes on (exit code 101).
    #[test]
    fn an_uncaught_panic_writes_a_record_with_its_message() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            crate::crash::fatal_on_escape(|| panic!("boom-uncaught"));
        }
        let dir = scratch("panic");
        let (_out, err, code) = child(
            "crash::windows::tests::an_uncaught_panic_writes_a_record_with_its_message",
            &dir,
        );
        assert_eq!(code, 101, "the unwind went on: {err}");
        assert!(err.contains("boom-uncaught"), "std's hook still ran: {err}");
        let log = std::fs::read_to_string(dir.join(crash_log_name_any(&dir))).unwrap();
        assert_record(&log, "panic", 101);
        assert!(
            log.lines()
                .any(|l| l.starts_with("panic: ") && l.ends_with(": boom-uncaught")),
            "{log}"
        );
        assert!(log.contains("message: a panic escaped the entry"), "{log}");
        assert!(
            err.contains("[summoner-host] FATAL panic, crash log: "),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A caught panic is no crash: no record (the hook only stores), std's hook still printed it, and the process
    /// ends normally. `--cfg mutant_panic_hook_records` must fail this.
    #[test]
    fn a_caught_panic_writes_no_record() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            let caught = std::panic::catch_unwind(|| panic!("boom-caught"));
            assert!(caught.is_err());
            return;
        }
        let dir = scratch("caught");
        let (_out, err, code) = child(
            "crash::windows::tests::a_caught_panic_writes_no_record",
            &dir,
        );
        assert_eq!(code, 0, "{err}");
        assert!(err.contains("boom-caught"), "std's hook still ran: {err}");
        let logs = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(logs, 0, "no record for a caught panic: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An abort by this program's own hand ([`crate::crash::lab_abort`]) writes its record first, then dies by
    /// `__fastfail` (0xC0000409), which runs no filter.
    #[cfg(feature = "lab-deaths")]
    #[test]
    fn our_own_abort_writes_a_record_first() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            crate::crash::lab_abort();
        }
        let dir = scratch("abort");
        let (_out, err, code) = child(
            "crash::windows::tests::our_own_abort_writes_a_record_first",
            &dir,
        );
        assert_eq!(code as u32, 0xC000_0409, "__fastfail: {err}");
        let log = std::fs::read_to_string(dir.join(crash_log_name_any(&dir))).unwrap();
        assert_record(&log, "abort", 0);
        assert!(log.contains("message: lab death: abort"), "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crash after a caught panic names that panic in its record (the stored line).
    #[test]
    fn a_crash_record_names_the_last_panic() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            let _ = std::panic::catch_unwind(|| panic!("boom-before"));
            raise_segv();
        }
        let dir = scratch("lastpanic");
        let (_out, err, code) = child(
            "crash::windows::tests::a_crash_record_names_the_last_panic",
            &dir,
        );
        assert_eq!(code as u32, STATUS_ACCESS_VIOLATION, "{err}");
        let log = std::fs::read_to_string(dir.join(crash_log_name_any(&dir))).unwrap();
        assert_record(&log, "EXCEPTION_ACCESS_VIOLATION", STATUS_ACCESS_VIOLATION);
        assert!(
            log.lines()
                .any(|l| l.starts_with("panic: ") && l.ends_with(": boom-before")),
            "{log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A filter installed before ours still runs after ours has written its record (ours chains to it, never masking
    /// a debugger's or another component's). `--cfg mutant_crash_filter_no_chain` must fail this.
    #[test]
    fn a_previous_filter_still_runs_after_ours() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            unsafe extern "system" fn earlier(_info: *const EXCEPTION_POINTERS) -> i32 {
                let h = STDERR.load(Ordering::Acquire);
                write_all(h, b"EARLIER-FILTER-RAN\n");
                EXCEPTION_CONTINUE_SEARCH
            }
            // SAFETY: `earlier` has the filter's shape; it stays loaded (this binary) for the process's life.
            unsafe { SetUnhandledExceptionFilter(Some(earlier)) };
            install(Path::new(&dir)).unwrap();
            raise_segv();
        }
        let dir = scratch("chain");
        let (_out, err, code) = child(
            "crash::windows::tests::a_previous_filter_still_runs_after_ours",
            &dir,
        );
        assert_eq!(code as u32, STATUS_ACCESS_VIOLATION, "{err}");
        assert!(
            err.contains("[summoner-host] FATAL EXCEPTION_ACCESS_VIOLATION"),
            "ours ran: {err}"
        );
        assert!(
            err.contains("EARLIER-FILTER-RAN"),
            "the earlier filter ran after ours: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stack overflow on a thread with the install's stack guarantee is recorded too (the filter has stack to run).
    #[test]
    fn a_stack_overflow_is_recorded() {
        if let Some(dir) = std::env::var_os("SUMMONER_CRASH_CHILD") {
            install(Path::new(&dir)).unwrap();
            #[allow(unconditional_recursion)]
            fn deep(n: u64) -> u64 {
                let a = std::hint::black_box([n; 512]);
                deep(a[3] + 1) + a[0]
            }
            std::hint::black_box(deep(0));
        }
        let dir = scratch("so");
        let (_out, err, code) = child("crash::windows::tests::a_stack_overflow_is_recorded", &dir);
        assert_eq!(
            code as u32, 0xC000_00FD,
            "the process dies of the overflow: {err}"
        );
        let log = std::fs::read_to_string(dir.join(crash_log_name_any(&dir))).unwrap();
        assert_record(&log, "EXCEPTION_STACK_OVERFLOW", 0xC000_00FD);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `install` refuses a planted log file (a symbolic link or a hard link at the name) and a too-long folder; a plain
    /// existing log, or none, is accepted.
    #[test]
    fn install_refuses_a_planted_log_file_and_a_too_long_folder() {
        let dir = scratch("n1");
        let name = dir.join(crash_log_name(std::process::id()));
        assert!(plain_or_absent(&name).is_ok(), "no file yet");
        std::fs::write(&name, b"old").unwrap();
        assert!(plain_or_absent(&name).is_ok(), "a plain existing log");
        std::fs::remove_file(&name).unwrap();
        std::fs::write(dir.join("other"), b"x").unwrap();
        std::fs::hard_link(dir.join("other"), &name).unwrap();
        assert!(plain_or_absent(&name).is_err(), "a hard link at the name");
        std::fs::remove_file(&name).unwrap();
        std::fs::create_dir(&name).unwrap();
        assert!(plain_or_absent(&name).is_err(), "a folder at the name");
        let long = Path::new("C:\\").join("d".repeat(600));
        assert!(
            super::super::install(&long).is_err(),
            "longer than DIR_CAP: refused, never truncated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The one crash log in `dir` (the child's pid names it).
    fn crash_log_name_any(dir: &Path) -> std::path::PathBuf {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(CRASH_LOG_STEM))
            })
            .expect("a crash log in the folder")
    }
}
