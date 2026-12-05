//! The plugin editor windows on Windows: one top-level window per editor, created and pumped on the thread that loads
//! the [`Editor`] (the child's message thread, the plugin controller's thread), with `windows-sys` directly: no
//! library of its own to load, so [`dylib_path`] is empty and [`Editor::load_from`] ignores its path.
//!
//! - A window is always on top (`WS_EX_TOPMOST`), like the macOS floating window, and owned by no other window.
//! - The close button only records the request ([`Editor::take_close`]): the window stays until the host has removed
//!   the plugin's view and calls [`Editor::close`], the same ordered close as macOS.
//! - A user resize asks the plugin first (the resize hook's phase 0 on `WM_SIZING`), then tells it (phase 1 on each
//!   `WM_SIZE` of that move/size loop); a plugin's own resize goes through [`Editor::set_size_fn`].
//! - Modal loops (the window move/size loop, a plugin's popup menu, a dialog) run their own message loop, so the
//!   host's op loop waits while one runs, as on macOS: no op runs inside one (that would re-enter a plugin's code from
//!   inside its own call), and the host's status record names the plugin while the wait lasts.
//! - [`Editor::load_from`] refuses, with the reason, a process with no interactive desktop (a service, session 0) and
//!   one whose job forbids what a window needs (other processes' window handles, desktops, global atoms).
//! - The process stays DPI-unaware: the system scales an editor's pixels on a high-DPI display.
//!
//! Main thread only: [`Editor`] is neither `Send` nor `Sync`, and every window belongs to the thread that loaded it.
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::marker::PhantomData;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::COLOR_WINDOW;
use windows_sys::Win32::System::JobObjects::{
    IsProcessInJob, JOB_OBJECT_UILIMIT_DESKTOP, JOB_OBJECT_UILIMIT_GLOBALATOMS,
    JOB_OBJECT_UILIMIT_HANDLES, JOBOBJECT_BASIC_UI_RESTRICTIONS, JobObjectBasicUIRestrictions,
    QueryInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// A user-resize hook, as the window calls it: phase 0 asks (it may change `*w`, `*h`; nonzero allows), phase 1 tells.
pub type ResizeHook =
    unsafe extern "C" fn(ctx: *mut c_void, phase: c_int, w: *mut f64, h: *mut f64) -> c_int;

/// The window class's name (UTF-16, NUL-terminated).
const CLASS: &[u16] = &[
    b'S' as u16,
    b'u' as u16,
    b'm' as u16,
    b'm' as u16,
    b'o' as u16,
    b'n' as u16,
    b'e' as u16,
    b'r' as u16,
    b'E' as u16,
    b'd' as u16,
    b'i' as u16,
    b't' as u16,
    b'o' as u16,
    b'r' as u16,
    0,
];

/// The registered class's atom (registered once per process, by the first [`Editor::load_from`]).
static ATOM: OnceLock<Result<u16, u32>> = OnceLock::new();

thread_local! {
    /// This thread's open windows.
    static COUNT: Cell<u32> = const { Cell::new(0) };
    /// Whether windows are activated (brought to the foreground) when shown.
    static ACTIVATE: Cell<bool> = const { Cell::new(true) };
    /// The state the last WM_NCCREATE took (so a failed create knows whether its box was handed over).
    static TAKEN: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };
}

/// One window's state, owned by the window (`GWLP_USERDATA`; freed at `WM_NCDESTROY`).
struct State {
    close_asked: Cell<bool>,
    took_input: Cell<bool>,
    sizing: Cell<bool>,
    hook: Cell<Option<(ResizeHook, usize)>>,
}

/// The window library: nothing to load on Windows (the backend is in this crate). Main thread only.
pub struct Editor {
    _main_thread_only: PhantomData<*const Cell<()>>,
}

/// One editor window. Closed by [`Editor::close`]; dropping it without closing leaks the window (never freed twice).
#[derive(Debug)]
pub struct Window(HWND);

impl Window {
    /// The window itself (an `HWND`): a plugin's view attaches to its client area; valid while the window is open.
    pub fn content_view(&self, _ed: &Editor) -> usize {
        self.0 as usize
    }

    /// The window's handle, as the size functions take it.
    pub fn handle(&self) -> usize {
        self.0 as usize
    }
}

/// Why an editor call failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The window class could not be registered (the Win32 error).
    Load(String),
    /// A window call failed (the Win32 error, or -1).
    Failed(i32),
    /// Not on this platform (an AU window).
    Unsupported,
}

/// There is no editor library on Windows: an empty path, which [`Editor::load_from`] ignores.
pub fn dylib_path() -> Result<String, Error> {
    Ok(String::new())
}

fn last_error() -> Error {
    // SAFETY: GetLastError has no preconditions.
    Error::Failed(unsafe { GetLastError() } as i32)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A window station's flags (`None`: they could not be read): an editor needs a visible one, an interactive desktop.
fn station_refusal(flags: Option<u32>) -> Result<(), Error> {
    match flags {
        None => Err(Error::Load(
            "no interactive desktop: this process's window station could not be read".into(),
        )),
        Some(f) if f & wm::WSF_VISIBLE as u32 == 0 && !cfg!(mutant_editor_desktop_unchecked) => Err(Error::Load(
            "no interactive desktop: this process's window station is not visible (a service, or session 0)".into(),
        )),
        Some(_) => Ok(()),
    }
}

/// The job UI limits that stop an editor window: other processes' window handles (the desktop's, the foreground
/// window's), desktops, and global atoms (window classes, clipboard formats, drag and drop).
const BLOCKING: [(u32, &str); 3] = [
    (JOB_OBJECT_UILIMIT_HANDLES, "HANDLES"),
    (JOB_OBJECT_UILIMIT_DESKTOP, "DESKTOP"),
    (JOB_OBJECT_UILIMIT_GLOBALATOMS, "GLOBALATOMS"),
];

/// A job's UI limits: refused, each blocking one named, if any of [`BLOCKING`] is set.
fn ui_limit_refusal(limits: u32) -> Result<(), Error> {
    let named: Vec<&str> = BLOCKING
        .iter()
        .filter(|(bit, _)| limits & bit != 0)
        .map(|(_, name)| *name)
        .collect();
    if named.is_empty() || cfg!(mutant_editor_ui_limits_ignored) {
        Ok(())
    } else {
        Err(Error::Load(format!(
            "this process's job forbids editor windows: JOB_OBJECT_UILIMIT_{}",
            named.join(", JOB_OBJECT_UILIMIT_")
        )))
    }
}

/// This process can show editor windows: an interactive desktop, and no job UI limit that stops them.
fn desktop_check() -> Result<(), Error> {
    // SAFETY: an all-zero USEROBJECTFLAGS is valid; it and `needed` are this function's own, of the sizes passed; the
    // process's window station handle is not closed (it is the process's, not a new one).
    let flags = unsafe {
        let mut f: USEROBJECTFLAGS = std::mem::zeroed();
        let mut needed = 0u32;
        let station = GetProcessWindowStation();
        (!station.is_null()
            && GetUserObjectInformationW(
                station,
                UOI_FLAGS,
                (&mut f as *mut USEROBJECTFLAGS).cast(),
                size_of::<USEROBJECTFLAGS>() as u32,
                &mut needed,
            ) != 0)
            .then_some(f.dwFlags)
    };
    station_refusal(flags)?;
    let mut in_job = 0;
    // SAFETY: this process's pseudo-handle; a null job asks about any job; `in_job` is this function's own.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) } == 0 {
        return Err(Error::Load(format!(
            "this process's job could not be read: {:?}",
            last_error()
        )));
    }
    if in_job == 0 {
        return Ok(());
    }
    let mut r = JOBOBJECT_BASIC_UI_RESTRICTIONS {
        UIRestrictionsClass: 0,
    };
    // SAFETY: a null job is this process's job; a live structure of the class's size, this function's own.
    let read = unsafe {
        QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectBasicUIRestrictions,
            (&mut r as *mut JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            std::ptr::null_mut(),
        )
    };
    if read == 0 {
        return Err(Error::Load(format!(
            "this process's job UI limits could not be read: {:?}",
            last_error()
        )));
    }
    ui_limit_refusal(r.UIRestrictionsClass)
}

/// Whether `hwnd` is a live window of this class.
fn is_ours(hwnd: HWND) -> bool {
    let Some(Ok(atom)) = ATOM.get() else {
        return false;
    };
    // SAFETY: IsWindow and GetClassLongPtrW accept any handle value; a stale or foreign handle answers 0 / another atom.
    !hwnd.is_null()
        && unsafe { wm::IsWindow(hwnd) } != 0
        && unsafe { wm::GetClassLongPtrW(hwnd, wm::GCW_ATOM) } == *atom as usize
}

/// The state of one of this class's windows (`is_ours` checked by the caller, or inside its window procedure).
fn state<'a>(hwnd: HWND) -> Option<&'a State> {
    // SAFETY: GWLP_USERDATA of this class's window holds its `State` (set at WM_NCCREATE, null after WM_NCDESTROY);
    // windows and their state live on this thread only, so no other thread frees it while the reference is used.
    let p = unsafe { wm::GetWindowLongPtrW(hwnd, wm::GWLP_USERDATA) } as *const State;
    // SAFETY: as above: null, or this window's live state.
    unsafe { p.as_ref() }
}

/// The frame around a client area: (left + right, top + bottom), for the window's styles.
fn frame(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: plain reads of a window's styles, and a RECT this function owns.
    unsafe {
        let style = wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32;
        let ex = wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32;
        wm::AdjustWindowRectEx(&mut r, style, 0, ex);
    }
    (r.right - r.left, r.bottom - r.top)
}

fn client_size(hwnd: HWND) -> Option<(f64, f64)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a RECT this function owns; a stale handle fails.
    (unsafe { wm::GetClientRect(hwnd, &mut r) } != 0)
        .then(|| (f64::from(r.right - r.left), f64::from(r.bottom - r.top)))
}

fn set_client_size(hwnd: HWND, w: f64, h: f64) -> bool {
    let (fw, fh) = frame(hwnd);
    let (w, h) = (w.round() as i32, h.round() as i32);
    // SAFETY: SetWindowPos on a window of this thread; size only.
    unsafe {
        wm::SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            w.max(1) + fw,
            h.max(1) + fh,
            wm::SWP_NOMOVE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
        ) != 0
    }
}

/// The window's set-size function, as a plugin's resize request reaches it: `window` is [`Window::handle`].
unsafe extern "C" fn set_size_c(window: *mut c_void, w: f64, h: f64) -> c_int {
    let hwnd = window as HWND;
    if !is_ours(hwnd) || !w.is_finite() || !h.is_finite() {
        return -1;
    }
    if set_client_size(hwnd, w, h) { 0 } else { -1 }
}

/// The window's get-size function (its client area).
unsafe extern "C" fn get_size_c(window: *mut c_void, w: *mut f64, h: *mut f64) -> c_int {
    let hwnd = window as HWND;
    if !is_ours(hwnd) || w.is_null() || h.is_null() {
        return -1;
    }
    match client_size(hwnd) {
        Some((cw, ch)) => {
            // SAFETY: both pointers checked non-null; the caller passes two writable doubles.
            unsafe {
                *w = cw;
                *h = ch;
            }
            0
        }
        None => -1,
    }
}

/// A user resize in progress: the hook asks (phase 0) for the client size the dragged frame gives, and the frame is
/// set to what it allows (the edges held still stay put).
fn sizing(hwnd: HWND, st: &State, edge: u32, r: &mut RECT) {
    let Some((hook, ctx)) = st.hook.get() else {
        return;
    };
    let (fw, fh) = frame(hwnd);
    let mut w = f64::from(r.right - r.left - fw);
    let mut h = f64::from(r.bottom - r.top - fh);
    // SAFETY: the hook and its context were set together by the host and stay valid while the window has them;
    // w and h are this function's own doubles.
    let allowed = unsafe { hook(ctx as *mut c_void, 0, &mut w, &mut h) } != 0;
    let (w, h) = if allowed && w.is_finite() && h.is_finite() {
        (w.round() as i32 + fw, h.round() as i32 + fh)
    } else {
        // Not allowed: the frame keeps its current size.
        let mut now = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: a RECT this function owns.
        unsafe { wm::GetWindowRect(hwnd, &mut now) };
        (now.right - now.left, now.bottom - now.top)
    };
    if matches!(edge, wm::WMSZ_LEFT | wm::WMSZ_TOPLEFT | wm::WMSZ_BOTTOMLEFT) {
        r.left = r.right - w;
    } else {
        r.right = r.left + w;
    }
    if matches!(edge, wm::WMSZ_TOP | wm::WMSZ_TOPLEFT | wm::WMSZ_TOPRIGHT) {
        r.top = r.bottom - h;
    } else {
        r.bottom = r.top + h;
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        wm::WM_NCCREATE => {
            // SAFETY: WM_NCCREATE's lParam is the CREATESTRUCTW whose lpCreateParams is the `State` `open` boxed.
            unsafe {
                let cs = lp as *const wm::CREATESTRUCTW;
                wm::SetWindowLongPtrW(hwnd, wm::GWLP_USERDATA, (*cs).lpCreateParams as isize);
                TAKEN.with(|t| t.set((*cs).lpCreateParams));
            }
            COUNT.with(|c| c.set(c.get() + 1));
        }
        wm::WM_NCDESTROY => {
            // SAFETY: this window's state, boxed by `open`; taken out here once, as the window ends.
            unsafe {
                let p = wm::SetWindowLongPtrW(hwnd, wm::GWLP_USERDATA, 0) as *mut State;
                if !p.is_null() {
                    drop(Box::from_raw(p));
                    COUNT.with(|c| c.set(c.get().saturating_sub(1)));
                }
            }
        }
        wm::WM_CLOSE => {
            // Recorded, never passed on: the host closes the view first, then the window.
            if let Some(st) = state(hwnd) {
                st.close_asked.set(true);
            }
            return 0;
        }
        wm::WM_ENTERSIZEMOVE => {
            if let Some(st) = state(hwnd) {
                st.sizing.set(true);
            }
        }
        wm::WM_EXITSIZEMOVE => {
            if let Some(st) = state(hwnd) {
                st.sizing.set(false);
            }
        }
        wm::WM_SIZING => {
            if let Some(st) = state(hwnd) {
                // SAFETY: WM_SIZING's lParam is the dragged frame's RECT, writable for this message.
                if let Some(r) = unsafe { (lp as *mut RECT).as_mut() } {
                    sizing(hwnd, st, wp as u32, r);
                }
            }
            return 1;
        }
        wm::WM_SIZE => {
            if let Some(st) = state(hwnd)
                && st.sizing.get()
                && let Some((hook, ctx)) = st.hook.get()
            {
                let mut w = f64::from((lp & 0xFFFF) as u16);
                let mut h = f64::from(((lp >> 16) & 0xFFFF) as u16);
                // SAFETY: as in `sizing`: the host's hook and context; this function's own doubles.
                unsafe { hook(ctx as *mut c_void, 1, &mut w, &mut h) };
            }
        }
        _ => {}
    }
    // SAFETY: the default procedure for every message not handled above.
    unsafe { wm::DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Whether a message is the user's mouse button, wheel or key input (pointer moves are not).
fn is_input(msg: u32) -> bool {
    (wm::WM_KEYFIRST..=wm::WM_KEYLAST).contains(&msg)
        || (wm::WM_LBUTTONDOWN..=wm::WM_MOUSELAST).contains(&msg)
}

/// The editor window a message's target belongs to: itself, its top-level ancestor, or that one's owner.
fn editor_of(hwnd: HWND) -> Option<HWND> {
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: GetAncestor accepts any handle value.
    let root = unsafe { wm::GetAncestor(hwnd, wm::GA_ROOT) };
    // SAFETY: as above.
    let owner = unsafe { wm::GetAncestor(hwnd, wm::GA_ROOTOWNER) };
    [root, owner].into_iter().find(|h| is_ours(*h))
}

impl Editor {
    /// Registers the window class (once per process); see [`Editor::load_from`].
    pub fn load() -> Result<Editor, Error> {
        Editor::load_from("")
    }

    /// Registers the window class (once per process). The path is ignored: there is no library to load on Windows.
    /// Refused, with the reason, without an interactive desktop or under a job UI limit that stops editor windows.
    pub fn load_from(_path: impl AsRef<std::path::Path>) -> Result<Editor, Error> {
        desktop_check()?;
        let atom = ATOM.get_or_init(|| {
            // SAFETY: the class structure is complete; CLASS is NUL-terminated and 'static; the module handle is this
            // executable's; IDC_ARROW is a system cursor.
            unsafe {
                let wc = wm::WNDCLASSEXW {
                    cbSize: size_of::<wm::WNDCLASSEXW>() as u32,
                    style: wm::CS_HREDRAW | wm::CS_VREDRAW,
                    lpfnWndProc: Some(wndproc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: GetModuleHandleW(std::ptr::null()),
                    hIcon: std::ptr::null_mut(),
                    hCursor: wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW),
                    hbrBackground: (COLOR_WINDOW + 1) as usize as _,
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: CLASS.as_ptr(),
                    hIconSm: std::ptr::null_mut(),
                };
                match wm::RegisterClassExW(&wc) {
                    0 => Err(GetLastError()),
                    atom => Ok(atom),
                }
            }
        });
        match atom {
            Ok(_) => Ok(Editor {
                _main_thread_only: PhantomData,
            }),
            Err(e) if *e == ERROR_CLASS_ALREADY_EXISTS => Err(Error::Load(
                "the editor window class is registered by another module".into(),
            )),
            Err(e) => Err(Error::Load(format!("RegisterClassExW: Win32 error {e}"))),
        }
    }

    /// Delivers this thread's window messages: every waiting one, then (for `seconds` > 0) any arriving until then.
    /// The user's input to an editor is noted for [`Editor::took_input`].
    pub fn pump(&self, seconds: f64) -> Result<(), Error> {
        let until = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
        loop {
            // SAFETY: an MSG this function owns; messages of this thread's windows, dispatched on this thread.
            unsafe {
                let mut m: wm::MSG = std::mem::zeroed();
                while wm::PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, wm::PM_REMOVE) != 0 {
                    if is_input(m.message)
                        && let Some(st) = editor_of(m.hwnd).and_then(state)
                    {
                        st.took_input.set(true);
                    }
                    wm::TranslateMessage(&m);
                    wm::DispatchMessageW(&m);
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            // SAFETY: no handles; waits for this thread's input queue or the timeout.
            unsafe {
                wm::MsgWaitForMultipleObjects(
                    0,
                    std::ptr::null(),
                    0,
                    left.as_millis().clamp(1, u128::from(u32::MAX - 1)) as u32,
                    wm::QS_ALLINPUT,
                );
            }
        }
    }

    /// Opens a hidden window with a `w` x `h` client area (shown by [`Editor::show`]).
    pub fn open(&self, w: f64, h: f64, resizable: bool, title: &str) -> Result<Window, Error> {
        if !w.is_finite() || !h.is_finite() {
            return Err(Error::Failed(-1));
        }
        let style = wm::WS_OVERLAPPED
            | wm::WS_CAPTION
            | wm::WS_SYSMENU
            | wm::WS_MINIMIZEBOX
            | wm::WS_CLIPCHILDREN
            | if resizable { wm::WS_THICKFRAME } else { 0 };
        let ex = wm::WS_EX_TOPMOST;
        let mut r = RECT {
            left: 0,
            top: 0,
            right: (w.round() as i32).max(1),
            bottom: (h.round() as i32).max(1),
        };
        let title = wide(title);
        TAKEN.with(|t| t.set(std::ptr::null()));
        let st = Box::into_raw(Box::new(State {
            close_asked: Cell::new(false),
            took_input: Cell::new(false),
            sizing: Cell::new(false),
            hook: Cell::new(None),
        }));
        // SAFETY: the class is registered (an `Editor` exists); title is NUL-terminated and outlives the call; `st` is
        // handed to the window at WM_NCCREATE and freed at its WM_NCDESTROY.
        let hwnd = unsafe {
            wm::AdjustWindowRectEx(&mut r, style, 0, ex);
            wm::CreateWindowExW(
                ex,
                CLASS.as_ptr(),
                title.as_ptr(),
                style,
                wm::CW_USEDEFAULT,
                wm::CW_USEDEFAULT,
                r.right - r.left,
                r.bottom - r.top,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                st as *const c_void,
            )
        };
        if hwnd.is_null() {
            let e = last_error();
            if TAKEN.with(Cell::get) != st as *const c_void {
                // SAFETY: no window took `st` (WM_NCCREATE never ran for it), so it is still this function's box.
                drop(unsafe { Box::from_raw(st) });
            }
            return Err(e);
        }
        Ok(Window(hwnd))
    }

    /// AU windows are macOS only.
    pub fn open_au(&self, _unit: usize, _title: &str) -> Result<(Window, bool), Error> {
        Err(Error::Unsupported)
    }

    /// Shows the window on top (activated unless [`Editor::set_activate`] turned that off).
    pub fn show(&self, w: &Window) -> Result<(), Error> {
        let activate = ACTIVATE.with(Cell::get);
        // SAFETY: a window of this thread.
        unsafe {
            wm::ShowWindow(
                w.0,
                if activate {
                    wm::SW_SHOWNORMAL
                } else {
                    wm::SW_SHOWNOACTIVATE
                },
            );
            if activate {
                wm::SetForegroundWindow(w.0);
            }
        }
        Ok(())
    }

    /// Sets the window's client area to `width` x `height`.
    pub fn set_size(&self, w: &Window, width: f64, height: f64) -> Result<(), Error> {
        // SAFETY: the window's own handle, as set_size_c takes it.
        match unsafe { set_size_c(w.0, width, height) } {
            0 => Ok(()),
            _ => Err(last_error()),
        }
    }

    /// The window's client area.
    pub fn size(&self, w: &Window) -> Result<(f64, f64), Error> {
        client_size(w.0).ok_or_else(last_error)
    }

    /// Sets (or clears, with `None`) the window's user-resize hook and its context.
    pub fn set_hook(&self, w: &Window, hook: Option<ResizeHook>, ctx: usize) {
        if let Some(st) = state(w.0) {
            st.hook.set(hook.map(|h| (h, ctx)));
        }
    }

    /// The set-size function, for a plugin's resize requests (its first argument is [`Window::handle`]).
    pub fn set_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, f64, f64) -> c_int {
        set_size_c
    }

    /// The get-size function (its first argument is [`Window::handle`]).
    pub fn get_size_fn(&self) -> unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64) -> c_int {
        get_size_c
    }

    /// Whether the window's close button was pressed since the last call (then cleared).
    pub fn take_close(&self, w: &Window) -> bool {
        state(w.0).is_some_and(|st| st.close_asked.replace(false))
    }

    /// Presses the window's close button (recorded for [`Editor::take_close`]; the window stays).
    pub fn perform_close(&self, w: &Window) -> Result<(), Error> {
        // SAFETY: a window of this thread; its procedure records WM_CLOSE.
        unsafe { wm::SendMessageW(w.0, wm::WM_CLOSE, 0, 0) };
        Ok(())
    }

    /// Brings the window to the front, restored if it was minimized.
    pub fn front(&self, w: &Window) -> Result<(), Error> {
        // SAFETY: a window of this thread.
        unsafe {
            if wm::IsIconic(w.0) != 0 {
                wm::ShowWindow(w.0, wm::SW_RESTORE);
            }
            wm::SetWindowPos(
                w.0,
                wm::HWND_TOPMOST,
                0,
                0,
                0,
                0,
                wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_SHOWWINDOW,
            );
            if ACTIVATE.with(Cell::get) {
                wm::SetForegroundWindow(w.0);
            }
        }
        Ok(())
    }

    /// Whether the window is on screen and not minimized (always on top, so in front of every ordinary window).
    pub fn is_front(&self, w: &Window) -> bool {
        // SAFETY: plain reads of a window of this thread.
        unsafe { wm::IsWindowVisible(w.0) != 0 && wm::IsIconic(w.0) == 0 }
    }

    /// Minimizes the window; whether it is minimized now.
    pub fn minimize(&self, w: &Window) -> bool {
        // SAFETY: a window of this thread.
        unsafe {
            wm::ShowWindow(w.0, wm::SW_MINIMIZE);
            wm::IsIconic(w.0) != 0
        }
    }

    /// Whether windows are brought to the foreground when shown or fronted.
    pub fn set_activate(&self, on: bool) {
        ACTIVATE.with(|a| a.set(on));
    }

    /// Whether the user sent the window (or a window inside or owned by it) a mouse button, wheel or key event.
    pub fn took_input(&self, w: &Window) -> bool {
        state(w.0).is_some_and(|st| st.took_input.get())
    }

    /// Posts a left click: at the client area's centre, or (`title_bar`) a title-bar button release, which is not the
    /// view's input. Delivered by the next [`Editor::pump`].
    pub fn post_click(&self, w: &Window, title_bar: bool) -> Result<(), Error> {
        let (cw, ch) = client_size(w.0).ok_or_else(last_error)?;
        let at = ((ch as isize / 2) << 16) | ((cw as isize / 2) & 0xFFFF);
        // SAFETY: posted messages to a window of this thread.
        let ok = unsafe {
            if title_bar {
                wm::PostMessageW(w.0, wm::WM_NCLBUTTONUP, wm::HTCAPTION as usize, 0) != 0
            } else {
                wm::PostMessageW(w.0, wm::WM_LBUTTONDOWN, 0x0001 /* MK_LBUTTON */, at) != 0
                    && wm::PostMessageW(w.0, wm::WM_LBUTTONUP, 0, at) != 0
            }
        };
        if ok { Ok(()) } else { Err(last_error()) }
    }

    /// Closes the window (destroyed).
    pub fn close(&self, w: Window) -> Result<(), Error> {
        // SAFETY: a window of this thread, closed once (`w` is consumed).
        unsafe {
            if wm::DestroyWindow(w.0) == 0 {
                return Err(last_error());
            }
        }
        Ok(())
    }

    /// This thread's open editor windows.
    pub fn count(&self) -> u32 {
        COUNT.with(Cell::get)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ed() -> Editor {
        let ed = Editor::load().expect("the class registers");
        ed.set_activate(false);
        ed
    }

    #[test]
    fn a_window_opens_hidden_at_its_client_size_and_closes() {
        let ed = ed();
        let before = ed.count();
        let w = ed.open(320.0, 200.0, false, "Lab").unwrap();
        assert_eq!(ed.count(), before + 1);
        assert_eq!(ed.size(&w).unwrap(), (320.0, 200.0));
        // SAFETY: test: plain read.
        assert_eq!(unsafe { wm::IsWindowVisible(w.0) }, 0);
        ed.show(&w).unwrap();
        assert!(ed.is_front(&w));
        ed.close(w).unwrap();
        assert_eq!(ed.count(), before);
    }

    #[test]
    fn the_size_functions_set_and_read_the_client_area_and_refuse_another_window() {
        let ed = ed();
        let w = ed.open(100.0, 100.0, true, "Lab").unwrap();
        let (set, get) = (ed.set_size_fn(), ed.get_size_fn());
        let (mut cw, mut ch) = (0.0, 0.0);
        // SAFETY: test: this window's handle and two local doubles.
        unsafe {
            assert_eq!(set(w.handle() as *mut c_void, 640.0, 480.0), 0);
            assert_eq!(get(w.handle() as *mut c_void, &mut cw, &mut ch), 0);
        }
        assert_eq!((cw, ch), (640.0, 480.0));
        // SAFETY: test: a desktop handle is not this class's window; a null one is nothing.
        unsafe {
            assert_eq!(set(wm::GetDesktopWindow(), 10.0, 10.0), -1);
            assert_eq!(set(std::ptr::null_mut(), 10.0, 10.0), -1);
        }
        ed.close(w).unwrap();
    }

    #[test]
    fn the_close_button_is_recorded_and_the_window_stays() {
        let ed = ed();
        let w = ed.open(100.0, 100.0, false, "Lab").unwrap();
        assert!(!ed.take_close(&w));
        ed.perform_close(&w).unwrap();
        // SAFETY: test: plain read.
        assert_ne!(unsafe { wm::IsWindow(w.0) }, 0);
        assert!(ed.take_close(&w));
        assert!(!ed.take_close(&w));
        ed.close(w).unwrap();
    }

    #[test]
    fn no_interactive_desktop_is_refused_with_its_reason() {
        assert!(station_refusal(Some(wm::WSF_VISIBLE as u32)).is_ok());
        for flags in [None, Some(0)] {
            let Err(Error::Load(why)) = station_refusal(flags) else {
                panic!("{flags:?} is not refused");
            };
            assert!(why.starts_with("no interactive desktop"), "{why}");
        }
    }

    #[test]
    fn a_job_ui_limit_that_stops_windows_is_refused_by_name_and_others_pass() {
        // Clipboard reads and writes, system parameters, display settings, logoff: not a window's needs.
        assert!(ui_limit_refusal(0).is_ok());
        assert!(ui_limit_refusal(0x2 | 0x4 | 0x8 | 0x10 | 0x80).is_ok());
        let Err(Error::Load(why)) =
            ui_limit_refusal(JOB_OBJECT_UILIMIT_HANDLES | JOB_OBJECT_UILIMIT_GLOBALATOMS)
        else {
            panic!("not refused");
        };
        assert_eq!(
            why,
            "this process's job forbids editor windows: JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_GLOBALATOMS"
        );
        assert!(ui_limit_refusal(JOB_OBJECT_UILIMIT_DESKTOP).is_err());
    }

    #[test]
    fn a_click_in_the_view_is_input_and_a_title_bar_click_is_not() {
        let ed = ed();
        let a = ed.open(100.0, 100.0, false, "Lab").unwrap();
        let b = ed.open(100.0, 100.0, false, "Lab").unwrap();
        ed.post_click(&a, true).unwrap();
        ed.post_click(&b, false).unwrap();
        ed.pump(0.0).unwrap();
        assert!(!ed.took_input(&a));
        assert!(ed.took_input(&b));
        ed.close(a).unwrap();
        ed.close(b).unwrap();
    }

    static ASKED: AtomicUsize = AtomicUsize::new(0);
    static TOLD: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn hook(_ctx: *mut c_void, phase: c_int, w: *mut f64, h: *mut f64) -> c_int {
        // SAFETY: test: the window passes two live doubles.
        unsafe {
            if phase == 0 {
                ASKED.fetch_add(1, Ordering::SeqCst);
                *w = 300.0;
                *h = 150.0;
            } else {
                TOLD.fetch_add(1, Ordering::SeqCst);
                assert_eq!((*w, *h), (300.0, 150.0));
            }
        }
        1
    }

    #[test]
    fn a_user_resize_asks_the_hook_then_tells_it() {
        let ed = ed();
        let w = ed.open(200.0, 100.0, true, "Lab").unwrap();
        ed.set_hook(&w, Some(hook), 0);
        let mut r = RECT {
            left: 50,
            top: 50,
            right: 50 + 999,
            bottom: 50 + 777,
        };
        // SAFETY: test: the window's own messages, a local RECT.
        unsafe {
            wm::SendMessageW(w.0, wm::WM_ENTERSIZEMOVE, 0, 0);
            wm::SendMessageW(
                w.0,
                wm::WM_SIZING,
                wm::WMSZ_BOTTOMRIGHT as usize,
                &mut r as *mut RECT as isize,
            );
        }
        assert_eq!(ASKED.load(Ordering::SeqCst), 1);
        let (fw, fh) = frame(w.0);
        assert_eq!(
            (r.left, r.top, r.right - r.left - fw, r.bottom - r.top - fh),
            (50, 50, 300, 150)
        );
        // SAFETY: test: the frame the hook allowed, then the end of the loop.
        unsafe {
            wm::SetWindowPos(
                w.0,
                std::ptr::null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                wm::SWP_NOZORDER | wm::SWP_NOACTIVATE,
            );
            wm::SendMessageW(w.0, wm::WM_EXITSIZEMOVE, 0, 0);
        }
        assert!(TOLD.load(Ordering::SeqCst) >= 1);
        // Outside a user resize the hook is not told.
        let told = TOLD.load(Ordering::SeqCst);
        ed.set_size(&w, 400.0, 400.0).unwrap();
        assert_eq!(TOLD.load(Ordering::SeqCst), told);
        ed.close(w).unwrap();
    }
}
