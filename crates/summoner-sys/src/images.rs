//! Platform image observation and path classification for the bundle guard.
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) path: String,
    backing: Option<(u32, u32, u64)>,
}

pub(crate) fn snapshot() -> std::io::Result<Vec<Image>> {
    os::snapshot()
}

fn loaded_paths() -> std::io::Result<Vec<PathBuf>> {
    Ok(snapshot()?
        .into_iter()
        .map(|image| PathBuf::from(image.path))
        .collect())
}

/// Reports the paths of the loaded images, or why Linux could not observe them.
#[cfg(target_os = "linux")]
pub fn try_loaded() -> std::io::Result<Vec<PathBuf>> {
    loaded_paths()
}

/// Lists loaded images in the loader's order.
///
/// On Linux, use `try_loaded` to handle an observation failure.
pub fn loaded() -> Vec<PathBuf> {
    loaded_paths().expect("observe the loaded images")
}

/// Whether this path is inside the platform's system library roots.
pub fn is_system_image(p: &Path) -> bool {
    os::is_system_image(p)
}

pub(crate) use os::{bundle_executable, recorder_paths, trusted_system};

/// The images a check found where they should not be, as their paths. `Display` is the list's text as the STOP and
/// REPORT lines have always written it (`a, b`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForeignImages(pub Vec<PathBuf>);

impl std::fmt::Display for ForeignImages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<String> = self.0.iter().map(|p| p.display().to_string()).collect();
        f.write_str(&names.join(", "))
    }
}

impl ForeignImages {
    /// Whether it names no image.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
