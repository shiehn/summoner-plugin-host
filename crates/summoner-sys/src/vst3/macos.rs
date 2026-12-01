use std::io;

/// macOS has no executable check here: the probe checks a bundle's Mach-O slices itself (`summoner-probe`'s
/// architecture check). A typed `Unsupported`, never a made-up success.
pub(super) fn check_executable(_bundle: &crate::bundle::Bundle) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "macOS checks a bundle's Mach-O slices in the probe",
    ))
}
