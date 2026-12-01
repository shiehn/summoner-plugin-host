use std::io::{self, Read};

/// How much of the file is read for its headers: the DOS header points at the PE header, which a normal image keeps
/// in its first page.
const HEAD: usize = 4096;

/// The first bytes of a file name an x86-64 DLL in the 64-bit PE format: the `MZ` DOS header, whose `e_lfanew` (offset 0x3c) points at
/// `PE\0\0`, a COFF header with `Machine` IMAGE_FILE_MACHINE_AMD64 (0x8664) and the IMAGE_FILE_DLL characteristic
/// (0x2000), and an optional header whose magic is the 64-bit one (0x20b). The mutation checks (never in a normal build) accept
/// any machine or any image type; `a_pe_header_is_judged_by_machine_type_and_magic` must fail under each.
fn x86_64_dll(head: &[u8]) -> bool {
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?))
    };
    let u32_at = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?))
    };
    let check = || -> Option<bool> {
        if head.get(..2)? != b"MZ" {
            return Some(false);
        }
        let pe = usize::try_from(u32_at(0x3c)?).ok()?;
        if head.get(pe..pe + 4)? != b"PE\0\0" {
            return Some(false);
        }
        let machine = u16_at(pe + 4)?;
        let characteristics = u16_at(pe + 22)?;
        let magic = u16_at(pe + 24)?;
        Some(
            (cfg!(mutant_pe_any_machine) || machine == 0x8664)
                && (cfg!(mutant_pe_any_type) || characteristics & 0x2000 != 0)
                && magic == 0x20b,
        )
    };
    check().unwrap_or(false)
}

/// Checks the executable of a VST3 bundle already admitted by the bundle fence: `Contents\x86_64-win\<name>.vst3`
/// must be an x86-64 DLL in the 64-bit PE format. Nothing is loaded.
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
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "VST3 bundle has no executable name",
            )
        })?;
    Ok(bundle.join("Contents").join("x86_64-win").join(name))
}

fn check_file(path: &std::path::Path) -> io::Result<()> {
    let mut head = Vec::with_capacity(HEAD);
    std::fs::File::open(path)?
        .take(HEAD as u64)
        .read_to_end(&mut head)?;
    if !x86_64_dll(&head) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not an x86-64 DLL in the 64-bit PE format; nothing loaded",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal image head: the DOS header pointing at offset 0x80, then the PE signature and COFF header.
    fn image(machine: u16, characteristics: u16, magic: u16) -> Vec<u8> {
        let mut h = vec![0u8; 0x80 + 26];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        h[0x96..0x98].copy_from_slice(&characteristics.to_le_bytes());
        h[0x98..0x9a].copy_from_slice(&magic.to_le_bytes());
        h
    }

    #[test]
    fn a_pe_header_is_judged_by_machine_type_and_magic() {
        assert!(x86_64_dll(&image(0x8664, 0x2022, 0x20b)), "x86-64 DLL");
        assert!(!x86_64_dll(&image(0xaa64, 0x2022, 0x20b)), "arm64");
        assert!(
            !x86_64_dll(&image(0x014c, 0x2102, 0x10b)),
            "a 32-bit x86 DLL"
        );
        assert!(!x86_64_dll(&image(0x8664, 0x0022, 0x20b)), "an EXE");
        assert!(
            !x86_64_dll(&image(0x8664, 0x2022, 0x10b)),
            "the 32-bit magic"
        );
        let mut not_mz = image(0x8664, 0x2022, 0x20b);
        not_mz[0] = b'X';
        assert!(!x86_64_dll(&not_mz), "no MZ");
        let mut off_end = image(0x8664, 0x2022, 0x20b);
        off_end[0x3c..0x40].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
        assert!(!x86_64_dll(&off_end), "e_lfanew past the end");
        assert!(!x86_64_dll(&image(0x8664, 0x2022, 0x20b)[..0x90]), "short");
    }

    #[test]
    fn the_bundles_dll_is_read_and_a_short_or_missing_one_refused() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap()
            .join("target.noindex")
            .join("tmp")
            .join(format!("pe-{}", std::process::id()));
        let bundle = dir.join("Gain.vst3");
        let dll = executable(&bundle).unwrap();
        assert!(dll.ends_with(r"Gain.vst3\Contents\x86_64-win\Gain.vst3"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
        assert_eq!(
            check_file(&dll).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::fs::write(&dll, &image(0x8664, 0x2022, 0x20b)[..0x40]).unwrap();
        assert_eq!(
            check_file(&dll).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::write(&dll, image(0x8664, 0x0022, 0x20b)).unwrap();
        assert_eq!(
            check_file(&dll).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        std::fs::write(&dll, image(0x8664, 0x2022, 0x20b)).unwrap();
        check_file(&dll).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
