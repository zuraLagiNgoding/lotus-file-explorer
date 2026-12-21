//! Directory change watching using `ReadDirectoryChangesW` with overlapped I/O.
//!
//! Each open folder tab holds a [`WatchHandle`]. Dropping or cancelling the
//! handle signals a Win32 event that immediately wakes the watcher thread,
//! cancels the pending overlapped `ReadDirectoryChangesW` via `CancelIoEx`,
//! and closes the directory handle so the folder is never held open.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::wide;

/// Debounce window (ms) so bursts of filesystem writes coalesce into one UI refresh.
const DEBOUNCE_MS: u32 = 200;

struct CancelInner {
    cancelled: AtomicBool,
    event: isize,
}

impl CancelInner {
    fn new() -> Option<Self> {
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok()? };
        Some(CancelInner {
            cancelled: AtomicBool::new(false),
            event: handle.0 as isize,
        })
    }

    fn event_handle(&self) -> HANDLE {
        HANDLE(self.event as *mut core::ffi::c_void)
    }

    fn signal(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            unsafe {
                let _ = SetEvent(self.event_handle());
            }
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for CancelInner {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.event_handle());
        }
    }
}

/// Handle controlling a running directory watcher. Cancels automatically on drop.
#[derive(Clone, Default)]
pub struct WatchHandle {
    inner: Option<Arc<CancelInner>>,
}

impl WatchHandle {
    pub fn cancel(&self) {
        if let Some(inner) = &self.inner {
            inner.signal();
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Spawns a dedicated background thread watching `dir` for non-recursive changes.
/// Invokes `on_change` whenever files or subdirectories in `dir` are created,
/// renamed, modified, or deleted (coalesced over a 200 ms debounce window).
pub fn watch_dir(dir: PathBuf, mut on_change: impl FnMut() + Send + 'static) -> WatchHandle {
    let Some(inner) = CancelInner::new().map(Arc::new) else {
        return WatchHandle::default();
    };
    let thread_inner = inner.clone();
    std::thread::Builder::new()
        .name("lotus-dir-watch".into())
        .spawn(move || run_watch_loop(&dir, &thread_inner, &mut on_change))
        .ok();
    WatchHandle { inner: Some(inner) }
}

fn run_watch_loop(dir: &Path, cancel: &CancelInner, on_change: &mut dyn FnMut()) {
    let path_w = wide(dir.as_os_str());
    let dir_handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            None,
        )
    };
    let Ok(dir_handle) = dir_handle else {
        return;
    };
    if dir_handle.is_invalid() {
        return;
    }

    let Ok(io_event) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        unsafe {
            let _ = CloseHandle(dir_handle);
        }
        return;
    };

    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;

    // 16 KB aligned buffer for FILE_NOTIFY_INFORMATION records.
    let mut buffer = vec![0u32; 4096];

    loop {
        if cancel.is_cancelled() {
            break;
        }
        unsafe {
            let _ = ResetEvent(io_event);
        }
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };

        let started = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buffer.as_mut_ptr() as *mut core::ffi::c_void,
                (buffer.len() * std::mem::size_of::<u32>()) as u32,
                false,
                filter,
                None,
                Some(&mut overlapped),
                None,
            )
        };
        if started.is_err() {
            break;
        }

        let handles = [io_event, cancel.event_handle()];
        let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if wait != WAIT_OBJECT_0 || cancel.is_cancelled() {
            // Cancelled or failed: abort pending I/O and wait for kernel cleanup
            // before `overlapped` and `buffer` are dropped.
            unsafe {
                let _ = CancelIoEx(dir_handle, Some(&overlapped));
                let mut transferred = 0u32;
                let _ = GetOverlappedResult(dir_handle, &overlapped, &mut transferred, true);
            }
            break;
        }

        let mut transferred = 0u32;
        let ok = unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut transferred, false) };
        if ok.is_err() {
            break;
        }

        // Debounce: wait briefly so rapid bursts of changes coalesce into one refresh.
        let debounce = unsafe { WaitForSingleObject(cancel.event_handle(), DEBOUNCE_MS) };
        if debounce != WAIT_TIMEOUT || cancel.is_cancelled() {
            break;
        }

        on_change();
    }

    unsafe {
        let _ = CloseHandle(io_event);
        let _ = CloseHandle(dir_handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn watches_directory_changes_and_cancels() {
        let dir = std::env::temp_dir().join(format!("lotus-watch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (tx, rx) = mpsc::channel();
        let handle = watch_dir(dir.clone(), move || {
            let _ = tx.send(());
        });

        // Give the watcher thread a moment to open the directory handle.
        std::thread::sleep(Duration::from_millis(60));
        std::fs::write(dir.join("hello.txt"), b"world").unwrap();

        assert!(
            rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "expected directory watcher notification"
        );

        handle.cancel();
        // Directory should not be locked after cancel.
        std::thread::sleep(Duration::from_millis(30));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
