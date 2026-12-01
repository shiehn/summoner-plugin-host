//! Linux: the alternate signal stack the fatal-signal handler runs on.
//!
//! Rust's std gives a thread an alternate stack of `max(SIGSTKSZ, AT_MINSIGSTKSZ)`: 8 KiB on most x86-64 CPUs, and
//! one kernel signal frame's worth (`AT_MINSIGSTKSZ`) on a CPU whose extended register state is larger. Each kernel
//! signal frame carries that state (XSAVE): about 3.4 KiB with AVX-512, about 12 KiB with AMX tiles. A fault inside
//! the handler pushes a second frame on the same stack, so two frames and the handler outgrow std's stack on an AMX
//! CPU, and the kernel would end the process without the documented death by the second signal. [`ensure`] gives the
//! thread that arms the handler a stack sized for two frames; other threads keep std's.

/// The least the handler's alternate stack holds.
const FLOOR_BYTES: usize = 64 * 1024;
/// Room for the handler's own frame above the two signal frames.
const HANDLER_BYTES: usize = 16 * 1024;

/// The handler's alternate stack, in bytes: two kernel signal frames at this CPU's `AT_MINSIGSTKSZ` plus the handler,
/// at least [`FLOOR_BYTES`], rounded up to whole pages.
pub(super) fn alt_stack_bytes(page: usize) -> usize {
    // SAFETY: getauxval has no preconditions; 0 means the kernel does not report the value.
    let frame = unsafe { libc::getauxval(libc::AT_MINSIGSTKSZ) } as usize;
    let wanted = FLOOR_BYTES.max(2 * frame + HANDLER_BYTES);
    wanted.div_ceil(page) * page
}

fn page_bytes() -> usize {
    // SAFETY: sysconf has no preconditions.
    usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096)
}

/// Gives the calling thread an alternate signal stack of [`alt_stack_bytes`], above a guard page, unless it already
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
    let page = page_bytes();
    let bytes = alt_stack_bytes(page);
    // SAFETY: an all-zero stack_t is plain data, filled in by the query.
    let mut current: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: a query only (null new stack); `current` is a live out-parameter.
    let queried = unsafe { libc::sigaltstack(std::ptr::null(), &mut current) } == 0;
    if queried && current.ss_flags & libc::SS_DISABLE == 0 && current.ss_size >= bytes {
        return;
    }
    let len = bytes + page;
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
        ss_size: bytes,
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

    /// After the handler is armed, the arming thread's alternate stack holds two of this CPU's signal frames and the
    /// handler (at least 64 KiB); arming again keeps it. `--cfg mutant_crash_std_alt_stack` (std's stack kept) must
    /// fail this.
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
        // SAFETY: getauxval has no preconditions.
        let frame = unsafe { libc::getauxval(libc::AT_MINSIGSTKSZ) } as usize;
        let wanted = alt_stack_bytes(page_bytes());
        assert!(wanted >= FLOOR_BYTES && wanted >= 2 * frame + HANDLER_BYTES);
        assert!(
            first.1 >= wanted,
            "alternate stack of {} bytes, {wanted} wanted (AT_MINSIGSTKSZ {frame})",
            first.1
        );
        super::super::install_to_stderr();
        assert_eq!(size(), first, "arming again keeps the same stack");
    }
}
