use std::io::{self, Read};

/// The first 20 bytes of an ELF file name a little-endian x86-64 shared object: `\x7fELF`, ELFCLASS64, ELFDATA2LSB,
/// EV_CURRENT, `e_type` ET_DYN (3) and `e_machine` EM_X86_64 (62). The mutation checks (never in a normal build)
/// accept any machine or any type; `an_elf_header_is_judged_by_class_order_type_and_machine` must fail under each.
fn x86_64_shared_object(head: &[u8; 20]) -> bool {
    let e_type = u16::from_le_bytes([head[16], head[17]]);
    let e_machine = u16::from_le_bytes([head[18], head[19]]);
    head[..7] == *b"\x7fELF\x02\x01\x01"
        && (cfg!(mutant_elf_any_type) || e_type == 3)
        && (cfg!(mutant_elf_any_machine) || e_machine == 62)
}

/// Checks the executable of a VST3 bundle already admitted by the bundle fence: `Contents/x86_64-linux/<name>.so`
/// must be a little-endian x86-64 ELF shared object. Nothing is loaded.
pub(super) fn check_executable(bundle: &crate::bundle::Bundle) -> io::Result<()> {
    if bundle.format() != crate::bundle::Format::Vst3 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "expected a VST3 bundle",
        ));
    }
    check_file(&executable(bundle.path())?)
}

fn executable(bundle: &std::path::Path) -> io::Result<std::path::PathBuf> {
    let name = bundle
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "VST3 bundle has no executable name",
            )
        })?;
    Ok(bundle
        .join("Contents/x86_64-linux")
        .join(format!("{name}.so")))
}

/// The executable's first bytes, read only from a regular file: it is opened non-blocking (a FIFO in its place would
/// otherwise block the open until the scan's deadline) and refused unless the opened file is a regular one. Mutation
/// `mutant_elf_check_any_file`: any file is read (a FIFO blocks).
fn check_file(path: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(if cfg!(mutant_elf_check_any_file) {
            0
        } else {
            libc::O_NONBLOCK
        })
        .open(path)?;
    if !cfg!(mutant_elf_check_any_file) && !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the executable is not a regular file; nothing read",
        ));
    }
    let mut head = [0; 20];
    file.read_exact(&mut head)?;
    if !x86_64_shared_object(&head) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a little-endian x86-64 ELF shared object; nothing loaded",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A FIFO in the executable's place is refused at once, not read (opening it for reading would block until a
    /// writer came, past the scan's deadline). Mutation `mutant_elf_check_any_file` must fail this (it times out).
    #[test]
    fn a_fifo_in_the_executables_place_is_refused_without_blocking() {
        let dir = std::env::temp_dir().join(format!("elf-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("plugin.so");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path in a fresh directory of our own; mkfifo only reads it.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = tx.send(check_file(&path).map_err(|e| e.kind()));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the check blocked on the FIFO");
        assert_eq!(got, Err(io::ErrorKind::InvalidInput));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn header(class: u8, data: u8, e_type: u16, e_machine: u16) -> [u8; 20] {
        let mut h = [0u8; 20];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = class;
        h[5] = data;
        h[6] = 1;
        h[16..18].copy_from_slice(&e_type.to_le_bytes());
        h[18..20].copy_from_slice(&e_machine.to_le_bytes());
        h
    }

    #[test]
    fn an_elf_header_is_judged_by_class_order_type_and_machine() {
        assert!(x86_64_shared_object(&header(2, 1, 3, 62)), "x86-64 ET_DYN");
        assert!(!x86_64_shared_object(&header(1, 1, 3, 62)), "ELFCLASS32");
        assert!(!x86_64_shared_object(&header(2, 2, 3, 62)), "big-endian");
        assert!(!x86_64_shared_object(&header(2, 1, 3, 183)), "aarch64");
        assert!(!x86_64_shared_object(&header(2, 1, 2, 62)), "ET_EXEC");
        let mut not_elf = header(2, 1, 3, 62);
        not_elf[1] = b'X';
        assert!(!x86_64_shared_object(&not_elf), "no ELF magic");
    }

    #[test]
    fn the_bundles_so_is_read_and_a_short_or_missing_one_refused() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target.noindex/tmp")
            .join(format!("elf-{}", std::process::id()));
        let bundle = dir.join("Gain.vst3");
        let so = executable(&bundle).unwrap();
        assert!(so.ends_with("Gain.vst3/Contents/x86_64-linux/Gain.so"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(so.parent().unwrap()).unwrap();
        assert_eq!(check_file(&so).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::write(&so, &header(2, 1, 3, 62)[..12]).unwrap();
        assert_eq!(
            check_file(&so).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        std::fs::write(&so, header(2, 1, 2, 62)).unwrap();
        assert_eq!(
            check_file(&so).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::write(&so, header(2, 1, 3, 62)).unwrap();
        check_file(&so).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
