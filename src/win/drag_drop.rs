//! Drag-and-drop (in and out) and native window message hooks:
//! - Inbound file drop via `DragAcceptFiles` + `WM_DROPFILES`.
//! - Outbound file drag via `IShellFolder::GetUIObjectOf::<IDataObject>` + `DoDragDrop`.
//! - Live Windows system theme change notification (`WM_SETTINGCHANGE`).
//! - Live Windows clipboard change notification (`WM_CLIPBOARDUPDATE`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::{Interface, BOOL, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_NOINTERFACE, E_POINTER,
    HANDLE, HWND, LPARAM, LRESULT, POINT, POINTL, RECT, S_OK, WPARAM,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, COPYDATASTRUCT};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Vtbl, IDropTarget, IDropTarget_Vtbl, OleInitialize,
    OleUninitialize, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, DROPEFFECT,
    DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_LBUTTON, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_LBUTTON, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryPoint, ILCreateFromPathW, ILFindLastID,
    ILFree, IShellFolder, SHBindToParent, SetWindowSubclass, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetPropW, GetSystemMetrics, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed,
    PostMessageW, RemovePropW, SendMessageTimeoutW, SetPropW, WindowFromPoint, GA_ROOT, HTBOTTOM,
    HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, NCCALCSIZE_PARAMS,
    SMTO_ABORTIFHUNG, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SM_CYSIZEFRAME, WM_APPCOMMAND,
    WM_CAPTURECHANGED, WM_CLIPBOARDUPDATE, WM_COPYDATA, WM_DROPFILES, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCHITTEST, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SIZE, WM_XBUTTONDOWN,
};

use lotus::cli_ipc::LOTUS_WINDOW_PROP;
use lotus::ipc::{CliIpcMsg, CLI_IPC_MAGIC};

use super::clipboard::extract_hdrop_paths;
use super::{wide, OwnerWindow};

const SUBCLASS_ID: usize = 0x4C4F_5455; // "LOTU"
const TAB_IPC_MAGIC: usize = 0x4C54_5350; // "LTSP"
const RESIZE_BORDER_PX: i32 = 6;
const XBUTTON1: u16 = 0x0001;
const XBUTTON2: u16 = 0x0002;
const APPCOMMAND_BROWSER_BACKWARD: u32 = 1;
const APPCOMMAND_BROWSER_FORWARD: u32 = 2;

/// Cross-window tab drag-and-drop IPC message sent over `WM_COPYDATA`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabIpcMsg {
    Hover {
        screen_x: i32,
        screen_y: i32,
        title: String,
    },
    Leave,
    Drop {
        screen_x: i32,
        screen_y: i32,
        location_key: String,
    },
}

impl TabIpcMsg {
    fn encode(&self) -> String {
        match self {
            TabIpcMsg::Hover {
                screen_x,
                screen_y,
                title,
            } => format!("H\n{screen_x}\n{screen_y}\n{title}"),
            TabIpcMsg::Leave => "L".to_string(),
            TabIpcMsg::Drop {
                screen_x,
                screen_y,
                location_key,
            } => format!("D\n{screen_x}\n{screen_y}\n{location_key}"),
        }
    }

    fn decode(raw: &str) -> Option<Self> {
        let mut lines = raw.splitn(4, '\n');
        match lines.next()? {
            "H" => {
                let screen_x = lines.next()?.parse().ok()?;
                let screen_y = lines.next()?.parse().ok()?;
                let title = lines.next().unwrap_or_default().to_string();
                Some(TabIpcMsg::Hover {
                    screen_x,
                    screen_y,
                    title,
                })
            }
            "L" => Some(TabIpcMsg::Leave),
            "D" => {
                let screen_x = lines.next()?.parse().ok()?;
                let screen_y = lines.next()?.parse().ok()?;
                let location_key = lines.next()?.to_string();
                Some(TabIpcMsg::Drop {
                    screen_x,
                    screen_y,
                    location_key,
                })
            }
            _ => None,
        }
    }
}

/// Finds the topmost visible, non-minimized Lotus window at physical screen
/// coordinates `pt`, excluding `exclude`. Respects Z-order/occlusion via
/// `WindowFromPoint` + `GetAncestor(GA_ROOT)`.
pub fn find_lotus_window_at(pt: (i32, i32), exclude: OwnerWindow) -> Option<OwnerWindow> {
    unsafe {
        let hit = WindowFromPoint(POINT { x: pt.0, y: pt.1 });
        if hit.0.is_null() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        if root.0.is_null() || root.0 as isize == exclude.0 {
            return None;
        }
        if !IsWindowVisible(root).as_bool() || IsIconic(root).as_bool() {
            return None;
        }
        let prop = GetPropW(root, LOTUS_WINDOW_PROP);
        if prop.0.is_null() {
            return None;
        }
        Some(OwnerWindow(root.0 as isize))
    }
}

/// Sends a `TabIpcMsg` to another Lotus window with a short timeout so a hung
/// target window cannot stall the dragging window's UI thread.
pub fn send_tab_ipc(target: OwnerWindow, msg: &TabIpcMsg) -> bool {
    if target.0 == 0 {
        return false;
    }
    let payload = msg.encode();
    let bytes = payload.as_bytes();
    let cds = COPYDATASTRUCT {
        dwData: TAB_IPC_MAGIC,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut core::ffi::c_void,
    };
    let mut result = 0usize;
    let ok = unsafe {
        SendMessageTimeoutW(
            target.hwnd(),
            WM_COPYDATA,
            WPARAM(0),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut result),
        )
    };
    ok.0 != 0 && result != 0
}

/// Visual drop effect returned to OLE drag-and-drop during hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragEffect {
    None,
    Copy,
    Move,
}

impl DragEffect {
    fn to_win(self, allowed: DROPEFFECT) -> DROPEFFECT {
        let desired = match self {
            DragEffect::None => DROPEFFECT_NONE,
            DragEffect::Copy => DROPEFFECT_COPY,
            DragEffect::Move => DROPEFFECT_MOVE,
        };
        let masked = desired & allowed;
        if masked != DROPEFFECT_NONE {
            masked
        } else if self != DragEffect::None && (allowed & DROPEFFECT_COPY) != DROPEFFECT_NONE {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        }
    }
}

/// Modifier keys held when files were dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropModifiers {
    pub shift: bool,
    pub ctrl: bool,
}

type DropCallback = Rc<dyn Fn(Vec<PathBuf>, (i32, i32), DropModifiers)>;
type DragOverCallback = Box<dyn Fn(&[PathBuf], (i32, i32), DropModifiers) -> DragEffect>;
type DragLeaveCallback = Box<dyn Fn()>;

struct HookCallbacks {
    on_drop: DropCallback,
    on_theme_change: Box<dyn Fn()>,
    on_clipboard_change: Box<dyn Fn()>,
    on_maximize_change: Box<dyn Fn(bool)>,
    on_mouse_nav: Box<dyn Fn(bool)>,
    on_tab_ipc: Box<dyn Fn(TabIpcMsg) -> bool>,
    on_cli_ipc: Box<dyn Fn(CliIpcMsg) -> bool>,
    on_capture_lost: Box<dyn Fn()>,
    ole_initialized: bool,
}

/// Installs a Win32 window subclass and OLE `IDropTarget` on the main window HWND:
/// - `WM_NCCALCSIZE` / `WM_NCHITTEST` (custom-drawn title bar with native resize/snap)
/// - `WM_SIZE` (window maximize/restore state synchronization)
/// - OLE `IDropTarget` (live drag-over folder hover feedback + drop handling, with `WM_DROPFILES` fallback)
/// - `WM_SETTINGCHANGE` (Windows Dark/Light theme switched live)
/// - `WM_CLIPBOARDUPDATE` (system clipboard modified by any application)
/// - `WM_XBUTTONDOWN` / `WM_APPCOMMAND` (mouse thumb Back/Forward navigation)
#[allow(clippy::too_many_arguments)]
pub fn install_window_hooks(
    owner: OwnerWindow,
    on_drag_over: impl Fn(&[PathBuf], (i32, i32), DropModifiers) -> DragEffect + 'static,
    on_drag_leave: impl Fn() + 'static,
    on_drop: impl Fn(Vec<PathBuf>, (i32, i32), DropModifiers) + 'static,
    on_theme_change: impl Fn() + 'static,
    on_clipboard_change: impl Fn() + 'static,
    on_maximize_change: impl Fn(bool) + 'static,
    on_mouse_nav: impl Fn(bool) + 'static,
    on_tab_ipc: impl Fn(TabIpcMsg) -> bool + 'static,
    on_cli_ipc: impl Fn(CliIpcMsg) -> bool + 'static,
    on_capture_lost: impl Fn() + 'static,
) {
    if owner.0 == 0 {
        return;
    }
    let hwnd = owner.hwnd();
    let on_drop: DropCallback = Rc::new(on_drop);
    let ole_initialized = unsafe { OleInitialize(None).is_ok() };
    let drop_target = new_drop_target(
        hwnd,
        Box::new(on_drag_over),
        Box::new(on_drag_leave),
        Rc::clone(&on_drop),
    );
    // Revoke any IDropTarget registered by winit at window creation so ours
    // takes over cleanly instead of failing with DRAGDROP_E_ALREADYREGISTERED.
    let ole_registered = unsafe {
        let _ = RevokeDragDrop(hwnd);
        let res = RegisterDragDrop(hwnd, &drop_target);
        if cfg!(debug_assertions) {
            if let Err(ref err) = res {
                eprintln!("lotus: RegisterDragDrop failed: {err}");
            }
        }
        res.is_ok()
    };
    drop(drop_target);

    let callbacks = Box::new(HookCallbacks {
        on_drop,
        on_theme_change: Box::new(on_theme_change),
        on_clipboard_change: Box::new(on_clipboard_change),
        on_maximize_change: Box::new(on_maximize_change),
        on_mouse_nav: Box::new(on_mouse_nav),
        on_tab_ipc: Box::new(on_tab_ipc),
        on_cli_ipc: Box::new(on_cli_ipc),
        on_capture_lost: Box::new(on_capture_lost),
        ole_initialized,
    });
    let data_ptr = Box::into_raw(callbacks) as usize;
    unsafe {
        if !ole_registered {
            DragAcceptFiles(hwnd, true);
        }
        let _ = AddClipboardFormatListener(hwnd);
        let ok = SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, data_ptr);
        if ok.as_bool() {
            let _ = SetPropW(hwnd, LOTUS_WINDOW_PROP, Some(HANDLE(core::ptr::dangling_mut())));
            super::system::enable_custom_title_bar(owner);
        } else {
            if ole_registered {
                let _ = RevokeDragDrop(hwnd);
            }
            if ole_initialized {
                OleUninitialize();
            }
            drop(Box::from_raw(data_ptr as *mut HookCallbacks));
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    let callbacks = (dwrefdata as *const HookCallbacks).as_ref();
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => {
            if IsZoomed(hwnd).as_bool() && lparam.0 != 0 {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let pad = GetSystemMetrics(SM_CXPADDEDBORDER);
                let fx = GetSystemMetrics(SM_CXSIZEFRAME) + pad;
                let fy = GetSystemMetrics(SM_CYSIZEFRAME) + pad;
                params.rgrc[0].left += fx;
                params.rgrc[0].top += fy;
                params.rgrc[0].right -= fx;
                params.rgrc[0].bottom -= fy;
            }
            return LRESULT(0);
        }
        WM_NCACTIVATE => {
            if !IsIconic(hwnd).as_bool() {
                // Passing -1 suppresses DefWindowProc's classic caption repaint,
                // eliminating the 1-frame flicker when popup menus open/close.
                return DefSubclassProc(hwnd, msg, wparam, LPARAM(-1));
            }
        }
        WM_ERASEBKGND => {
            return LRESULT(1);
        }
        WM_NCHITTEST => {
            if !IsZoomed(hwnd).as_bool() {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    let left = x >= rect.left && x < rect.left + RESIZE_BORDER_PX;
                    let right = x < rect.right && x >= rect.right - RESIZE_BORDER_PX;
                    let top = y >= rect.top && y < rect.top + RESIZE_BORDER_PX;
                    let bottom = y < rect.bottom && y >= rect.bottom - RESIZE_BORDER_PX;
                    if top && left {
                        return LRESULT(HTTOPLEFT as isize);
                    }
                    if top && right {
                        return LRESULT(HTTOPRIGHT as isize);
                    }
                    if bottom && left {
                        return LRESULT(HTBOTTOMLEFT as isize);
                    }
                    if bottom && right {
                        return LRESULT(HTBOTTOMRIGHT as isize);
                    }
                    if left {
                        return LRESULT(HTLEFT as isize);
                    }
                    if right {
                        return LRESULT(HTRIGHT as isize);
                    }
                    if top {
                        return LRESULT(HTTOP as isize);
                    }
                    if bottom {
                        return LRESULT(HTBOTTOM as isize);
                    }
                }
            }
        }
        WM_SIZE => {
            let zoomed = IsZoomed(hwnd).as_bool();
            if let Some(cb) = callbacks {
                (cb.on_maximize_change)(zoomed);
            }
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut core::ffi::c_void);
            let mut pt = POINT::default();
            let _ = DragQueryPoint(hdrop, &mut pt);
            let paths = extract_hdrop_paths(hdrop);
            let modifiers = DropModifiers {
                shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
            };
            DragFinish(hdrop);
            if !paths.is_empty() {
                if let Some(cb) = callbacks {
                    (cb.on_drop)(paths, (pt.x, pt.y), modifiers);
                }
            }
            return LRESULT(0);
        }
        WM_SETTINGCHANGE => {
            if let Some(cb) = callbacks {
                (cb.on_theme_change)();
            }
        }
        WM_CLIPBOARDUPDATE => {
            if let Some(cb) = callbacks {
                (cb.on_clipboard_change)();
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            // Sync Slint/winit's cursor position before hit-testing the click,
            // e.g. when a native popup menu captured mouse movement until now.
            let _ = DefSubclassProc(hwnd, WM_MOUSEMOVE, WPARAM(0), lparam);
        }
        WM_XBUTTONDOWN => {
            let xbutton = ((wparam.0 >> 16) & 0xFFFF) as u16;
            if xbutton == XBUTTON1 || xbutton == XBUTTON2 {
                if let Some(cb) = callbacks {
                    (cb.on_mouse_nav)(xbutton == XBUTTON2);
                }
                return LRESULT(1);
            }
        }
        WM_APPCOMMAND => {
            let cmd = ((lparam.0 as usize >> 16) & 0x0FFF) as u32;
            if cmd == APPCOMMAND_BROWSER_BACKWARD || cmd == APPCOMMAND_BROWSER_FORWARD {
                if let Some(cb) = callbacks {
                    (cb.on_mouse_nav)(cmd == APPCOMMAND_BROWSER_FORWARD);
                }
                return LRESULT(1);
            }
        }
        WM_COPYDATA => {
            if lparam.0 != 0 {
                let cds = &*(lparam.0 as *const COPYDATASTRUCT);
                if cds.dwData == TAB_IPC_MAGIC && !cds.lpData.is_null() && cds.cbData > 0 {
                    // Copy bytes synchronously before returning because `lpData`
                    // is only valid for the duration of this message.
                    let slice = std::slice::from_raw_parts(
                        cds.lpData as *const u8,
                        cds.cbData as usize,
                    );
                    if let Ok(text) = std::str::from_utf8(slice) {
                        if let Some(ipc) = TabIpcMsg::decode(text) {
                            if let Some(cb) = callbacks {
                                let ok = (cb.on_tab_ipc)(ipc);
                                return LRESULT(if ok { 1 } else { 0 });
                            }
                        }
                    }
                } else if cds.dwData == CLI_IPC_MAGIC
                    && !cds.lpData.is_null()
                    && cds.cbData > 0
                {
                    let slice = std::slice::from_raw_parts(
                        cds.lpData as *const u8,
                        cds.cbData as usize,
                    );
                    if let Some(ipc) = CliIpcMsg::decode(slice) {
                        if let Some(cb) = callbacks {
                            let ok = (cb.on_cli_ipc)(ipc);
                            return LRESULT(if ok { 1 } else { 0 });
                        }
                    }
                }
            }
        }
        WM_CAPTURECHANGED => {
            // Only treat capture loss as a drag cancellation while the left mouse
            // button is still held down (e.g. Alt+Tab). On normal mouse-up, winit
            // releases capture *before* Slint dispatches PointerEventKind.up, so
            // cancelling unconditionally would abort every drop.
            if (GetKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 {
                if let Some(cb) = callbacks {
                    (cb.on_capture_lost)();
                }
            }
        }
        WM_NCDESTROY => {
            let _ = RemovePropW(hwnd, LOTUS_WINDOW_PROP);
            let _ = RevokeDragDrop(hwnd);
            if dwrefdata != 0 {
                let cb = Box::from_raw(dwrefdata as *mut HookCallbacks);
                let ole_init = cb.ole_initialized;
                drop(cb);
                if ole_init {
                    OleUninitialize();
                }
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

// =====================================================================
// Outbound OLE Drag (IDropSource + DoDragDrop)
// =====================================================================

#[repr(C)]
struct LotusDropSource {
    vtbl: *const IDropSource_Vtbl,
    refs: AtomicU32,
}

static DROP_SOURCE_VTBL: IDropSource_Vtbl = IDropSource_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: drop_source_query_interface,
        AddRef: drop_source_add_ref,
        Release: drop_source_release,
    },
    QueryContinueDrag: drop_source_query_continue_drag,
    GiveFeedback: drop_source_give_feedback,
};

unsafe extern "system" fn drop_source_query_interface(
    this: *mut core::ffi::c_void,
    iid: *const GUID,
    interface: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let iid = &*iid;
    if *iid == IDropSource::IID || *iid == windows::core::IUnknown::IID {
        *interface = this;
        drop_source_add_ref(this);
        S_OK
    } else {
        *interface = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn drop_source_add_ref(this: *mut core::ffi::c_void) -> u32 {
    let obj = &*(this as *const LotusDropSource);
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn drop_source_release(this: *mut core::ffi::c_void) -> u32 {
    let obj = &*(this as *const LotusDropSource);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut LotusDropSource));
    }
    prev - 1
}

unsafe extern "system" fn drop_source_query_continue_drag(
    _this: *mut core::ffi::c_void,
    f_escape_pressed: BOOL,
    grf_key_state: MODIFIERKEYS_FLAGS,
) -> HRESULT {
    if f_escape_pressed.as_bool() {
        return DRAGDROP_S_CANCEL;
    }
    if (grf_key_state & (MK_LBUTTON | MK_RBUTTON)) == MODIFIERKEYS_FLAGS(0) {
        return DRAGDROP_S_DROP;
    }
    S_OK
}

unsafe extern "system" fn drop_source_give_feedback(
    _this: *mut core::ffi::c_void,
    _dw_effect: DROPEFFECT,
) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

fn new_drop_source() -> IDropSource {
    let raw = Box::into_raw(Box::new(LotusDropSource {
        vtbl: &DROP_SOURCE_VTBL,
        refs: AtomicU32::new(1),
    }));
    unsafe { IDropSource::from_raw(raw as *mut core::ffi::c_void) }
}

/// Starts a native OLE drag-and-drop loop for `paths` (located in the same folder).
/// Must be called on the UI STA thread via `defer`. Returns `true` if items were moved.
pub fn start_file_drag(owner: OwnerWindow, paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    unsafe {
        let ole_ok = OleInitialize(None).is_ok();
        let moved = (|| -> Option<bool> {
            let data_obj = bind_data_object(owner, paths)?;
            let source = new_drop_source();
            let mut effect = DROPEFFECT(0);
            let hr = DoDragDrop(
                &data_obj,
                &source,
                DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
                &mut effect,
            );
            Some(hr == DRAGDROP_S_DROP && (effect & DROPEFFECT_MOVE) != DROPEFFECT(0))
        })()
        .unwrap_or(false);
        if ole_ok {
            OleUninitialize();
        }
        if owner.0 != 0 {
            // Release Slint's TouchArea grab after the synchronous OLE drag loop ends.
            let _ = PostMessageW(Some(owner.hwnd()), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
        moved
    }
}

// =====================================================================
// Inbound OLE Drop Target (IDropTarget)
// =====================================================================

#[repr(C)]
struct LotusDropTarget {
    vtbl: *const IDropTarget_Vtbl,
    refs: AtomicU32,
    hwnd: HWND,
    current_paths: RefCell<Vec<PathBuf>>,
    on_drag_over: DragOverCallback,
    on_drag_leave: DragLeaveCallback,
    on_drop: DropCallback,
}

static DROP_TARGET_VTBL: IDropTarget_Vtbl = IDropTarget_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: drop_target_query_interface,
        AddRef: drop_target_add_ref,
        Release: drop_target_release,
    },
    DragEnter: drop_target_drag_enter,
    DragOver: drop_target_drag_over,
    DragLeave: drop_target_drag_leave,
    Drop: drop_target_drop,
};

unsafe extern "system" fn drop_target_query_interface(
    this: *mut core::ffi::c_void,
    iid: *const GUID,
    interface: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let iid = &*iid;
    if *iid == IDropTarget::IID || *iid == windows::core::IUnknown::IID {
        *interface = this;
        drop_target_add_ref(this);
        S_OK
    } else {
        *interface = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn drop_target_add_ref(this: *mut core::ffi::c_void) -> u32 {
    let obj = &*(this as *const LotusDropTarget);
    obj.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn drop_target_release(this: *mut core::ffi::c_void) -> u32 {
    let obj = &*(this as *const LotusDropTarget);
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut LotusDropTarget));
    }
    prev - 1
}

unsafe fn screen_to_client(hwnd: HWND, pt: POINTL) -> (i32, i32) {
    let mut client = POINT { x: pt.x, y: pt.y };
    let _ = ScreenToClient(hwnd, &mut client);
    (client.x, client.y)
}

fn modifiers_from_key_state(flags: MODIFIERKEYS_FLAGS) -> DropModifiers {
    DropModifiers {
        shift: (flags & MK_SHIFT) != MODIFIERKEYS_FLAGS(0),
        ctrl: (flags & MK_CONTROL) != MODIFIERKEYS_FLAGS(0),
    }
}

unsafe fn extract_data_object_paths(data_obj: &IDataObject) -> Vec<PathBuf> {
    const CF_HDROP: u16 = 15;
    let fmt = FORMATETC {
        cfFormat: CF_HDROP,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(mut medium) = data_obj.GetData(&fmt) else {
        return Vec::new();
    };
    let paths = extract_hdrop_paths(HDROP(medium.u.hGlobal.0));
    ReleaseStgMedium(&mut medium);
    paths
}

unsafe extern "system" fn drop_target_drag_enter(
    this: *mut core::ffi::c_void,
    pdataobj: *mut core::ffi::c_void,
    grfkeystate: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    pdweffect: *mut DROPEFFECT,
) -> HRESULT {
    let dt = &*(this as *const LotusDropTarget);
    let paths = IDataObject::from_raw_borrowed(&pdataobj)
        .map(|obj| extract_data_object_paths(obj))
        .unwrap_or_default();
    *dt.current_paths.borrow_mut() = paths;
    let client_pt = screen_to_client(dt.hwnd, pt);
    let mods = modifiers_from_key_state(grfkeystate);
    let allowed = if pdweffect.is_null() {
        DROPEFFECT_NONE
    } else {
        *pdweffect
    };
    let eff = {
        let paths_ref = dt.current_paths.borrow();
        (dt.on_drag_over)(&paths_ref, client_pt, mods)
    };
    if !pdweffect.is_null() {
        *pdweffect = eff.to_win(allowed);
    }
    S_OK
}

unsafe extern "system" fn drop_target_drag_over(
    this: *mut core::ffi::c_void,
    grfkeystate: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    pdweffect: *mut DROPEFFECT,
) -> HRESULT {
    let dt = &*(this as *const LotusDropTarget);
    let client_pt = screen_to_client(dt.hwnd, pt);
    let mods = modifiers_from_key_state(grfkeystate);
    let allowed = if pdweffect.is_null() {
        DROPEFFECT_NONE
    } else {
        *pdweffect
    };
    let eff = {
        let paths_ref = dt.current_paths.borrow();
        (dt.on_drag_over)(&paths_ref, client_pt, mods)
    };
    if !pdweffect.is_null() {
        *pdweffect = eff.to_win(allowed);
    }
    S_OK
}

unsafe extern "system" fn drop_target_drag_leave(this: *mut core::ffi::c_void) -> HRESULT {
    let dt = &*(this as *const LotusDropTarget);
    dt.current_paths.borrow_mut().clear();
    (dt.on_drag_leave)();
    S_OK
}

unsafe extern "system" fn drop_target_drop(
    this: *mut core::ffi::c_void,
    pdataobj: *mut core::ffi::c_void,
    grfkeystate: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    pdweffect: *mut DROPEFFECT,
) -> HRESULT {
    let dt = &*(this as *const LotusDropTarget);
    let paths = IDataObject::from_raw_borrowed(&pdataobj)
        .map(|obj| extract_data_object_paths(obj))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| dt.current_paths.borrow().clone());
    dt.current_paths.borrow_mut().clear();
    let client_pt = screen_to_client(dt.hwnd, pt);
    let mods = modifiers_from_key_state(grfkeystate);
    let allowed = if pdweffect.is_null() {
        DROPEFFECT_NONE
    } else {
        *pdweffect
    };
    let eff = (dt.on_drag_over)(&paths, client_pt, mods);
    (dt.on_drag_leave)();
    let win_eff = eff.to_win(allowed);
    if !pdweffect.is_null() {
        *pdweffect = win_eff;
    }
    if win_eff != DROPEFFECT_NONE && !paths.is_empty() {
        (dt.on_drop)(paths, client_pt, mods);
    }
    S_OK
}

fn new_drop_target(
    hwnd: HWND,
    on_drag_over: DragOverCallback,
    on_drag_leave: DragLeaveCallback,
    on_drop: DropCallback,
) -> IDropTarget {
    let raw = Box::into_raw(Box::new(LotusDropTarget {
        vtbl: &DROP_TARGET_VTBL,
        refs: AtomicU32::new(1),
        hwnd,
        current_paths: RefCell::new(Vec::new()),
        on_drag_over,
        on_drag_leave,
        on_drop,
    }));
    unsafe { IDropTarget::from_raw(raw as *mut core::ffi::c_void) }
}

unsafe fn bind_data_object(owner: OwnerWindow, paths: &[PathBuf]) -> Option<IDataObject> {
    struct PidlList(Vec<*mut ITEMIDLIST>);
    impl Drop for PidlList {
        fn drop(&mut self) {
            for &pidl in &self.0 {
                if !pidl.is_null() {
                    unsafe { ILFree(Some(pidl as *const ITEMIDLIST)) };
                }
            }
        }
    }

    let mut full_pidls = PidlList(Vec::with_capacity(paths.len()));
    for path in paths {
        let w = wide(path.as_os_str());
        let pidl = ILCreateFromPathW(PCWSTR(w.as_ptr()));
        if !pidl.is_null() {
            full_pidls.0.push(pidl);
        }
    }
    if full_pidls.0.is_empty() {
        return None;
    }

    let mut first_child: *mut ITEMIDLIST = std::ptr::null_mut();
    let parent: IShellFolder =
        SHBindToParent(full_pidls.0[0] as *const ITEMIDLIST, Some(&mut first_child)).ok()?;

    let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(full_pidls.0.len());
    children.push(first_child as *const ITEMIDLIST);
    for &pidl in &full_pidls.0[1..] {
        let child = ILFindLastID(pidl as *const ITEMIDLIST);
        if !child.is_null() {
            children.push(child as *const ITEMIDLIST);
        }
    }

    parent
        .GetUIObjectOf::<IDataObject>(owner.hwnd(), &children, None)
        .ok()
}
