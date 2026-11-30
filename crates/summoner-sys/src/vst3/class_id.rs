//! Class IDs are canonical above the Rust FFI boundary. The shim uses the SDK's native bytes.

#[cfg(unix)]
#[path = "class_id/unix.rs"]
mod os;
#[cfg(windows)]
#[path = "class_id/windows.rs"]
mod os;

/// The canonical class ID from the SDK's native byte order.
pub(super) fn from_sdk(cid: [u8; 16]) -> [u8; 16] {
    os::from_sdk(cid)
}

/// The native SDK bytes for a canonical class ID.
pub(super) fn to_sdk(cid: &[u8; 16]) -> [u8; 16] {
    os::to_sdk(cid)
}
