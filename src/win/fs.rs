//! Fast Win32 directory enumeration (`FindFirstFileExW`) for deep search.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

pub struct RawDirEntry<'a> {
    pub name_utf16: &'a [u16],
    pub attrs: u32,
    pub reparse_tag: u32,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// Returns true only for directory symlinks and NTFS mount points/junctions.
/// Cloud/OneDrive placeholder reparse points (`IO_REPARSE_TAG_CLOUD_*`) and
/// deduplication tags are NOT skipped so search traverses synced folders.
pub fn is_symlink_or_mount_point(attrs: u32, reparse_tag: u32) -> bool {
    (attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        && (reparse_tag == IO_REPARSE_TAG_SYMLINK || reparse_tag == IO_REPARSE_TAG_MOUNT_POINT)
}

/// Enumerates direct children of `dir` using `FindFirstFileExW` with
/// `FindExInfoBasic` and `FIND_FIRST_EX_LARGE_FETCH`. Stops early if `cb`
/// returns `false`.
pub fn for_each_dir_entry(
    dir: &Path,
    mut cb: impl FnMut(&RawDirEntry<'_>) -> bool,
) -> std::io::Result<()> {
    let pattern = build_search_pattern(dir);
    let mut data = WIN32_FIND_DATAW::default();

    struct FindGuard(HANDLE);
    impl Drop for FindGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }

    let handle = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut WIN32_FIND_DATAW as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;

    let _guard = FindGuard(handle);

    loop {
        let len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..len];
        if !is_dot_entry(name) {
            let entry = RawDirEntry {
                name_utf16: name,
                attrs: data.dwFileAttributes,
                reparse_tag: data.dwReserved0,
                size: ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64),
                modified: filetime_to_system_time(data.ftLastWriteTime),
            };
            if !cb(&entry) {
                break;
            }
        }

        if let Err(e) = unsafe { FindNextFileW(handle, &mut data) } {
            if (e.code().0 as u32 & 0xFFFF) == ERROR_NO_MORE_FILES.0 {
                break;
            }
            return Err(std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF));
        }
    }
    Ok(())
}

fn is_dot_entry(name: &[u16]) -> bool {
    (name.len() == 1 && name[0] == b'.' as u16)
        || (name.len() == 2 && name[0] == b'.' as u16 && name[1] == b'.' as u16)
}

fn build_search_pattern(dir: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let raw: Vec<u16> = dir.as_os_str().encode_wide().collect();
    let needs_prefix = raw.len() >= 240 && !starts_with_verbatim_or_unc(&raw);
    let mut out = Vec::with_capacity(raw.len() + 12);
    if needs_prefix {
        if raw.starts_with(&[b'\\' as u16, b'\\' as u16]) {
            for &ch in br"\\?\UNC\" {
                out.push(ch as u16);
            }
            out.extend_from_slice(&raw[2..]);
        } else {
            for &ch in br"\\?\" {
                out.push(ch as u16);
            }
            out.extend_from_slice(&raw);
        }
    } else {
        out.extend_from_slice(&raw);
    }
    if !matches!(out.last().copied(), Some(c) if c == b'\\' as u16 || c == b'/' as u16) {
        out.push(b'\\' as u16);
    }
    out.push(b'*' as u16);
    out.push(0);
    out
}

fn starts_with_verbatim_or_unc(w: &[u16]) -> bool {
    w.len() >= 4
        && w[0] == b'\\' as u16
        && w[1] == b'\\' as u16
        && (w[2] == b'?' as u16 || w[2] == b'.' as u16)
        && w[3] == b'\\' as u16
}

fn filetime_to_system_time(ft: FILETIME) -> Option<SystemTime> {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
    if ticks < EPOCH_DIFF_100NS {
        return None;
    }
    let since_unix_100ns = ticks - EPOCH_DIFF_100NS;
    Some(UNIX_EPOCH + Duration::from_nanos(since_unix_100ns.saturating_mul(100)))
}
