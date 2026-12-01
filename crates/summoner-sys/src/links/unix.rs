//! unix: a file's hard-link count is its `st_nlink`.
use std::path::Path;

pub(super) fn count(_p: &Path, m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    m.nlink()
}
