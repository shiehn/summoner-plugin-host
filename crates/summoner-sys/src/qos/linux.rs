use super::Qos;
use std::io;

pub(super) fn current() -> io::Result<(Qos, i32)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Linux has no Darwin thread QoS class",
    ))
}
