//! unix: the scan's group is a process group; its tree is walked by parent pid (moved unchanged from scan.rs).
use std::os::fd::AsFd;

/// Whether the stderr pipe's read end has bytes (or its end) within `timeout_ms`.
pub(crate) fn stderr_ready(src: &std::io::PipeReader, timeout_ms: i32) -> std::io::Result<bool> {
    runecraft_ipc::process::unix::poll_readable(src.as_fd(), timeout_ms)
}

/// The scan's process tree, walked every [`crate::scan::TREE_POLL`] while the leader runs: every descendant seen, by pid and start
/// time (so a reused pid is never taken for it).
pub(crate) struct Tree {
    root: u32,
    seen: std::collections::BTreeMap<u32, u64>,
}

impl Tree {
    /// A tree rooted at the leader, nothing seen yet.
    pub(crate) fn new(root: u32) -> Tree {
        Tree {
            root,
            seen: Default::default(),
        }
    }

    pub(crate) fn walk(&mut self) {
        let mut stack = vec![self.root];
        let mut visited = 0usize;
        while let Some(p) = stack.pop() {
            visited += 1;
            if visited > runecraft_ipc::process::PID_LIST_MAX {
                break;
            }
            for c in runecraft_ipc::process::child_pids(p) {
                if let Some(i) = runecraft_ipc::process::proc_info(c) {
                    self.seen.entry(c).or_insert(i.start_us);
                }
                stack.push(c);
            }
        }
    }

    /// The descendants seen that are alive now, the same processes (start time), and outside `pgid`.
    pub(crate) fn escapees(&self, pgid: u32) -> Vec<u32> {
        self.seen
            .iter()
            .filter(|(pid, start)| {
                runecraft_ipc::process::proc_info(**pid)
                    .is_some_and(|i| i.start_us == **start && !i.zombie && i.pgid != pgid)
            })
            .map(|(pid, _)| *pid)
            .collect()
    }
}

/// The live members of the leader's group other than the leader.
pub(crate) fn leftovers(leader: &runecraft_ipc::process::GroupLeader) -> u32 {
    let (pgid, leader) = (leader.pgid(), leader.pid());
    runecraft_ipc::process::group_pids(pgid)
        .into_iter()
        .filter(|p| {
            *p != leader && runecraft_ipc::process::proc_info(*p).is_some_and(|i| !i.zombie)
        })
        .count() as u32
}
