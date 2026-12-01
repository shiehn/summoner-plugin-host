//! Windows: there are no QoS classes (a thread's placement is its priority and its multimedia class, which the scan
//! child's placement sets elsewhere): reading one is `Unsupported`, never a made-up class.
use super::Qos;

pub(super) fn current() -> std::io::Result<(Qos, i32)> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "a thread has no QoS class on Windows",
    ))
}

#[cfg(test)]
mod tests {
    /// Reading a class is Unsupported on Windows, never a class.
    #[test]
    fn a_qos_class_is_unsupported_on_windows() {
        let e = super::super::current().unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
    }
}
