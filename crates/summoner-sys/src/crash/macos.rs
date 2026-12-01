//! macOS: the alternate signal stack the fatal-signal handler runs on is std's own. Rust's std gives each thread
//! `SIGSTKSZ` (128 KiB on Apple platforms), room for the handler and a nested fault's second signal frame.

/// Nothing to do on macOS: std's alternate stack is large enough.
pub(super) fn ensure() {}
