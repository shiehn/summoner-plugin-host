use super::Error;

pub(super) fn other_status(status: i32) -> Error {
    const UNSUPPORTED: i32 = 4;
    if status == UNSUPPORTED {
        Error::Unsupported
    } else {
        Error::Failed(String::new())
    }
}

/// Checks the executable of a VST3 bundle already admitted by the bundle fence.
pub fn check_elf(bundle: &crate::bundle::Bundle) -> std::io::Result<()> {
    use std::io::{self, Read};
    if bundle.format() != crate::bundle::Format::Vst3 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "expected a VST3 bundle",
        ));
    }
    let name = bundle
        .path()
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "VST3 bundle has no executable name",
            )
        })?;
    let executable = bundle
        .path()
        .join("Contents/x86_64-linux")
        .join(format!("{name}.so"));
    let mut file = std::fs::File::open(executable)?;
    let mut head = [0; 20];
    file.read_exact(&mut head)?;
    if head[..7] != *b"\x7fELF\x02\x01\x01"
        || u16::from_le_bytes([head[16], head[17]]) != 3
        || u16::from_le_bytes([head[18], head[19]]) != 62
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a little-endian x86-64 ELF shared object; nothing loaded",
        ));
    }
    Ok(())
}
