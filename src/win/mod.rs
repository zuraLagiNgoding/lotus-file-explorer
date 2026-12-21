//! Windows integration layer. Everything that touches Win32 / the Shell lives
//! here, behind small safe functions. No Slint types are used in this module so
//! it can be called from any thread.
//!
//! Threading rule: functions that use COM (icons, thumbnails, file
//! operations) must run on a thread holding a [`ComGuard`].

pub mod clipboard;
pub mod drag_drop;
pub mod fs;
pub mod icons;
pub mod shell;
pub mod system;
pub mod watch;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};

/// Initializes COM (single-threaded apartment) for the current thread and
/// uninitializes it on drop.
pub struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    pub fn new() -> Self {
        // S_OK and S_FALSE both count as success and need a matching uninit.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        ComGuard {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

/// Null-terminated UTF-16 string for Win32 calls.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Converts a (possibly null-terminated) UTF-16 buffer to a String.
pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn path_from_wide(buf: &[u16]) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]))
}

/// Raw window handle of the main window, used to parent shell dialogs.
/// Stored as isize so it can cross threads; 0 means "no owner".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnerWindow(pub isize);

impl OwnerWindow {
    pub fn hwnd(self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.0 as *mut core::ffi::c_void)
    }
}
