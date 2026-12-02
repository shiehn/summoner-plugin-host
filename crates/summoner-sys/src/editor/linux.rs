//! Headless editor boundary: Linux, and Windows until its editor windows exist (every call answers `Unsupported`).
use std::ffi::{c_int, c_void};

/// An editor is not implemented on this platform.
pub enum Editor {}

/// A native plugin editor window.
#[derive(Debug)]
pub enum Window {}

/// A user-resize callback.
pub type ResizeHook = unsafe extern "C" fn(*mut c_void, c_int, *mut f64, *mut f64) -> c_int;

/// Why a native editor operation could not run.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Native plugin editing is unavailable.
    Unsupported,
}

/// The native editor loader has no library path on this platform.
pub fn dylib_path() -> Result<String, Error> {
    Err(Error::Unsupported)
}

impl Window {
    /// An editor window is unavailable on this platform.
    pub fn content_view(&self, _ed: &Editor) -> usize {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn handle(&self) -> usize {
        match *self {}
    }
}

impl Editor {
    /// An editor library is unavailable on this platform.
    pub fn load() -> Result<Editor, Error> {
        Err(Error::Unsupported)
    }

    /// An editor library is unavailable on this platform.
    pub fn load_from(_path: impl AsRef<std::path::Path>) -> Result<Editor, Error> {
        Err(Error::Unsupported)
    }

    /// An editor window is unavailable on this platform.
    pub fn pump(&self, _seconds: f64) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn open(&self, _w: f64, _h: f64, _resizable: bool, _title: &str) -> Result<Window, Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn open_au(&self, _unit: usize, _title: &str) -> Result<(Window, bool), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn show(&self, _w: &Window) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn set_size(&self, _w: &Window, _width: f64, _height: f64) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn size(&self, _w: &Window) -> Result<(f64, f64), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn set_hook(&self, _w: &Window, _hook: Option<ResizeHook>, _ctx: usize) {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn set_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, f64, f64) -> c_int {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn get_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64) -> c_int {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn take_close(&self, _w: &Window) -> bool {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn perform_close(&self, _w: &Window) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn front(&self, _w: &Window) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn is_front(&self, _w: &Window) -> bool {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn minimize(&self, _w: &Window) -> bool {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn set_activate(&self, _on: bool) {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn took_input(&self, _w: &Window) -> bool {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn post_click(&self, _w: &Window, _title_bar: bool) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn close(&self, _w: Window) -> Result<(), Error> {
        match *self {}
    }

    /// An editor window is unavailable on this platform.
    pub fn count(&self) -> u32 {
        match *self {}
    }
}
