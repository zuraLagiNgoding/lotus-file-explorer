//! System settings: theme, title bar appearance, locale-aware date formatting.

use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{FILETIME, LPARAM, POINT, RECT, SYSTEMTIME, WPARAM};
use windows::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetDoubleClickTime, ReleaseCapture, SetCapture,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowLongW, GetWindowRect, IsIconic, IsZoomed, PostMessageW, SendMessageW,
    SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow, GWL_STYLE, HTCAPTION,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, WM_CLOSE,
    WM_LBUTTONUP, WM_NCLBUTTONDOWN, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
    WS_THICKFRAME,
};

use super::{from_wide, OwnerWindow};

/// True when Windows is set to dark mode for apps.
pub fn system_prefers_dark() -> bool {
    let mut value: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    status.is_ok() && value == 0
}

/// Switches the native title bar / window frame between light and dark.
pub fn set_title_bar_dark(owner: OwnerWindow, dark: bool) {
    if owner.0 == 0 {
        return;
    }
    let value: i32 = dark as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            owner.hwnd(),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Extends the DWM frame by 1px at the top and triggers `WM_NCCALCSIZE` so
/// Lotus draws its own custom title bar while retaining native Windows 11
/// rounded corners, drop shadow, Aero Snap, and resize animations.
pub fn enable_custom_title_bar(owner: OwnerWindow) {
    if owner.0 == 0 {
        return;
    }
    let hwnd = owner.hwnd();
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    unsafe {
        // Keep standard resize/snap/caption styles so Windows 11 provides
        // rounded corners, drop shadow, Aero Snap, and minimize/maximize
        // animations while WM_NCCALCSIZE hides the native title bar.
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let desired = style
            | WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0
            | WS_SYSMENU.0;
        if desired != style {
            SetWindowLongW(hwnd, GWL_STYLE, desired as i32);
        }
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub fn window_is_maximized(owner: OwnerWindow) -> bool {
    owner.0 != 0 && unsafe { IsZoomed(owner.hwnd()).as_bool() }
}

pub fn window_close(owner: OwnerWindow) {
    if owner.0 != 0 {
        unsafe {
            let _ = PostMessageW(Some(owner.hwnd()), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Starts a native Windows caption move loop (supports Aero Snap and multi-monitor drag).
pub fn window_start_drag(owner: OwnerWindow) {
    if owner.0 != 0 {
        unsafe {
            let _ = ReleaseCapture();
            let _ = SendMessageW(
                owner.hwnd(),
                WM_NCLBUTTONDOWN,
                Some(WPARAM(HTCAPTION as usize)),
                Some(LPARAM(0)),
            );
            // Release Slint's TouchArea grab after the modal caption move loop ends.
            let _ = PostMessageW(Some(owner.hwnd()), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
    }
}

/// Converts physical screen coordinates `(x, y)` to client coordinates.
pub fn screen_to_client(owner: OwnerWindow, x: i32, y: i32) -> Option<(i32, i32)> {
    if owner.0 == 0 {
        return None;
    }
    let mut pt = POINT { x, y };
    unsafe {
        if ScreenToClient(owner.hwnd(), &mut pt).as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

/// Returns the current cursor position in physical screen coordinates.
pub fn cursor_screen_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt).ok()? };
    Some((pt.x, pt.y))
}

/// Returns the window's bounding rectangle in physical screen coordinates
/// `(left, top, right, bottom)`.
pub fn window_rect(owner: OwnerWindow) -> Option<(i32, i32, i32, i32)> {
    if owner.0 == 0 {
        return None;
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(owner.hwnd(), &mut rect).ok()? };
    Some((rect.left, rect.top, rect.right, rect.bottom))
}

/// Moves the window to `(x, y)` in physical screen coordinates without resizing.
pub fn set_window_pos(owner: OwnerWindow, x: i32, y: i32) {
    if owner.0 == 0 {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            owner.hwnd(),
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        );
    }
}

/// Brings the window to the foreground, restoring it first if minimized.
pub fn bring_to_front(owner: OwnerWindow) {
    if owner.0 == 0 {
        return;
    }
    unsafe {
        if IsIconic(owner.hwnd()).as_bool() {
            let _ = ShowWindow(owner.hwnd(), SW_RESTORE);
        }
        let _ = SetForegroundWindow(owner.hwnd());
    }
}

/// Captures or releases Win32 mouse input on the main window so marquee drags
/// keep receiving pointer coordinates outside the window bounds.
pub fn set_mouse_capture(owner: OwnerWindow, capture: bool) {
    if owner.0 == 0 {
        return;
    }
    let hwnd = owner.hwnd();
    unsafe {
        if capture {
            SetCapture(hwnd);
        } else if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

/// Returns the user's configured Windows double-click interval (typically 500 ms).
pub fn double_click_time() -> std::time::Duration {
    let ms = unsafe { GetDoubleClickTime() };
    std::time::Duration::from_millis(if ms == 0 { 500 } else { ms as u64 })
}

/// Formats a timestamp like Explorer: user's short date + time without seconds.
pub fn format_datetime(time: SystemTime) -> String {
    // FILETIME counts 100 ns intervals since 1601-01-01.
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    let Ok(since_unix) = time.duration_since(UNIX_EPOCH) else {
        return String::new();
    };
    let ticks = EPOCH_DIFF_100NS + since_unix.as_nanos() as u64 / 100;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    unsafe {
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        if FileTimeToSystemTime(&ft, &mut utc).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err()
        {
            return String::new();
        }
        let mut date = [0u16; 64];
        let mut clock = [0u16; 64];
        GetDateFormatEx(
            PCWSTR::null(),
            DATE_SHORTDATE,
            Some(&local),
            PCWSTR::null(),
            Some(&mut date),
            PCWSTR::null(),
        );
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(&local),
            PCWSTR::null(),
            Some(&mut clock),
        );
        format!("{} {}", from_wide(&date), from_wide(&clock))
    }
}
