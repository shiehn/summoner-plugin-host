//! Windows: the modules loaded into this process (`EnumProcessModulesEx` with `LIST_MODULES_ALL`), each named by the
//! file actually mapped (`GetMappedFileNameW`, its device path turned back into a drive path), not by the path the
//! loader was given, so a junction swapped between the check and the load shows as the file it really loaded. The
//! system's own images are under the system Windows folder (`GetSystemWindowsDirectoryW`, read once)'s `System32`,
//! `SysWOW64` or `WinSxS`, compared ASCII-case-insensitively. A module unloaded during the read makes the list re-read;
//! a list that still can't be read is an error, never an empty (clean) list. A name that is not valid UTF-16, or a
//! device with no drive letter, gives a path that is never plain, so it is judged foreign. No library is ever inserted
//! into a process here, so there are no recorder paths.
use super::{Image, Path};
use std::io;
use std::sync::OnceLock;

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;

use windows_sys::Win32::Foundation::{HANDLE, HMODULE};
use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows_sys::Win32::System::ProcessStatus::{
    EnumProcessModulesEx, GetMappedFileNameW, GetModuleFileNameExW, LIST_MODULES_ALL,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// How many times a list raced by a load or an unload is read again before the read is an error.
const RETRIES: usize = 8;

/// The longest name read (`UNICODE_STRING`'s limit, in UTF-16 units).
const NAME_MAX: usize = 32_768;

/// One drive letter (`C:`) and the device it names (`\Device\HarddiskVolume3`).
type Drive = ([u16; 2], Vec<u16>);

/// The paths of every loaded module, in the loader's order.
fn images() -> io::Result<Vec<String>> {
    images_from(read_once)
}

/// [`images`] over one reader: the first complete read, or an error once every retry failed.
fn images_from(read: impl Fn() -> Option<Vec<String>>) -> io::Result<Vec<String>> {
    for _ in 0..=RETRIES {
        if let Some(v) = read() {
            return Ok(v);
        }
    }
    // The mutation check (never in a normal build): an unreadable list is an empty, clean one.
    // `an_unreadable_module_list_is_an_error` must fail.
    if cfg!(mutant_images_unreadable_is_clean) {
        return Ok(Vec::new());
    }
    Err(io::Error::other("the loaded-module list could not be read"))
}

/// A UTF-16 string a call writes into a buffer of `len` units, returning the units written (0: failed); the buffer
/// grows while the result fills it (a truncated name), up to [`NAME_MAX`].
fn wide(call: impl Fn(*mut u16, u32) -> u32) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 1024];
    loop {
        let n = call(buf.as_mut_ptr(), buf.len() as u32) as usize;
        if n == 0 {
            return None;
        }
        if n + 1 >= buf.len() && buf.len() < NAME_MAX {
            buf.resize((buf.len() * 2).min(NAME_MAX), 0);
            continue;
        }
        buf.truncate(n);
        return Some(buf);
    }
}

/// The drive letters' device names, read for each list (a drive mounted since is seen).
fn drives() -> Vec<Drive> {
    let mut out = Vec::new();
    for letter in b'A'..=b'Z' {
        let name = [u16::from(letter), u16::from(b':'), 0];
        // SAFETY: a NUL-terminated drive name and a buffer of the length passed; the call writes at most that many.
        let Some(target) = wide(|b, l| unsafe { QueryDosDeviceW(name.as_ptr(), b, l) }) else {
            continue;
        };
        // The result is a list of NUL-terminated strings: the first is the drive's current device.
        let first = target.split(|&c| c == 0).next().unwrap_or(&[]).to_vec();
        if !first.is_empty() {
            out.push(([name[0], name[1]], first));
        }
    }
    out
}

fn ascii_lower(c: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&c) {
        c + 32
    } else {
        c
    }
}

/// A device path (`\Device\HarddiskVolume3\a\b.dll`) as a drive path (`C:\a\b.dll`); unchanged (so never plain) when
/// no drive letter names its device.
fn dos_path(nt: Vec<u16>, drives: &[Drive]) -> Vec<u16> {
    for (letter, device) in drives {
        let same = nt.len() > device.len()
            && nt[device.len()] == u16::from(b'\\')
            && nt[..device.len()]
                .iter()
                .zip(device)
                .all(|(a, b)| ascii_lower(*a) == ascii_lower(*b));
        if same {
            let mut out = letter.to_vec();
            out.extend_from_slice(&nt[device.len()..]);
            return out;
        }
    }
    nt
}

/// The module's name: the file mapped at its base. The mutation check (never in a normal build): the name the loader
/// was given instead. `a_module_loaded_through_a_junction_is_listed_by_its_real_file` must fail.
fn module_name(process: HANDLE, m: HMODULE, drives: &[Drive]) -> Option<Vec<u16>> {
    if cfg!(mutant_images_loader_name) {
        // SAFETY: a module handle from the list (the call fails if it was unloaded since) and a buffer of the length
        // passed.
        return wide(|b, l| unsafe { GetModuleFileNameExW(process, m, b, l) });
    }
    // SAFETY: the module's base address (its handle) in this process and a buffer of the length passed; the call
    // fails if the module was unloaded since.
    let nt = wide(|b, l| unsafe { GetMappedFileNameW(process, m as *const c_void, b, l) })?;
    Some(dos_path(nt, drives))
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
    let drives = drives();
    let mut out = Vec::with_capacity(mods.len());
    for m in mods {
        // Unloaded under us: read the list again.
        let name = OsString::from_wide(&module_name(process, m, &drives)?);
        out.push(match name.into_string() {
            Ok(s) => s,
            // Not valid UTF-16: never compared lossily; a marker that is never a plain path, so it is foreign.
            Err(raw) => format!(
                "<module at {m:p}: name not valid UTF-16: {}>",
                raw.to_string_lossy()
            ),
        });
    }
    Some(out)
}

pub(super) fn snapshot() -> io::Result<Vec<Image>> {
    Ok(images()?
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

/// `bundle` as image paths are reported, for comparing them. A module is named by the file actually mapped, every
/// link resolved, so the part of `bundle` at and above the development fence (which the gate takes as it is) is
/// resolved, and the gate-checked rest is kept as it is: a bundle swapped for a junction after the gate keeps its own
/// path here, so what the junction points at is never inside it. A release bundle (no fence) was resolved by the
/// release gate itself.
/// A mapped name carries the case its file was opened with, which need not be the on-disk case, so a bundle path
/// spelled in another case than its modules' is not inside it (refused: never admitted by a case fold).
pub(crate) fn as_reported(bundle: &Path) -> std::path::PathBuf {
    if let Some(fence) = crate::bundle::dev_fence()
        && let Ok(rest) = bundle.strip_prefix(fence)
        && let Ok(base) = std::fs::canonicalize(fence)
    {
        return plain_drive(base).join(rest);
    }
    bundle.to_path_buf()
}

/// `\\?\C:\a` as `C:\a` (how a module's mapped name is reported); any other verbatim form is kept, so never plain.
fn plain_drive(p: std::path::PathBuf) -> std::path::PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if crate::lexpath::is_absolute(rest) => std::path::PathBuf::from(rest),
        _ => p,
    }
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
        (n > 0 && n < buf.len())
            .then(|| String::from_utf16(&buf[..n]).ok())
            .flatten()
    })
    .as_deref()
}

/// The mutation check (never in a normal build): any path under the Windows folder passes.
/// `only_the_systems_own_folders_are_system_images` must fail.
pub(super) fn is_system_image(p: &Path) -> bool {
    let (Some(sys), Some(s)) = (system_dir(), p.to_str()) else {
        return false;
    };
    // ASCII case only: the system's folder names are ASCII, and a non-ASCII case fold never matches them.
    let head = s
        .get(..sys.len())
        .is_some_and(|h| h.eq_ignore_ascii_case(sys));
    let Some(rest) = s
        .get(sys.len()..)
        .filter(|_| head)
        .and_then(|r| r.strip_prefix('\\'))
    else {
        return false;
    };
    if cfg!(mutant_image_system_any_windows) {
        return true;
    }
    ["system32\\", "syswow64\\", "winsxs\\"].iter().any(|d| {
        rest.get(..d.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(d))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list that can't be read after every retry is an error, never an empty (clean) one.
    /// `--cfg mutant_images_unreadable_is_clean` must fail this.
    #[test]
    fn an_unreadable_module_list_is_an_error() {
        assert!(images_from(|| None).is_err());
        assert_eq!(
            images_from(|| Some(vec!["x".into()])).unwrap(),
            vec!["x".to_string()]
        );
    }

    /// A device path becomes its drive's path; a device no drive names stays a device path (never plain).
    #[test]
    fn a_device_path_becomes_a_drive_path_only_for_a_known_drive() {
        let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let drives = vec![(
            [u16::from(b'C'), u16::from(b':')],
            w(r"\Device\HarddiskVolume3"),
        )];
        assert_eq!(
            dos_path(w(r"\Device\HarddiskVolume3\a\b.dll"), &drives),
            w(r"C:\a\b.dll")
        );
        assert_eq!(
            dos_path(w(r"\device\harddiskvolume3\a.dll"), &drives),
            w(r"C:\a.dll")
        );
        assert_eq!(
            dos_path(w(r"\Device\HarddiskVolume33\a.dll"), &drives),
            w(r"\Device\HarddiskVolume33\a.dll")
        );
        assert_eq!(
            dos_path(w(r"\Device\Mup\server\a.dll"), &drives),
            w(r"\Device\Mup\server\a.dll")
        );
    }

    /// A bundle under the development fence is reported with the fence resolved (the spelling `canonicalize` gives, no
    /// verbatim prefix) and the rest as given; a path outside the fence as given.
    #[test]
    fn a_bundle_under_the_fence_is_reported_with_the_fence_resolved() {
        let Some(fence) = crate::bundle::dev_fence() else {
            return;
        };
        let b = Path::new(fence).join(r"x\y.vst3");
        let r = as_reported(&b);
        assert!(!r.to_string_lossy().starts_with(r"\\?\"), "{}", r.display());
        assert!(r.ends_with(r"x\y.vst3"), "{}", r.display());
        assert_eq!(
            r.to_string_lossy().to_lowercase(),
            b.to_string_lossy().to_lowercase()
        );
        let outside = Path::new(r"Q:\nowhere\z.vst3");
        assert_eq!(as_reported(outside), outside);
    }

    #[test]
    fn the_list_holds_this_test_binary_and_ntdll() {
        let imgs = images().unwrap();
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
        assert!(is_system_image(&at("SYSTEM32\\x.dll")), "ASCII case");
    }
}
