use crate::Reason;
use std::io;
use std::sync::Arc;
use summoner_proc::Plugin;
use summoner_proto::plugin::ScanClass;
use summoner_sys::bundle::{Bundle, Format};

fn unsupported_au() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Audio Unit v2 is unavailable on Windows",
    )
}

pub(super) fn discover_au(_bundle: &Bundle) -> Result<Vec<ScanClass>, String> {
    Err(unsupported_au().to_string())
}

pub(super) fn load_au(
    _name: &str,
    _path: &str,
    _codes: [u32; 3],
    _channels: u32,
) -> Result<Arc<dyn Plugin>, String> {
    Err(unsupported_au().to_string())
}

pub(super) fn check_arch(bundle: &Bundle) -> Result<(), (Reason, String)> {
    if bundle.format() != Format::Vst3 {
        return Err((Reason::NotFound, unsupported_au().to_string()));
    }
    summoner_sys::vst3::check_executable(bundle).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => {
            (Reason::Arch, error.to_string())
        }
        _ => (Reason::NotFound, format!("no executable: {error}")),
    })
}
