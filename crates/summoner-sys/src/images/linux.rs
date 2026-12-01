use super::Image;
use std::ffi::{CStr, CString, c_int, c_void};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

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

pub(super) fn snapshot() -> io::Result<Vec<Image>> {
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

fn trusted_mode(value: &fs::Metadata) -> bool {
    value.uid() == 0 && value.mode() & 0o022 == 0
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

fn system_path(path: &Path, observed: Option<(u32, u32, u64)>) -> io::Result<bool> {
    if path
        .to_str()
        .and_then(crate::bundle::lexical_segments)
        .is_none()
    {
        return Ok(false);
    }
    let inside = ["/usr/lib", "/lib"].iter().any(|root| {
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

pub(crate) fn bundle_executable(bundle: &Path, images: &[Image]) -> bool {
    let Some(stem) = bundle.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let executable = bundle
        .join("Contents/x86_64-linux")
        .join(format!("{stem}.so"));
    images
        .iter()
        .any(|image| image.backing.is_some() && Path::new(&image.path) == executable)
}

pub(crate) fn recorder_paths() -> Vec<String> {
    Vec::new()
}
