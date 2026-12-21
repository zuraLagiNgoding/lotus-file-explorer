//! Windows system clipboard integration (`CF_HDROP` + `Preferred DropEffect`).
//!
//! Interoperates with File Explorer and other desktop applications:
//! - Copy / Cut writes a `CF_HDROP` file list (`DROPFILES` + double-null-terminated
//!   UTF-16 paths) and a 4-byte `Preferred DropEffect` (`DROPEFFECT_COPY` or
//!   `DROPEFFECT_MOVE`).
//! - Paste reads `CF_HDROP` via `DragQueryFileW` and inspects `Preferred DropEffect`
//!   to determine whether the source requested a copy or a move.

use std::path::PathBuf;
use std::time::Duration;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_MOVE};
use windows::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};

use super::{path_from_wide, wide, OwnerWindow};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: OwnerWindow) -> Result<Self, String> {
        let hwnd = (owner.0 != 0).then(|| owner.hwnd());
        // Another process (e.g. clipboard history service) may briefly hold the
        // clipboard lock; retry a few times before giving up.
        for _ in 0..10 {
            if unsafe { OpenClipboard(hwnd) }.is_ok() {
                return Ok(ClipboardGuard);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("Could not access the Windows clipboard.".into())
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn preferred_drop_effect_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

/// Fast check whether the system clipboard currently holds a file list (`CF_HDROP`).
pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

/// Writes `paths` to the system clipboard as `CF_HDROP` along with
/// `Preferred DropEffect` (`DROPEFFECT_MOVE` when `cut` is true, else `DROPEFFECT_COPY`).
pub fn set_files(owner: OwnerWindow, paths: &[PathBuf], cut: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }

    // Build double-null-terminated UTF-16 block of paths.
    let mut wide_paths: Vec<u16> = Vec::new();
    for path in paths {
        wide_paths.extend(wide(path.as_os_str()));
    }
    wide_paths.push(0); // terminating second null

    let header_size = std::mem::size_of::<DROPFILES>();
    let paths_bytes = wide_paths.len() * std::mem::size_of::<u16>();
    let total_bytes = header_size + paths_bytes;

    let _guard = ClipboardGuard::open(owner)?;
    unsafe {
        EmptyClipboard().map_err(|e| format!("Could not clear the clipboard: {}", e.message()))?;

        // 1. Allocate and populate CF_HDROP
        let hdrop_mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes)
            .map_err(|e| format!("Out of memory for clipboard: {}", e.message()))?;
        let ptr = GlobalLock(hdrop_mem);
        if ptr.is_null() {
            let _ = GlobalFree(Some(hdrop_mem));
            return Err("Could not lock clipboard memory.".into());
        }
        let header = DROPFILES {
            pFiles: header_size as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::write_unaligned(ptr as *mut DROPFILES, header);
        std::ptr::copy_nonoverlapping(
            wide_paths.as_ptr() as *const u8,
            (ptr as *mut u8).add(header_size),
            paths_bytes,
        );
        let _ = GlobalUnlock(hdrop_mem);

        if let Err(e) = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(hdrop_mem.0))) {
            let _ = GlobalFree(Some(hdrop_mem));
            return Err(format!("Could not set clipboard files: {}", e.message()));
        }

        // 2. Allocate and populate Preferred DropEffect
        let fmt = preferred_drop_effect_format();
        if fmt != 0 {
            if let Ok(heffect) = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 4) {
                let eptr = GlobalLock(heffect);
                if !eptr.is_null() {
                    let effect: u32 = if cut {
                        DROPEFFECT_MOVE.0
                    } else {
                        DROPEFFECT_COPY.0
                    };
                    std::ptr::write_unaligned(eptr as *mut u32, effect);
                    let _ = GlobalUnlock(heffect);
                    if SetClipboardData(fmt, Some(HANDLE(heffect.0))).is_err() {
                        let _ = GlobalFree(Some(heffect));
                    }
                } else {
                    let _ = GlobalFree(Some(heffect));
                }
            }
        }
    }
    Ok(())
}

/// Reads the file list (`CF_HDROP`) and `Preferred DropEffect` from the system clipboard.
pub fn get_files(owner: OwnerWindow) -> Option<ClipboardFiles> {
    if !has_files() {
        return None;
    }
    let _guard = ClipboardGuard::open(owner).ok()?;
    unsafe {
        let handle = GetClipboardData(CF_HDROP.0 as u32).ok()?;
        if handle.is_invalid() || handle.0.is_null() {
            return None;
        }
        let hdrop = HDROP(handle.0);
        let paths = extract_hdrop_paths(hdrop);
        if paths.is_empty() {
            return None;
        }

        let mut cut = false;
        let fmt = preferred_drop_effect_format();
        if fmt != 0 && IsClipboardFormatAvailable(fmt).is_ok() {
            if let Ok(heffect) = GetClipboardData(fmt) {
                let hglobal = HGLOBAL(heffect.0);
                if !hglobal.0.is_null() && GlobalSize(hglobal) >= 4 {
                    let ptr = GlobalLock(hglobal);
                    if !ptr.is_null() {
                        let effect = std::ptr::read_unaligned(ptr as *const u32);
                        cut =
                            (effect & DROPEFFECT_MOVE.0) != 0 && (effect & DROPEFFECT_COPY.0) == 0;
                        let _ = GlobalUnlock(hglobal);
                    }
                }
            }
        }

        Some(ClipboardFiles { paths, cut })
    }
}

/// Extracts all file paths from an `HDROP` handle.
pub unsafe fn extract_hdrop_paths(hdrop: HDROP) -> Vec<PathBuf> {
    let count = DragQueryFileW(hdrop, u32::MAX, None);
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, None);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
        if copied > 0 {
            paths.push(path_from_wide(&buf));
        }
    }
    paths
}

/// Empties the system clipboard (used after completing a Cut/Move paste).
pub fn clear(owner: OwnerWindow) {
    if let Ok(_guard) = ClipboardGuard::open(owner) {
        unsafe {
            let _ = EmptyClipboard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_copy_and_cut_roundtrip() {
        let owner = OwnerWindow::default();
        let paths = vec![
            PathBuf::from(r"C:\Temp\lotus_clip_a.txt"),
            PathBuf::from(r"C:\Temp\lotus_clip_b.txt"),
        ];

        set_files(owner, &paths, false).unwrap();
        assert!(has_files());
        let got = get_files(owner).expect("expected CF_HDROP files");
        assert_eq!(got.paths, paths);
        assert!(!got.cut);

        set_files(owner, &paths, true).unwrap();
        let got_cut = get_files(owner).expect("expected CF_HDROP cut files");
        assert_eq!(got_cut.paths, paths);
        assert!(got_cut.cut);

        clear(owner);
    }
}
