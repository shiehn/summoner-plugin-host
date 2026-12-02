//! Linux: the alternate signal stack the fatal-signal handler runs on.
//!
//! Rust's std gives a thread an alternate stack of `max(SIGSTKSZ, AT_MINSIGSTKSZ)`: 8 KiB on most x86-64 CPUs, and
//! one kernel signal frame's worth (`AT_MINSIGSTKSZ`) on a CPU whose extended register state is larger. Each kernel
//! signal frame carries that state (XSAVE): about 3.4 KiB with AVX-512, about 12 KiB with AMX tiles. A fault inside
//! the handler pushes a second frame on the same stack, so two frames and the handler outgrow std's stack on an AMX
//! CPU, and the kernel would end the process without the documented death by the second signal. [`ensure`] gives the
//! calling thread a stack sized for two frames (the thread that arms the handler, and every thread that calls
//! `arm_this_thread`). A thread's stack from `arm_this_thread` is unmapped when that thread ends; the arming thread's
//! stack stays for the process's lifetime (exit-time destructors run after the main thread's thread-local teardown).

use std::cell::RefCell;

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

/// The calling thread's alternate signal stack as the kernel has it now, `None` when it has none.
fn current() -> Option<libc::stack_t> {
    // SAFETY: an all-zero stack_t is plain data, filled in by the query.
    let mut st: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: a query only (null new stack); `st` is a live out-parameter.
    let ok = unsafe { libc::sigaltstack(std::ptr::null(), &mut st) } == 0;
    (ok && st.ss_flags & libc::SS_DISABLE == 0).then_some(st)
}

/// The calling thread's alternate signal stack size in bytes (0: none).
pub(super) fn current_bytes() -> usize {
    current().map_or(0, |st| st.ss_size)
}

/// A stack this module mapped and installed on a thread that called `arm_this_thread`: its teardown runs when that
/// thread ends ([`teardown`] decides what it does). The stack `arm` maps has no guard: it stays for the process's
/// lifetime ([`ensure_for_process`]).
struct Installed {
    base: *mut libc::c_void,
    len: usize,
    sp: *mut libc::c_void,
}

/// What a guard's teardown does, from the thread's alternate stack as the kernel has it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Teardown {
    /// Keep the mapping: the stack cannot be told apart (the query failed), or it is ours and in use (inside a
    /// handler).
    Keep,
    /// Ours is no longer installed (disabled, or another stack, std's or a plugin's, replaced it): unmap ours and leave
    /// the installed one alone.
    Unmap,
    /// Ours is installed and idle: disable it first, then unmap it (never unmap a stack the kernel may still switch to).
    DisableThenUnmap,
}

/// The teardown for the stack at `ours`, given the thread's current alternate stack (`None`: the query failed).
///
/// Mutations (never in a normal build), each failing `teardown_decides_from_the_installed_stack`:
/// `--cfg mutant_crash_teardown_no_disable` unmaps an installed stack without disabling it,
/// `--cfg mutant_crash_teardown_any_stack` takes any installed stack for ours,
/// `--cfg mutant_crash_teardown_onstack` unmaps the stack a handler is running on.
fn teardown(now: Option<libc::stack_t>, ours: *mut libc::c_void) -> Teardown {
    let Some(now) = now else {
        return Teardown::Keep;
    };
    let installed = now.ss_flags & libc::SS_DISABLE == 0;
    let is_ours = cfg!(mutant_crash_teardown_any_stack) || now.ss_sp == ours;
    if !installed || !is_ours {
        return Teardown::Unmap;
    }
    if now.ss_flags & libc::SS_ONSTACK != 0 && !cfg!(mutant_crash_teardown_onstack) {
        return Teardown::Keep;
    }
    if cfg!(mutant_crash_teardown_no_disable) {
        return Teardown::Unmap;
    }
    Teardown::DisableThenUnmap
}

/// The calling thread's alternate stack as the kernel has it, including a disabled one (`None`: the query failed).
fn query() -> Option<libc::stack_t> {
    // SAFETY: an all-zero stack_t is plain data, filled in by the query.
    let mut now: libc::stack_t = unsafe { std::mem::zeroed() };
    // SAFETY: a query only; `now` is a live out-parameter.
    (unsafe { libc::sigaltstack(std::ptr::null(), &mut now) } == 0).then_some(now)
}

impl Drop for Installed {
    fn drop(&mut self) {
        match teardown(query(), self.sp) {
            Teardown::Keep => return,
            Teardown::Unmap => {}
            Teardown::DisableThenUnmap => {
                let off = libc::stack_t {
                    ss_sp: std::ptr::null_mut(),
                    ss_flags: libc::SS_DISABLE,
                    ss_size: 0,
                };
                // SAFETY: disables this thread's alternate stack; no pointer is read.
                if unsafe { libc::sigaltstack(&off, std::ptr::null_mut()) } != 0 {
                    return; // still installed: keep it mapped
                }
                #[cfg(test)]
                order_log(self.sp, "disable");
            }
        }
        // The mutation check (never in a normal build): the stack is never unmapped;
        // `a_spawned_thread_that_arms_gets_the_sized_stack_and_it_is_unmapped_at_exit` must fail.
        if cfg!(mutant_crash_stack_leaked) {
            return;
        }
        // SAFETY: the mapping `map_and_install` made, no longer this thread's alternate stack (disabled above, or
        // replaced).
        unsafe { libc::munmap(self.base, self.len) };
        #[cfg(test)]
        order_log(self.sp, "munmap");
    }
}

thread_local! {
    static INSTALLED: RefCell<Option<Installed>> = const { RefCell::new(None) };
}

/// Tests only: each guard's teardown steps, by its stack pointer, in order.
#[cfg(test)]
static ORDER: std::sync::Mutex<Vec<(usize, &'static str)>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn order_log(sp: *mut libc::c_void, step: &'static str) {
    ORDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((sp as usize, step));
}

/// Tests only: where the teardown log stands now; [`steps_of`] reads only what comes after it. Tests run in parallel
/// and a fresh mapping may reuse an address another test's stack had, so a stack pointer alone is not enough.
#[cfg(test)]
fn order_mark() -> usize {
    ORDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len()
}

/// Tests only: the teardown steps logged for the stack at `sp` since `mark` ([`order_mark`]).
#[cfg(test)]
fn steps_of(mark: usize, sp: usize) -> Vec<&'static str> {
    ORDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .skip(mark)
        .filter(|(s, _)| *s == sp)
        .map(|(_, step)| *step)
        .collect()
}

/// Armings that left a thread below the handler's stack (tests read it).
static ARM_SHORT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Tests only: this thread's next mappings are refused (as a refused mmap, mprotect or sigaltstack would be).
    static REFUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// After an arming: a thread left below the handler's stack (`bytes` < `wanted`: the mapping or the switch was
/// refused) is said once on stderr, at arm time (never in the handler), and counted. Best effort stays best effort;
/// it is just no longer silent. Mutation `mutant_crash_arm_refusal_silent`: nothing is said or counted.
fn note_short(bytes: usize, wanted: usize) {
    if bytes >= wanted || cfg!(mutant_crash_arm_refusal_silent) {
        return;
    }
    ARM_SHORT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let line = format!(
        "[summoner-sys] crash handler: this thread's alternate signal stack is {bytes} bytes, below the {wanted} the \
         handler needs (the mapping or the switch was refused); a fault inside the handler on it may end the process \
         without a log\n"
    );
    // SAFETY: the pointer and length name the live bytes of `line`; write(2) only reads them. A short or failed
    // write loses the notice, nothing else.
    let _ = unsafe { libc::write(libc::STDERR_FILENO, line.as_ptr().cast(), line.len()) };
}

/// Maps a stack of [`alt_stack_bytes`] above a guard page and installs it as the calling thread's alternate stack.
/// `None` when the mapping or the switch is refused (the thread keeps the stack it had).
fn map_and_install() -> Option<Installed> {
    #[cfg(test)]
    if REFUSE.with(std::cell::Cell::get) {
        return None;
    }
    let page = page_bytes();
    let bytes = alt_stack_bytes(page);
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
        return None;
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
    // SAFETY: `stack` describes the writable part of the mapping above, which stays mapped while it is installed
    // (a guard unmaps it only once it is no longer the thread's stack; `arm`'s is never unmapped); the previous stack
    // is not needed.
    if !guarded || unsafe { libc::sigaltstack(&stack, std::ptr::null_mut()) } != 0 {
        // SAFETY: the mapping made above, not installed, so nothing refers to it.
        unsafe { libc::munmap(base, len) };
        return None;
    }
    Some(Installed {
        base,
        len,
        sp: stack.ss_sp,
    })
}

/// `arm_this_thread`: gives the calling thread an alternate signal stack of [`alt_stack_bytes`], above a guard page,
/// unless it already has one at least that large (so arming again, or on a thread that already has one, maps
/// nothing). The region is unmapped when the thread ends ([`Installed`]). A thread already in its teardown (its
/// thread-local slot gone) keeps the stack it has: nothing is mapped that could not be unmapped. Best effort: if the
/// mapping or the switch is refused, the thread keeps the stack it had. Returns the thread's alternate stack size
/// afterwards (0: none).
///
/// The mutation `--cfg mutant_crash_std_alt_stack` (never in a normal build) keeps std's stack:
/// `arming_gives_this_thread_the_handlers_alternate_stack` must fail.
pub(super) fn ensure() -> usize {
    if cfg!(mutant_crash_std_alt_stack) {
        return current_bytes();
    }
    if current_bytes() >= alt_stack_bytes(page_bytes()) || INSTALLED.try_with(|_| ()).is_err() {
        return current_bytes();
    }
    if let Some(installed) = map_and_install() {
        // A stack this thread had from us before (smaller) is replaced, and unmapped by its guard's drop (ours is
        // installed now, so it takes the `Unmap` way). The slot was checked live above, on this same thread.
        let _ = INSTALLED.try_with(|slot| slot.replace(Some(installed)));
    }
    let bytes = current_bytes();
    note_short(bytes, alt_stack_bytes(page_bytes()));
    bytes
}

/// `arm`: the same stack for the arming thread, kept for the process's lifetime. No guard: a thread-local guard on
/// the main thread would drop at its thread-local teardown (glibc runs those before `atexit` handlers and the shared
/// objects' destructors), and a fault in a plugin's exit-time destructor would then find no stack and die with no
/// record. One mapping per call that needed one (`arm` runs once per install).
///
/// The mutation `--cfg mutant_crash_process_stack_guarded` (never in a normal build) gives it a guard:
/// `the_arming_threads_stack_outlives_the_thread` must fail.
pub(super) fn ensure_for_process() -> usize {
    if cfg!(mutant_crash_std_alt_stack) {
        return current_bytes();
    }
    if current_bytes() >= alt_stack_bytes(page_bytes()) {
        return current_bytes();
    }
    if let Some(installed) = map_and_install() {
        if cfg!(mutant_crash_process_stack_guarded) {
            let _ = INSTALLED.try_with(|slot| slot.replace(Some(installed)));
        } else {
            std::mem::forget(installed);
        }
    }
    let bytes = current_bytes();
    note_short(bytes, alt_stack_bytes(page_bytes()));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thread whose arming is refused (the test seam refuses its mapping) keeps the stack it had, below the
    /// handler's, and the arming says so: counted, and one line on stderr. Mutation `mutant_crash_arm_refusal_silent`
    /// must fail this.
    #[test]
    fn a_refused_arming_is_said_and_counted() {
        std::thread::spawn(|| {
            REFUSE.with(|r| r.set(true));
            let before = ARM_SHORT.load(std::sync::atomic::Ordering::Relaxed);
            let bytes = ensure();
            assert!(bytes < alt_stack_bytes(page_bytes()), "refused: {bytes}");
            assert!(
                ARM_SHORT.load(std::sync::atomic::Ordering::Relaxed) > before,
                "the short arming was not counted"
            );
        })
        .join()
        .unwrap();
    }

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

    /// A thread that calls `arm_this_thread` gets the handler's stack, keeps it when it arms again, and loses it (the
    /// mapping unmapped) when it ends. `--cfg mutant_crash_thread_unarmed` and `--cfg mutant_crash_stack_leaked` must
    /// each fail this.
    #[test]
    fn a_spawned_thread_that_arms_gets_the_sized_stack_and_it_is_unmapped_at_exit() {
        let wanted = alt_stack_bytes(page_bytes());
        let (bytes, again, sp, mark) = std::thread::spawn(|| {
            let bytes = super::super::arm_this_thread();
            // Marked once ours is mapped: no other test can unmap this address from here on.
            let mark = order_mark();
            let sp = current().map_or(0, |st| st.ss_sp as usize);
            let again = super::super::arm_this_thread();
            assert_eq!(
                current().map_or(0, |st| st.ss_sp as usize),
                sp,
                "arming again keeps the stack"
            );
            (bytes, again, sp, mark)
        })
        .join()
        .unwrap();
        assert!(bytes >= wanted, "{bytes} bytes armed, {wanted} wanted");
        assert_eq!(again, bytes);
        assert!(
            steps_of(mark, sp).contains(&"munmap"),
            "the thread's stack was unmapped at its end: {:?}",
            steps_of(mark, sp)
        );
    }

    /// The teardown's decision from the installed stack: ours idle is disabled before it is unmapped, ours in use is
    /// kept, another stack (or ours disabled) is left alone while ours is unmapped, and a failed query keeps it. The
    /// `mutant_crash_teardown_*` mutations must each fail this.
    #[test]
    fn teardown_decides_from_the_installed_stack() {
        let ours = 0x7000_0000usize as *mut libc::c_void;
        let other = 0x6000_0000usize as *mut libc::c_void;
        let st = |sp: *mut libc::c_void, flags: libc::c_int| libc::stack_t {
            ss_sp: sp,
            ss_flags: flags,
            ss_size: 65536,
        };
        assert_eq!(
            teardown(Some(st(ours, 0)), ours),
            Teardown::DisableThenUnmap
        );
        assert_eq!(
            teardown(Some(st(ours, libc::SS_ONSTACK)), ours),
            Teardown::Keep
        );
        assert_eq!(teardown(Some(st(other, 0)), ours), Teardown::Unmap);
        assert_eq!(
            teardown(Some(st(other, libc::SS_ONSTACK)), ours),
            Teardown::Unmap
        );
        assert_eq!(
            teardown(Some(st(ours, libc::SS_DISABLE)), ours),
            Teardown::Unmap
        );
        assert_eq!(teardown(None, ours), Teardown::Keep);
    }

    /// A guard dropped while its stack is the thread's installed one disables it, THEN unmaps it (the real calls, in
    /// that order), and the thread is left with no alternate stack. `mutant_crash_teardown_no_disable` must fail this.
    #[test]
    fn a_guard_dropped_while_its_stack_is_installed_disables_before_unmapping() {
        std::thread::spawn(|| {
            assert!(super::super::arm_this_thread() >= alt_stack_bytes(page_bytes()));
            let mark = order_mark();
            let sp = current().expect("armed").ss_sp as usize;
            let guard = INSTALLED
                .with(|slot| slot.borrow_mut().take())
                .expect("a guard");
            drop(guard);
            // A prefix: once ours is unmapped, another test may map and unmap the same address.
            let steps = steps_of(mark, sp);
            assert!(steps.starts_with(&["disable", "munmap"]), "{steps:?}");
            assert!(current().is_none(), "no alternate stack left installed");
        })
        .join()
        .unwrap();
    }

    /// A stack installed after ours (a plugin's, say) stays the thread's stack when our guard drops; ours is unmapped
    /// without a disable. `mutant_crash_teardown_any_stack` must fail this.
    #[test]
    fn a_foreign_stack_installed_after_ours_stays_and_ours_is_unmapped() {
        std::thread::spawn(|| {
            assert!(super::super::arm_this_thread() >= alt_stack_bytes(page_bytes()));
            let mark = order_mark();
            let sp = current().expect("armed").ss_sp as usize;
            let mut foreign = vec![0u8; 128 * 1024];
            let theirs = libc::stack_t {
                ss_sp: foreign.as_mut_ptr().cast(),
                ss_flags: 0,
                ss_size: foreign.len(),
            };
            // SAFETY: `foreign` outlives its installation (disabled below, before it is freed).
            let rc = unsafe { libc::sigaltstack(&theirs, std::ptr::null_mut()) };
            assert_eq!(rc, 0);
            let guard = INSTALLED
                .with(|slot| slot.borrow_mut().take())
                .expect("a guard");
            drop(guard);
            let steps = steps_of(mark, sp);
            assert!(
                steps.starts_with(&["munmap"]),
                "ours unmapped, nothing disabled: {steps:?}"
            );
            assert_eq!(
                current().map(|st| st.ss_sp as usize),
                Some(foreign.as_ptr() as usize),
                "the foreign stack stays installed"
            );
            let off = libc::stack_t {
                ss_sp: std::ptr::null_mut(),
                ss_flags: libc::SS_DISABLE,
                ss_size: 0,
            };
            // SAFETY: disables this thread's alternate stack before `foreign` is freed.
            assert_eq!(unsafe { libc::sigaltstack(&off, std::ptr::null_mut()) }, 0);
            drop(foreign);
        })
        .join()
        .unwrap();
    }

    /// `arm`'s stack has no guard: the thread that armed it ends and its stack is never unmapped (on the main thread,
    /// a plugin's exit-time destructor still has it). `mutant_crash_process_stack_guarded` must fail this.
    #[test]
    fn the_arming_threads_stack_outlives_the_thread() {
        let (sp, mark) = std::thread::spawn(|| {
            assert!(ensure_for_process() >= alt_stack_bytes(page_bytes()));
            (current().expect("armed").ss_sp as usize, order_mark())
        })
        .join()
        .unwrap();
        assert!(
            steps_of(mark, sp).is_empty(),
            "never unmapped: {:?}",
            steps_of(mark, sp)
        );
    }
}
