use std::io;
use std::path::{Path, PathBuf};

/// The Darwin image API has no error return. Require evidence of the process's
/// own image before trusting either the pre-scan or post-scan observation.
pub(crate) fn loaded() -> io::Result<Vec<PathBuf>> {
    let executable = std::env::current_exe()?;
    require_executable(&executable, summoner_sys::images::try_loaded()?)
}

fn require_executable(executable: &Path, images: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    if !images.iter().any(|image| image == executable) {
        return Err(io::Error::other("dyld image list omitted the scan probe"));
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_observation_requires_the_scan_probe() {
        let executable = PathBuf::from("/lab/scan-probe");
        let system = PathBuf::from("/usr/lib/libSystem.B.dylib");
        let admitted = vec![executable.clone(), system.clone()];
        assert_eq!(
            require_executable(&executable, admitted.clone()).unwrap(),
            admitted
        );
        assert!(require_executable(&executable, vec![system]).is_err());
        assert!(require_executable(&executable, Vec::new()).is_err());
    }
}
