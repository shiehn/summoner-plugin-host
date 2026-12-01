use super::Image;
use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

struct Mapping<'a> {
    start: usize,
    end: usize,
    executable: bool,
    device: (u32, u32),
    inode: u64,
    path: &'a str,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn map_line(line: &str) -> Option<Mapping<'_>> {
    let mut tail = line;
    let mut word = || {
        tail = tail.trim_start_matches(' ');
        let end = tail.find(' ').unwrap_or(tail.len());
        let (field, rest) = tail.split_at(end);
        tail = rest;
        field
    };
    let (start, end) = word().split_once('-')?;
    let permissions = word().as_bytes();
    if !matches!(
        permissions,
        [b'r' | b'-', b'w' | b'-', b'x' | b'-', b'p' | b's']
    ) {
        return None;
    }
    u64::from_str_radix(word(), 16).ok()?;
    let (major, minor) = word().split_once(':')?;
    let inode = word().parse().ok()?;
    let mapping = Mapping {
        start: usize::from_str_radix(start, 16).ok()?,
        end: usize::from_str_radix(end, 16).ok()?,
        executable: permissions[2] == b'x',
        device: (
            u32::from_str_radix(major, 16).ok()?,
            u32::from_str_radix(minor, 16).ok()?,
        ),
        inode,
        path: tail.trim_start_matches(' '),
    };
    (mapping.start < mapping.end).then_some(mapping)
}

fn image(mapping: &Mapping<'_>) -> io::Result<Image> {
    if mapping.inode == 0
        || mapping.path.contains("\\012")
        || mapping.path.ends_with(" (deleted)")
        || crate::bundle::lexical_segments(mapping.path).is_none()
    {
        return Err(invalid(format!("ambiguous ELF backing: {}", mapping.path)));
    }
    let (major, minor) = mapping.device;
    Ok(Image {
        path: mapping.path.to_owned(),
        backing: Some((major, minor, mapping.inode)),
    })
}

struct Snapshot<'a> {
    mappings: Vec<Mapping<'a>>,
    images: Vec<Image>,
    failure: Option<io::Error>,
}

impl Snapshot<'_> {
    fn add(&mut self, image: Image) -> io::Result<()> {
        if let Some(named) = self.images.iter().find(|named| named.path == image.path) {
            if named != &image {
                return Err(invalid(format!("conflicting ELF backing: {}", image.path)));
            }
        } else {
            self.images.push(image);
        }
        Ok(())
    }

    fn record(&mut self, info: &libc::dl_phdr_info) -> io::Result<()> {
        if info.dlpi_name.is_null() || info.dlpi_phdr.is_null() || info.dlpi_phnum == 0 {
            return Err(invalid("missing program headers in the loader inventory"));
        }
        // SAFETY: glibc owns the name and the counted header array for the duration of the callback.
        let name = unsafe { CStr::from_ptr(info.dlpi_name) };
        // SAFETY: glibc supplies an array of dlpi_phnum ELF program headers for this callback.
        let segments =
            unsafe { std::slice::from_raw_parts(info.dlpi_phdr, usize::from(info.dlpi_phnum)) };
        let mut had_file_data = false;
        for segment in segments {
            if segment.p_type != libc::PT_LOAD || segment.p_filesz == 0 {
                continue;
            }
            had_file_data = true;
            let address = (info.dlpi_addr as usize)
                .checked_add(segment.p_vaddr as usize)
                .ok_or_else(|| invalid("ELF segment address overflow"))?;
            let mapping = self
                .mappings
                .iter()
                .find(|row| row.start <= address && address < row.end)
                .ok_or_else(|| invalid(format!("unobserved mapped ELF segment: {name:?}")))?;
            if mapping.inode == 0
                && mapping.path == "[vdso]"
                && name.to_bytes() == b"linux-vdso.so.1"
            {
                continue;
            }
            self.add(image(mapping)?)?;
        }
        if !had_file_data {
            return Err(invalid(format!(
                "missing file-backed ELF segments: {name:?}"
            )));
        }
        Ok(())
    }
}

unsafe extern "C" fn inspect(
    info: *mut libc::dl_phdr_info,
    size: libc::size_t,
    data: *mut c_void,
) -> c_int {
    // SAFETY: data is the exclusive pointer to Snapshot passed to dl_iterate_phdr, used synchronously.
    let snapshot = unsafe { &mut *data.cast::<Snapshot<'_>>() };
    // The fields in this prefix were in the original dl_phdr_info layout.
    if info.is_null() || size < std::mem::offset_of!(libc::dl_phdr_info, dlpi_adds) {
        snapshot.failure = Some(invalid("short or missing ELF loader record"));
        return 1;
    }
    // SAFETY: glibc provides the complete dl_phdr_info object on the supported Ubuntu/glibc target.
    let info = unsafe { &*info };
    if let Err(error) = snapshot.record(info) {
        snapshot.failure = Some(error);
        return 1;
    }
    0
}

/// The loaded images, read from the loader and checked against `/proc/self/maps`. A load or unload on another thread
/// between the two reads can make them disagree for a moment, so an inconsistent view is read again (three times at
/// most) before it is reported.
pub(super) fn snapshot() -> io::Result<Vec<Image>> {
    let mut tries = 0;
    loop {
        tries += 1;
        match snapshot_once() {
            Err(error) if tries < 3 && error.kind() == ErrorKind::InvalidData => continue,
            result => return result,
        }
    }
}

fn snapshot_once() -> io::Result<Vec<Image>> {
    let maps = fs::read_to_string("/proc/self/maps")?;
    let mappings = maps
        .lines()
        .map(map_line)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid("malformed process mapping record"))?;
    if mappings.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return Err(invalid("out of order process mapping records"));
    }
    let mut snapshot = Snapshot {
        mappings,
        images: Vec::new(),
        failure: None,
    };
    // SAFETY: libc calls inspect synchronously; it receives the live, exclusively borrowed snapshot.
    let result =
        unsafe { libc::dl_iterate_phdr(Some(inspect), std::ptr::from_mut(&mut snapshot).cast()) };
    if let Some(error) = snapshot.failure {
        return Err(error);
    }
    if result != 0 || snapshot.images.is_empty() {
        return Err(invalid("incomplete ELF loader inventory"));
    }
    let mapped = snapshot
        .mappings
        .iter()
        .filter(|row| row.executable && row.inode != 0)
        .map(image)
        .collect::<io::Result<Vec<_>>>()?;
    for file in mapped {
        snapshot.add(file)?;
    }
    Ok(snapshot.images)
}

/// Owned by root and writable by nobody else. The mutation check (never in a normal build): everything is trusted;
/// `a_user_owned_file_is_never_trusted` must fail.
fn trusted_mode(value: &fs::Metadata) -> bool {
    cfg!(mutant_images_trust_any_mode) || (value.uid() == 0 && value.mode() & 0o022 == 0)
}

/// `openat` flags for one path component: never through a symbolic link. The mutation check (never in a normal
/// build) follows links; `a_symlinked_system_root_is_not_trusted` must fail.
fn component_flags() -> c_int {
    let follow = if cfg!(mutant_images_follow_links) {
        0
    } else {
        libc::O_NOFOLLOW
    };
    libc::O_PATH | follow | libc::O_CLOEXEC
}

fn walk_trusted(
    mut dir: File,
    relative: &Path,
    observed: Option<(u32, u32, u64)>,
) -> io::Result<bool> {
    let root = dir.metadata()?;
    if !root.is_dir() || !trusted_mode(&root) {
        return Ok(false);
    }
    let mut parts = relative.components().peekable();
    while let Some(Component::Normal(part)) = parts.next() {
        let name = CString::new(part.as_bytes()).map_err(|_| invalid("NUL in library path"))?;
        // SAFETY: dir is owned and open, and name is a live NUL-terminated single component.
        // O_PATH does not read file contents and O_NOFOLLOW never follows a substituted link.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), component_flags()) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful open transferred ownership of this new descriptor.
        let child = unsafe { File::from_raw_fd(fd) };
        let metadata = child.metadata()?;
        if !trusted_mode(&metadata) {
            return Ok(false);
        }
        if parts.peek().is_none() {
            let dev = metadata.dev();
            return Ok(metadata.is_file()
                && observed.is_none_or(|identity| {
                    identity == (libc::major(dev), libc::minor(dev), metadata.ino())
                }));
        }
        if !metadata.is_dir() {
            return Ok(false);
        }
        dir = child;
    }
    Ok(false)
}

/// The system library roots: Debian/Ubuntu's (`/usr/lib`, `/lib`) and Fedora/RHEL's 64-bit ones (`/usr/lib64`,
/// `/lib64`). On a merged-/usr system the short ones are symbolic links, which the walk refuses, so only the real
/// `/usr` paths (the ones the kernel reports) are trusted.
const SYSTEM_ROOTS: [&str; 4] = ["/usr/lib", "/usr/lib64", "/lib", "/lib64"];

fn system_path(path: &Path, observed: Option<(u32, u32, u64)>) -> io::Result<bool> {
    if path
        .to_str()
        .and_then(crate::bundle::lexical_segments)
        .is_none()
    {
        return Ok(false);
    }
    let inside = SYSTEM_ROOTS.iter().any(|root| {
        path.strip_prefix(root)
            .is_ok_and(|suffix| !suffix.as_os_str().is_empty())
    });
    if !inside {
        return Ok(false);
    }
    walk_trusted(
        File::open("/")?,
        path.strip_prefix("/").unwrap_or(path),
        observed,
    )
}

pub(super) fn is_system_image(path: &Path) -> bool {
    system_path(path, None).unwrap_or(false)
}

pub(crate) fn trusted_system(image: &Image) -> bool {
    image.backing.is_some_and(|identity| {
        system_path(Path::new(&image.path), Some(identity)).unwrap_or(false)
    })
}

/// The (device major, device minor, inode) of the file at `path`, following symbolic links: the identity the kernel
/// reports for a mapping of it.
fn identity(path: &Path) -> io::Result<(u32, u32, u64)> {
    let metadata = fs::metadata(path)?;
    let dev = metadata.dev();
    Ok((libc::major(dev), libc::minor(dev), metadata.ino()))
}

/// `path` split into a directory resolved as the kernel would report it and the remainder below it. Under the dev
/// fence, the fence's canonical form (its ancestors are outside what the bundle gate checks, and may be links, as a
/// `/home` that is `/var/home`) and the lexical rest, which the gate proved free of links; elsewhere `/` and the whole
/// path (a release bundle's path, which the release gate has already resolved). Nothing below the fence is resolved
/// here, so a bundle swapped for a link after the gate is never followed.
fn split_at_fence(path: &Path) -> (PathBuf, PathBuf) {
    if let Some(fence) = crate::bundle::dev_fence()
        && let Ok(rest) = path.strip_prefix(fence)
        && let Ok(base) = fs::canonicalize(fence)
    {
        return (base, rest.to_path_buf());
    }
    (
        PathBuf::from("/"),
        path.strip_prefix("/").unwrap_or(path).to_path_buf(),
    )
}

/// The identity of the regular file at `path`, reached from [`split_at_fence`]'s base one component at a time without
/// following a link: a link anywhere below the base (a swapped bundle, a linked executable) is an error, never
/// followed. The mutation check (never in a normal build): links are followed, as `fs::metadata` does;
/// `a_bundle_swapped_for_a_link_after_the_gate_is_a_stop` must fail.
fn identity_without_links(path: &Path) -> io::Result<(u32, u32, u64)> {
    if cfg!(mutant_images_follow_bundle) {
        return identity(path);
    }
    let (base, rest) = split_at_fence(path);
    let mut dir = File::open(&base)?;
    let mut parts = rest.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(part) = part else {
            return Err(invalid(format!("not a plain path: {}", path.display())));
        };
        let name = CString::new(part.as_bytes()).map_err(|_| invalid("NUL in a bundle path"))?;
        // SAFETY: dir is owned and open, and name is a live NUL-terminated single component. O_PATH reads no
        // contents; O_NOFOLLOW opens a link itself, never its target.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful open transferred ownership of this new descriptor.
        let child = unsafe { File::from_raw_fd(fd) };
        let metadata = child.metadata()?;
        if parts.peek().is_none() {
            if !metadata.is_file() {
                return Err(invalid(format!("not a regular file: {}", path.display())));
            }
            let dev = metadata.dev();
            return Ok((libc::major(dev), libc::minor(dev), metadata.ino()));
        }
        if !metadata.is_dir() {
            return Err(invalid(format!(
                "a link or a file inside the bundle path: {}",
                path.display()
            )));
        }
        dir = child;
    }
    Err(invalid("an empty bundle path"))
}

/// Whether the bundle's executable (`Contents/x86_64-linux/<name>.so`) is among `images`, by the file's identity
/// (device and inode), never by its path's text (the kernel reports a mapping's canonical path, which differs from
/// the bundle's when an ancestor of the fence is a link). The identity is taken without following any link below the
/// fence, so a bundle or executable swapped for a link is not found. The mutation check (never in a normal build):
/// any list holds it; `the_bundle_executable_is_found_by_identity_not_by_path` must fail.
pub(crate) fn bundle_executable(bundle: &Path, images: &[Image]) -> bool {
    if cfg!(mutant_images_any_executable) {
        return true;
    }
    let Some(stem) = bundle.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let executable = bundle
        .join("Contents/x86_64-linux")
        .join(format!("{stem}.so"));
    let Ok(expected) = identity_without_links(&executable) else {
        return false;
    };
    images.iter().any(|image| image.backing == Some(expected))
}

/// `path` as image paths are reported, for comparing them: the kernel reports canonical paths, so the fence's
/// canonical form joined with the gate-checked rest ([`split_at_fence`]). Nothing below the fence is resolved: a
/// bundle swapped for a link after the gate keeps its own path here, so what the link points at is never "inside".
/// The mutation check (never in a normal build) resolves the whole path; the swap test must fail.
pub(crate) fn as_reported(path: &Path) -> PathBuf {
    if cfg!(mutant_images_follow_bundle) {
        return fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    }
    let (base, rest) = split_at_fence(path);
    if rest.as_os_str().is_empty() {
        base
    } else {
        base.join(rest)
    }
}

pub(crate) fn recorder_paths() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target.noindex/tmp")
            .join(format!("images-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // A plain path: the bundle walk refuses `..`.
        dir.canonicalize().unwrap()
    }

    #[test]
    fn a_maps_row_is_read_and_a_malformed_one_refused() {
        let row = "7f1c2a000000-7f1c2a028000 r-xp 00028000 fd:01 1234567                    /usr/lib/x86_64-linux-gnu/libc.so.6";
        let m = map_line(row).expect("a real row");
        assert_eq!((m.start, m.end), (0x7f1c_2a00_0000, 0x7f1c_2a02_8000));
        assert!(m.executable);
        assert_eq!(m.device, (0xfd, 0x01));
        assert_eq!(m.inode, 1_234_567);
        assert_eq!(m.path, "/usr/lib/x86_64-linux-gnu/libc.so.6");
        let anon = map_line("7ffd1000-7ffd2000 rw-p 00000000 00:00 0").expect("an anonymous row");
        assert!(!anon.executable && anon.inode == 0 && anon.path.is_empty());
        for bad in [
            "",
            "7f00-7e00 r-xp 00000000 fd:01 1 /x",
            "zz-7e00 r-xp 00000000 fd:01 1 /x",
            "7f00-7f10 rwq 00000000 fd:01 1 /x",
            "7f00-7f10 r-xp 00000000 fd01 1 /x",
            "7f00-7f10 r-xp 00000000 fd:01 x /x",
        ] {
            assert!(map_line(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn an_ambiguous_backing_is_refused() {
        let row = |path: &'static str, inode: u64| Mapping {
            start: 0x1000,
            end: 0x2000,
            executable: true,
            device: (8, 1),
            inode,
            path,
        };
        assert!(image(&row("/usr/lib/libx.so", 7)).is_ok());
        for (path, inode) in [
            ("/usr/lib/libx.so", 0),
            ("/usr/lib/libx.so (deleted)", 7),
            ("/usr/lib/a\\012b.so", 7),
            ("/usr/lib/../lib/libx.so", 7),
            ("usr/lib/libx.so", 7),
        ] {
            assert!(image(&row(path, inode)).is_err(), "{path} {inode}");
        }
    }

    #[test]
    fn the_snapshot_holds_this_binary_and_libc() {
        let images = snapshot().expect("observe the loaded images");
        let me = std::env::current_exe().unwrap().canonicalize().unwrap();
        assert!(
            images
                .iter()
                .any(|i| Path::new(&i.path) == me && i.backing.is_some()),
            "{images:?}"
        );
        let libc = images
            .iter()
            .find(|i| {
                Path::new(&i.path)
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("libc.so"))
            })
            .expect("libc is loaded");
        assert!(trusted_system(libc), "{libc:?}");
        assert!(is_system_image(Path::new(&libc.path)), "{libc:?}");
    }

    #[test]
    fn a_user_owned_file_is_never_trusted() {
        let dir = scratch("user");
        fs::write(dir.join("libx.so"), b"x").unwrap();
        assert!(!walk_trusted(File::open(&dir).unwrap(), Path::new("libx.so"), None).unwrap());
        assert!(!is_system_image(&dir.join("libx.so")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_symlinked_system_root_is_not_trusted() {
        let libc = snapshot()
            .unwrap()
            .into_iter()
            .find(|i| {
                Path::new(&i.path)
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("libc.so"))
            })
            .expect("libc is loaded");
        let real = Path::new(&libc.path);
        let suffix = real
            .strip_prefix("/usr")
            .expect("the kernel reports libc under /usr");
        let short = Path::new("/").join(suffix);
        let link = fs::symlink_metadata(Path::new("/").join(suffix.components().next().unwrap()));
        assert!(
            link.as_ref().is_ok_and(|m| m.file_type().is_symlink()),
            "this test needs a merged-/usr system ({} as a link): {link:?}",
            short.display()
        );
        assert!(is_system_image(real));
        assert!(
            !is_system_image(&short),
            "{} is reached through a link",
            short.display()
        );
    }

    #[test]
    fn the_bundle_executable_is_found_by_identity_not_by_path() {
        let dir = scratch("bundle");
        let bundle = dir.join("Gain.vst3");
        let so = bundle.join("Contents/x86_64-linux");
        fs::create_dir_all(&so).unwrap();
        fs::write(so.join("Gain.so"), b"x").unwrap();
        let id = identity(&so.join("Gain.so")).unwrap();
        let other = identity(&dir).unwrap();
        let named = |path: &str, backing| Image {
            path: path.into(),
            backing,
        };
        assert!(bundle_executable(
            &bundle,
            &[named("/elsewhere/canonical/Gain.so", Some(id))]
        ));
        assert!(!bundle_executable(
            &bundle,
            &[named(so.join("Gain.so").to_str().unwrap(), Some(other))]
        ));
        assert!(!bundle_executable(&bundle, &[]));
        // A linked executable is never followed: not found, even with its target's identity loaded.
        fs::rename(so.join("Gain.so"), so.join("Gain.so.1")).unwrap();
        std::os::unix::fs::symlink("Gain.so.1", so.join("Gain.so")).unwrap();
        assert!(!bundle_executable(
            &bundle,
            &[named("/elsewhere/canonical/Gain.so.1", Some(id))]
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
