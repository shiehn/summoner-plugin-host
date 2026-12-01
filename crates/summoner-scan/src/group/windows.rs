//! Windows: the scan's group is the leader's job. No process leaves it (the job allows no breakaway: a process of
//! the job that asks for `CREATE_BREAKAWAY_FROM_JOB` is refused), so every descendant of the leader is in it and
//! there is no escapee to look for; the job's process list is the group.
use runecraft_ipc::process::GroupLeader;
use std::os::windows::io::AsHandle;

/// Whether the stderr pipe's read end has bytes (or its end) within `timeout_ms` (a peek every few ms: an anonymous
/// pipe has no readiness wait).
pub(crate) fn stderr_ready(src: &std::io::PipeReader, timeout_ms: i32) -> std::io::Result<bool> {
    runecraft_ipc::process::windows::poll_readable(src.as_handle(), timeout_ms)
}

/// The scan's tree on Windows: nothing to walk (the job holds every descendant).
pub(crate) struct Tree;

impl Tree {
    /// The tree of the leader `_root`.
    pub(crate) fn new(_root: u32) -> Tree {
        Tree
    }

    /// Nothing to walk: a descendant cannot leave the job.
    pub(crate) fn walk(&mut self) {}

    /// None: a descendant cannot leave the job.
    pub(crate) fn escapees(&self, _pgid: u32) -> Vec<u32> {
        Vec::new()
    }
}

/// The processes in the leader's job other than the leader. When the job's list cannot be read the count is
/// unknown: it says so on stderr and counts none (the sweep that follows kills the job either way).
pub(crate) fn leftovers(leader: &GroupLeader) -> u32 {
    match leader.member_pids() {
        Ok(pids) => pids.into_iter().filter(|p| *p != leader.pid()).count() as u32,
        Err(e) => {
            runecraft_rt::safe_eprintln!(
                "[summoner-scan] the scan job's process list: {e}; leftovers not counted"
            );
            0
        }
    }
}
