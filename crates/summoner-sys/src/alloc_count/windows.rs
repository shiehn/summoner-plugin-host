//! Windows: the allocation counter is a dylib injected on macOS; Windows has no such library, so no symbol is ever
//! found and the counter reports itself absent ([`super::arm`] false, [`super::disarm`] none), as when it is not
//! injected.
use std::ffi::c_void;

pub(super) fn symbol(_name: &std::ffi::CStr) -> Option<*mut c_void> {
    None
}
