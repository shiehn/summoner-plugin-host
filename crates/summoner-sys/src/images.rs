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
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Image {
    pub(crate) path: String,
    /// The file behind the image as (device major, device minor, inode), where the platform reports it (Linux).
    backing: Option<(u32, u32, u64)>,
}

pub(crate) fn snapshot() -> std::io::Result<Vec<Image>> {
    os::snapshot()
}

/// The paths of the images loaded into this process, in the loader's order, or why they could not be observed (on
/// Linux the list is read from the loader and `/proc/self/maps`, and an inconsistent view is an error, never a guess).
pub fn try_loaded() -> std::io::Result<Vec<PathBuf>> {
    Ok(snapshot()?
        .into_iter()
        .map(|image| PathBuf::from(image.path))
        .collect())
}

/// Whether this path is inside the platform's system library roots.
pub fn is_system_image(p: &Path) -> bool {
    os::is_system_image(p)
}

pub(crate) use os::{as_reported, bundle_executable, recorder_paths, trusted_system};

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

#[cfg(test)]
mod tests {
    use super::{ForeignImages, try_loaded};

    #[test]
    fn the_loaded_list_holds_this_test_binary() {
        let me = std::env::current_exe().unwrap().canonicalize().unwrap();
        let loaded = try_loaded().expect("observe the loaded images");
        assert!(
            loaded
                .iter()
                .any(|p| p.canonicalize().is_ok_and(|p| p == me)),
            "{loaded:?}"
        );
    }

    #[test]
    fn foreign_images_print_as_a_comma_list() {
        assert_eq!(
            ForeignImages(vec!["/a/b.dylib".into(), "/c.dylib".into()]).to_string(),
            "/a/b.dylib, /c.dylib"
        );
        assert!(ForeignImages::default().is_empty());
    }
}
