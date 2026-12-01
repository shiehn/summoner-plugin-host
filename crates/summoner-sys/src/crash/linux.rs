//! Linux: the alternate signal stack the fatal-signal handler runs on.
//!
//! Rust's std gives a thread an alternate stack of `max(SIGSTKSZ, AT_MINSIGSTKSZ)`, 8 KiB on x86-64. Each kernel
//! signal frame carries the CPU's extended register state (XSAVE), several KiB on a CPU with AVX-512, and a fault
//! inside the handler pushes a second frame on the same stack. On such a CPU 8 KiB does not hold the handler and two
//! frames, so the kernel would end the process without the documented death by the second signal. [`ensure`] gives
//! the thread that arms the handler a larger stack.

/// The handler's alternate stack: its frame plus two kernel signal frames at any XSAVE size, with room to spare.
pub(super) const ALT_STACK_BYTES: usize = 64 * 1024;

/// Gives the calling thread an alternate signal stack of [`ALT_STACK_BYTES`], above a guard page, unless it already
/// has one at least that large (so arming again, or on a thread that already has one, maps nothing). The region is
/// never unmapped: it lives as long as the thread may take a signal. Best effort: if the mapping or the switch is
/// refused, the thread keeps the stack it had, as before.
///
/// The mutation `--cfg mutant_crash_std_alt_stack` (never in a normal build) keeps std's stack:
/// `arming_gives_this_thread_the_handlers_alternate_stack` must fail.
pub(super) fn ensure() {
    if cfg!(mutant_crash_std_alt_stack) {
        return;
    }
    // SAFETY: an all-zero stack_t is plain data, filled in by the query.
    let mut current: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: a query only (null new stack); `current` is a live out-parameter.
    let queried = unsafe { libc::sigaltstack(std::ptr::null(), &mut current) } == 0;
    if queried && current.ss_flags & libc::SS_DISABLE == 0 && current.ss_size >= ALT_STACK_BYTES {
        return;
    }
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = usize::try_from(page).unwrap_or(4096);
    let len = ALT_STACK_BYTES + page;
    // SAFETY: a fresh private anonymous mapping: no address hint, no file.
    let base = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return;
    }
    // SAFETY: the lowest page of the mapping made above, which nothing else uses: an overflow of the stack faults on
    // it instead of writing below the mapping.
    let guarded = unsafe { libc::mprotect(base, page, libc::PROT_NONE) } == 0;
    let stack = libc::stack_t {
        // SAFETY: `page < len`: the result stays inside the mapping.
        ss_sp: unsafe { base.cast::<u8>().add(page) }.cast(),
        ss_flags: 0,
        ss_size: ALT_STACK_BYTES,
    };
    // SAFETY: `stack` describes the writable part of the mapping above, which is never unmapped once installed; the
    // previous stack is not needed (null old-stack pointer).
    if !guarded || unsafe { libc::sigaltstack(&stack, std::ptr::null_mut()) } != 0 {
        // SAFETY: the mapping made above, not installed, so nothing refers to it.
        unsafe { libc::munmap(base, len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After the handler is armed, the arming thread's alternate stack is at least [`ALT_STACK_BYTES`]; arming again
    /// keeps it. `--cfg mutant_crash_std_alt_stack` (std's 8 KiB stack kept) must fail this.
    #[test]
    fn arming_gives_this_thread_the_handlers_alternate_stack() {
        super::super::install_to_stderr();
        let size = || {
            // SAFETY: an all-zero stack_t is plain data, filled in by the query.
            let mut st: libc::stack_t = unsafe { std::mem::zeroed() };
            // SAFETY: a query only; `st` is a live out-parameter.
            assert_eq!(unsafe { libc::sigaltstack(std::ptr::null(), &mut st) }, 0);
            assert_eq!(
                st.ss_flags & libc::SS_DISABLE,
                0,
                "an alternate stack is set"
            );
            (st.ss_sp as usize, st.ss_size)
        };
        let first = size();
        assert!(
            first.1 >= ALT_STACK_BYTES,
            "alternate stack of {} bytes",
            first.1
        );
        super::super::install_to_stderr();
        assert_eq!(size(), first, "arming again keeps the same stack");
    }
}
