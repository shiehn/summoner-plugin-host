use super::{Image, Path};
use std::io;

pub(super) fn snapshot() -> io::Result<Vec<Image>> {
    Ok(crate::dyld::images()
        .into_iter()
        .map(|path| Image {
            path,
            backing: None,
        })
        .collect())
}

pub(crate) fn bundle_executable(bundle: &Path, images: &[Image]) -> bool {
    images.iter().any(|image| {
        Path::new(&image.path).starts_with(bundle)
            && crate::bundle::lexical_segments(&image.path).is_some()
    })
}

pub(crate) fn recorder_paths() -> Vec<String> {
    std::env::var("DYLD_INSERT_LIBRARIES")
        .unwrap_or_default()
        .split(':')
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect()
}

/// Whether `p` is one of the system's own images, by its path's text (macOS: under `/System/Library/` or `/usr/lib/`;
/// the caller also requires a plain path). The mutation check (never in a normal build): any `/usr/` path passes.
/// `only_the_systems_own_folders_are_system_images` must fail.
pub(super) fn is_system_image(p: &Path) -> bool {
    let usr = if cfg!(mutant_image_system_any_usr) {
        "/usr/"
    } else {
        "/usr/lib/"
    };
    p.to_str()
        .is_some_and(|s| s.starts_with("/System/Library/") || s.starts_with(usr))
}

pub(crate) fn trusted_system(image: &Image) -> bool {
    is_system_image(Path::new(&image.path))
}

#[cfg(test)]
mod tests {
    use super::{Path, is_system_image};
    use crate::images::{ForeignImages, loaded};

    #[test]
    fn only_the_systems_own_folders_are_system_images() {
        assert!(is_system_image(Path::new("/usr/lib/libSystem.B.dylib")));
        assert!(is_system_image(Path::new(
            "/System/Library/Frameworks/AppKit.framework/AppKit"
        )));
        assert!(!is_system_image(Path::new("/usr/local/lib/libx.dylib")));
        assert!(!is_system_image(Path::new("/usr/libexec/x")));
        assert!(!is_system_image(Path::new(
            "/Library/Audio/Plug-Ins/x.vst3/Contents/MacOS/x"
        )));
        assert_eq!(
            ForeignImages(vec!["/a/b.dylib".into(), "/c.dylib".into()]).to_string(),
            "/a/b.dylib, /c.dylib"
        );
    }

    #[test]
    fn the_loaded_list_holds_this_test_binary() {
        let me = std::env::current_exe().unwrap();
        assert!(loaded().contains(&me));
    }
}
