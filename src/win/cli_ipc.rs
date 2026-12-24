//! Win32 transport for forwarding CLI requests to a running Lotus window
//! over `WM_COPYDATA` (`CLI_IPC_MAGIC`).

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GetForegroundWindow, GetPropW, SendMessageTimeoutW,
    ASFW_ANY, SMTO_ABORTIFHUNG, WM_COPYDATA,
};

use crate::ipc::{CliIpcMsg, CLI_IPC_MAGIC};

/// Window property installed by `install_window_hooks` once the main HWND exists.
pub const LOTUS_WINDOW_PROP: PCWSTR = w!("LotusFileExplorerWindow");

unsafe extern "system" fn find_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let found = &mut *(lparam.0 as *mut isize);
    if !GetPropW(hwnd, LOTUS_WINDOW_PROP).0.is_null() {
        *found = hwnd.0 as isize;
        return BOOL(0);
    }
    BOOL(1)
}

/// Finds a running Lotus top-level window. Prefers the foreground Lotus window,
/// then the first Lotus window in Z-order.
pub fn find_lotus_window() -> Option<isize> {
    unsafe {
        let foreground = GetForegroundWindow();
        if !foreground.0.is_null() && !GetPropW(foreground, LOTUS_WINDOW_PROP).0.is_null() {
            return Some(foreground.0 as isize);
        }
        let mut found: isize = 0;
        let _ = EnumWindows(Some(find_proc), LPARAM(&mut found as *mut isize as isize));
        (found != 0).then_some(found)
    }
}

/// Sends a CLI request to `target` with a timeout so a hung GUI cannot block
/// the terminal forever. Returns true only if the GUI accepted the message.
pub fn send_cli_ipc(target: isize, msg: &CliIpcMsg) -> bool {
    if target == 0 {
        return false;
    }
    let payload = msg.encode();
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    let cds = COPYDATASTRUCT {
        dwData: CLI_IPC_MAGIC,
        cbData: payload.len() as u32,
        lpData: payload.as_ptr() as *mut core::ffi::c_void,
    };
    let mut result = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            HWND(target as *mut core::ffi::c_void),
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            2_000,
            Some(&mut result),
        )
    };
    ok.0 != 0 && result != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::sync::mpsc;
    use std::sync::Mutex;
    use std::time::Duration;

    use crate::cli_target::OpenTarget;
    use windows::core::PCWSTR as CorePCWSTR;
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, LRESULT};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW,
        PostQuitMessage, RegisterClassW, SetPropW, TranslateMessage, MSG, WINDOW_EX_STYLE,
        WM_CLOSE, WNDCLASSW, WS_OVERLAPPED,
    };

    static RECEIVED: Mutex<Option<CliIpcMsg>> = Mutex::new(None);
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    unsafe extern "system" fn test_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_COPYDATA && lparam.0 != 0 {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData == CLI_IPC_MAGIC && !cds.lpData.is_null() && cds.cbData > 0 {
                let bytes =
                    std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
                if let Some(parsed) = CliIpcMsg::decode(bytes) {
                    *RECEIVED.lock().unwrap() = Some(parsed);
                    return LRESULT(1);
                }
            }
        }
        if msg == WM_CLOSE {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn sends_wm_copydata_to_a_real_window() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        *RECEIVED.lock().unwrap() = None;

        let class = wide(&format!("LotusCliIpcTestClass{}", std::process::id()));
        let title = wide("Lotus CLI IPC test");
        let (tx, rx) = mpsc::channel::<isize>();
        let thread = std::thread::spawn(move || {
            let instance = HINSTANCE(unsafe { GetModuleHandleW(None).unwrap().0 });
            let class_name = CorePCWSTR(class.as_ptr());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_proc),
                hInstance: instance,
                lpszClassName: class_name,
                ..Default::default()
            };
            assert_ne!(unsafe { RegisterClassW(&wc) }, 0);
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    CorePCWSTR(title.as_ptr()),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance),
                    None,
                )
            }
            .expect("create test window");
            unsafe {
                let _ = SetPropW(
                    hwnd,
                    LOTUS_WINDOW_PROP,
                    Some(HANDLE(core::ptr::dangling_mut::<c_void>())),
                );
            }
            tx.send(hwnd.0 as isize).unwrap();
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });

        let hwnd = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let message = CliIpcMsg::Open(OpenTarget::File {
            parent: std::path::PathBuf::from(r"C:\Users\Test\File Azis"),
            file: std::path::PathBuf::from(r"C:\Users\Test\File Azis\report final.txt"),
        });
        assert!(send_cli_ipc(hwnd, &message));
        assert_eq!(*RECEIVED.lock().unwrap(), Some(message));
        assert!(send_cli_ipc(hwnd, &CliIpcMsg::Activate));
        assert_eq!(*RECEIVED.lock().unwrap(), Some(CliIpcMsg::Activate));
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            )
        };
        thread.join().unwrap();
    }
}
