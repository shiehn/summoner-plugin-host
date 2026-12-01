//! macOS: the alternate signal stack the fatal-signal handler runs on is std's own. Rust's std gives each thread
//! `SIGSTKSZ` (128 KiB on Apple platforms), room for the handler and a nested fault's second signal frame.

/// The calling thread's alternate signal stack size in bytes (0: none).
pub(super) fn current_bytes() -> usize {
    // SAFETY: an all-zero stack_t is plain data, filled in by the query.
    let mut st: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: a query only (null new stack); `st` is a live out-parameter.
    let ok = unsafe { libc::sigaltstack(std::ptr::null(), &mut st) } == 0;
    if ok && st.ss_flags & libc::SS_DISABLE == 0 {
        st.ss_size
    } else {
        0
    }
}

/// Nothing to map on macOS: std's alternate stack is large enough. Returns the calling thread's stack size.
pub(super) fn ensure() -> usize {
    current_bytes()
}

/// Likewise for the arming thread (`arm`): std's stack is kept.
pub(super) fn ensure_for_process() -> usize {
    current_bytes()
}
