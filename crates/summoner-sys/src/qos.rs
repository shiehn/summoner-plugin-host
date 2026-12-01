//! The platform implementation is selected at the boundary.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// A thread's QoS class (`qos_class_t`, `sys/qos.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Qos {
    /// `QOS_CLASS_USER_INTERACTIVE` (0x21).
    UserInteractive,
    /// `QOS_CLASS_USER_INITIATED` (0x19).
    UserInitiated,
    /// `QOS_CLASS_DEFAULT` (0x15).
    Default,
    /// `QOS_CLASS_UTILITY` (0x11).
    Utility,
    /// `QOS_CLASS_BACKGROUND` (0x09).
    Background,
    /// `QOS_CLASS_UNSPECIFIED` (0x00).
    Unspecified,
    /// A value outside `sys/qos.h`'s list (never seen; kept, never guessed).
    Other(u32),
}

/// Reads the calling thread's QoS class on platforms that expose it.
pub fn current() -> std::io::Result<(Qos, i32)> {
    platform_current()
}

#[cfg(target_os = "linux")]
use linux::current as platform_current;
#[cfg(target_os = "macos")]
use macos::current as platform_current;
#[cfg(windows)]
use windows::current as platform_current;
