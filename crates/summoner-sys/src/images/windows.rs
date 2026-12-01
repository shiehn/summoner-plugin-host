//! Windows: the modules loaded into this process (`EnumProcessModulesEx` with `LIST_MODULES_ALL`, then each module's
//! file name), and the system's own images: under the system Windows folder (`GetSystemWindowsDirectoryW`, read once)'s
//! `System32`, `SysWOW64` or `WinSxS`, compared case-insensitively. A module unloaded between the list and its name
//! read makes the list re-read, never a failure. No library is ever inserted into a process here, so there are no
//! recorder paths.
use super::{Image, Path};
use std::io;
use std::sync::OnceLock;

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::ProcessStatus::{
    EnumProcessModulesEx, GetModuleFileNameExW, LIST_MODULES_ALL,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// How many times a list raced by a load or an unload is read again before the last read stands.
const RETRIES: usize = 8;

/// The paths of every loaded module, in the loader's order.
fn images() -> Vec<String> {
    for _ in 0..RETRIES {
        if let Some(v) = read_once() {
            return v;
        }
    }
    read_once().unwrap_or_default()
}

/// One read: None when the list changed under it (a module count that grew, or a name that can't be read because
/// the module was unloaded).
fn read_once() -> Option<Vec<String>> {
    // SAFETY: the current process's pseudo handle, valid for the call.
    let process = unsafe { GetCurrentProcess() };
    let mut mods: Vec<HMODULE> = vec![std::ptr::null_mut(); 256];
    loop {
        let mut needed = 0u32;
        let bytes = (mods.len() * std::mem::size_of::<HMODULE>()) as u32;
        // SAFETY: `mods` holds `bytes` bytes of module handles, as passed; `needed` receives the size required.
        if unsafe {
            EnumProcessModulesEx(
                process,
                mods.as_mut_ptr(),
                bytes,
                &mut needed,
                LIST_MODULES_ALL,
            )
        } == 0
        {
            return None;
        }
        let count = needed as usize / std::mem::size_of::<HMODULE>();
        if count <= mods.len() {
            mods.truncate(count);
            break;
        }
        mods.resize(count + 16, std::ptr::null_mut());
    }
    let mut out = Vec::with_capacity(mods.len());
    for m in mods {
        let mut buf = vec![0u16; 1024];
        // SAFETY: a module handle from the list (possibly unloaded since: the call then fails, handled below) and a
        // buffer of `buf.len()` units, as passed.
        let n = unsafe { GetModuleFileNameExW(process, m, buf.as_mut_ptr(), buf.len() as u32) }
            as usize;
        if n == 0 {
            return None; // unloaded under us: read the list again
        }
        out.push(
            OsString::from_wide(&buf[..n])
                .to_string_lossy()
                .into_owned(),
        );
    }
    Some(out)
}

pub(super) fn snapshot() -> io::Result<Vec<Image>> {
    Ok(images()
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

/// `bundle` as image paths are reported, for comparing them: the loader reports a module by the path it was loaded
/// from, so `bundle` itself.
pub(crate) fn as_reported(bundle: &Path) -> std::path::PathBuf {
    bundle.to_path_buf()
}

/// Windows inserts no library by an environment variable, so nothing is the recorder's.
pub(crate) fn recorder_paths() -> Vec<String> {
    Vec::new()
}

pub(crate) fn trusted_system(image: &Image) -> bool {
    is_system_image(Path::new(&image.path))
}

fn system_dir() -> Option<&'static str> {
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    DIR.get_or_init(|| {
        let mut buf = [0u16; 260];
        // SAFETY: `buf` holds `buf.len()` units, as passed; the call writes at most that many.
        let n = unsafe {
            windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        } as usize;
        (n > 0 && n < buf.len()).then(|| String::from_utf16_lossy(&buf[..n]).to_lowercase())
    })
    .as_deref()
}

/// The mutation check (never in a normal build): any path under the Windows folder passes.
/// `only_the_systems_own_folders_are_system_images` must fail.
pub(super) fn is_system_image(p: &Path) -> bool {
    let (Some(sys), Some(s)) = (system_dir(), p.to_str()) else {
        return false;
    };
    let s = s.to_lowercase();
    let Some(rest) = s.strip_prefix(sys).and_then(|r| r.strip_prefix('\\')) else {
        return false;
    };
    if cfg!(mutant_image_system_any_windows) {
        return true;
    }
    ["system32\\", "syswow64\\", "winsxs\\"]
        .iter()
        .any(|d| rest.starts_with(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_holds_this_test_binary_and_ntdll() {
        let imgs = images();
        let me = std::env::current_exe().unwrap();
        let me = me.to_string_lossy().to_lowercase();
        assert!(imgs.iter().any(|i| i.to_lowercase() == me), "{imgs:?}");
        assert!(
            imgs.iter()
                .any(|i| i.to_lowercase().ends_with("\\ntdll.dll")),
            "{imgs:?}"
        );
    }

    /// System32, SysWOW64 and WinSxS are the system's; the Windows folder's other folders and anything else are not.
    /// `--cfg mutant_image_system_any_windows` must fail this.
    #[test]
    fn only_the_systems_own_folders_are_system_images() {
        let sys = system_dir().expect("the system Windows folder");
        let at = |rel: &str| std::path::PathBuf::from(format!("{sys}\\{rel}"));
        assert!(is_system_image(&at("System32\\ntdll.dll")));
        assert!(is_system_image(&at("SysWOW64\\kernel32.dll")));
        assert!(is_system_image(&at("WinSxS\\x\\a.dll")));
        assert!(
            !is_system_image(&at("Temp\\planted.dll")),
            "the Windows folder itself is not the system's images"
        );
        assert!(!is_system_image(Path::new(r"C:\Users\me\plugin.dll")));
        assert!(!is_system_image(Path::new(r"C:\System32Like\a.dll")));
    }
}
