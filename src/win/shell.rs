//! Shell operations: known folders, drives, opening files, the native
//! Properties dialog, and copy/move/delete through `IFileOperation`.
//!
//! `IFileOperation` is the same engine Explorer uses: it shows the native
//! progress dialog, asks before replacing files, supports cancel and undo,
//! and moves deleted items to the Recycle Bin.

use std::path::{Path, PathBuf};

use windows::core::{s, Interface, GUID, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, MoveFileExW, MOVE_FILE_FLAGS,
    WIN32_FIND_DATAW,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_ALL, CLSCTX_INPROC_SERVER, STGM_READ,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DefSubclassProc, FileOperation, IContextMenu, IContextMenu2, IContextMenu3, IFileOperation,
    ILCreateFromPathW, ILFindLastID, ILFree, IShellFolder, IShellItem, IShellLinkW,
    RemoveWindowSubclass, SHBindToParent, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SHGetPathFromIDListW, SHObjectProperties, SetWindowSubclass, ShellExecuteW, ShellLink,
    CMF_ASYNCVERBSTATE, CMF_CANRENAME, CMF_DEFAULTONLY, CMF_EXPLORE, CMF_NORMAL,
    CMINVOKECOMMANDINFO, FILEOPERATION_FLAGS, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_WANTNUKEWARNING, KNOWN_FOLDER_FLAG, SHOP_FILEPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DeleteMenu, DestroyMenu, GetCursorPos, GetMenuItemCount, GetMenuItemID,
    InsertMenuW, LoadCursorW, PeekMessageW, PostMessageW, SetCursor, SetForegroundWindow,
    TrackPopupMenuEx, HTCLIENT, IDC_ARROW, MF_BYPOSITION, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG,
    PM_REMOVE, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    WM_DRAWITEM, WM_ENTERMENULOOP, WM_INITMENUPOPUP, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MENUCHAR,
    WM_NULL, WM_SETCURSOR,
};

use super::{path_from_wide, wide, OwnerWindow};

pub use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos,
};

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let path = path_from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0 as *const core::ffi::c_void));
        Some(path)
    }
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    /// Root path, e.g. `C:\`.
    pub root: PathBuf,
    /// Shell display name, e.g. "Local Disk (C:)".
    pub name: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Lists mounted drive letters. May block on slow / disconnected network
/// drives, so call from a background thread.
pub fn drives() -> Vec<DriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut result = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = PathBuf::from(format!("{letter}:\\"));
        let root_w = wide(root.as_os_str());
        // 1 = DRIVE_NO_ROOT_DIR, 0 = DRIVE_UNKNOWN
        let kind = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if kind <= 1 {
            continue;
        }
        let (mut free, mut total) = (0u64, 0u64);
        let _ = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(root_w.as_ptr()),
                Some(&mut free),
                Some(&mut total),
                None,
            )
        };
        let name = super::icons::display_name(&root).unwrap_or_else(|| format!("{letter}:"));
        result.push(DriveInfo {
            root,
            name,
            total_bytes: total,
            free_bytes: free,
        });
    }
    result
}

/// Opens a file or folder with its default application.
pub fn open(path: &Path) -> Result<(), String> {
    let file = wide(path.as_os_str());
    let dir = path.parent().map(|p| wide(p.as_os_str()));
    let verb = wide("open");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value > 32 on success.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open \"{}\".", path.display()))
    }
}

/// Opens Windows Terminal in `dir`, falling back to Command Prompt.
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!(
            "\"{}\" is not an accessible folder.",
            dir.display()
        ));
    }
    let dir_text = dir.to_string_lossy().replace('"', "");
    if shell_execute("wt.exe", &format!("-d \"{dir_text}\"")) {
        return Ok(());
    }
    if shell_execute("cmd.exe", &format!("/K cd /d \"{dir_text}\"")) {
        return Ok(());
    }
    Err("Windows could not start a terminal for this folder.".into())
}

fn shell_execute(file: &str, args: &str) -> bool {
    let file_w = wide(file);
    let args_w = wide(args);
    let verb_w = wide("open");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(file_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value > 32 on success.
    result.0 as isize > 32
}

/// Shows the native Properties dialog for a single path. Must be called on
/// the UI thread (an STA thread with a message loop).
pub fn show_properties(owner: OwnerWindow, path: &Path) -> bool {
    let path = wide(path.as_os_str());
    unsafe {
        SHObjectProperties(
            Some(owner.hwnd()),
            SHOP_FILEPATH,
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
        )
        .as_bool()
    }
}

/// Shows the native Properties dialog for one or multiple paths. For a single
/// path this uses `SHObjectProperties`; for a multi-selection it invokes the
/// `"properties"` verb on the items' shared `IContextMenu` (`SHMultiFileProperties`).
/// Must be called on the UI thread.
pub fn show_properties_multi(owner: OwnerWindow, paths: &[PathBuf]) -> bool {
    match paths {
        [] => false,
        [one] => show_properties(owner, one),
        many => {
            let _com = super::ComGuard::new();
            unsafe {
                let Some(cm) = bind_context_menu(owner, many) else {
                    return show_properties(owner, &many[0]);
                };
                if let Ok(hmenu) = CreatePopupMenu() {
                    let _ = cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_DEFAULTONLY);
                    let info = CMINVOKECOMMANDINFO {
                        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                        hwnd: owner.hwnd(),
                        lpVerb: s!("properties"),
                        nShow: SW_SHOWNORMAL.0,
                        ..Default::default()
                    };
                    let ok = cm.InvokeCommand(&info).is_ok();
                    let _ = DestroyMenu(hmenu);
                    if ok {
                        return true;
                    }
                }
                show_properties(owner, &many[0])
            }
        }
    }
}

/// One extra (Lotus-specific) entry added to the native context menu.
pub enum MenuExtra {
    Item {
        id: u32,
        label: String,
        enabled: bool,
    },
    Separator,
}

/// Outcome of [`show_context_menu`].
#[derive(Debug, PartialEq, Eq)]
pub enum MenuResult {
    /// The menu was dismissed.
    None,
    /// A native Shell command was invoked.
    Invoked,
    /// One of the caller's [`MenuExtra`] items was chosen.
    Extra(u32),
    /// A native verb listed in `intercept` was chosen; the caller handles it.
    Verb(String),
}

/// What the native menu is shown for.
pub enum MenuTarget<'a> {
    /// Items that share one parent folder.
    Items(&'a [PathBuf]),
    /// The empty background of a folder.
    Background(&'a Path),
}

const EXTRA_ID_BASE: u32 = 0x8000;
const GCS_VERBW: u32 = 4;

unsafe fn warm_up_menu(cm: Option<IContextMenu>) {
    if let Some(cm) = cm {
        if let Ok(hmenu) = CreatePopupMenu() {
            let _ = cm.QueryContextMenu(
                hmenu,
                0,
                1,
                0x7FFF,
                CMF_NORMAL | CMF_EXPLORE | CMF_ASYNCVERBSTATE,
            );
            let _ = DestroyMenu(hmenu);
        }
    }
}

/// Pre-loads Shell context menu extensions (directory, background, and file
/// handlers) on a background STA thread so the first right-click in the UI
/// appears without cold-start DLL loading lag or a wait cursor.
pub fn warm_up_context_menu() {
    let _com = super::ComGuard::new();
    let dir = std::env::temp_dir();
    let probe_file = dir.join(format!("lotus-warmup-{}.txt", std::process::id()));
    let created = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_file)
        .is_ok();
    unsafe {
        warm_up_menu(bind_context_menu(
            OwnerWindow::default(),
            std::slice::from_ref(&dir),
        ));
        warm_up_menu(bind_background_menu(OwnerWindow::default(), &dir));
        if created {
            warm_up_menu(bind_context_menu(
                OwnerWindow::default(),
                std::slice::from_ref(&probe_file),
            ));
        }
    }
    if created {
        let _ = std::fs::remove_file(&probe_file);
    }
}

/// Converts window-relative physical client coordinates to screen coordinates.
pub fn client_to_screen(owner: OwnerWindow, x: i32, y: i32) -> (i32, i32) {
    if owner.0 == 0 {
        return cursor_screen_pos();
    }
    let mut pt = POINT { x, y };
    unsafe {
        let _ = ClientToScreen(owner.hwnd(), &mut pt);
    }
    (pt.x, pt.y)
}

/// Current cursor position on screen (`GetCursorPos`), used for keyboard-opened menus.
pub fn cursor_screen_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    (pt.x, pt.y)
}

unsafe fn set_arrow_cursor() {
    if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
        SetCursor(Some(arrow));
    }
}

/// Displays the native Windows Shell context menu (`IContextMenu`) at `pos`
/// (screen coordinates), with Lotus `extras` inserted at the top.
/// Native verbs listed in `intercept` (e.g. `open`, `rename`) are not invoked
/// but returned so Lotus can handle them itself.
/// Forwards owner-draw and submenu messages to `IContextMenu2` / `IContextMenu3`.
/// Must be called on the UI thread (`defer`).
pub fn show_context_menu(
    owner: OwnerWindow,
    target: MenuTarget,
    screen_pos: (i32, i32),
    extras: &[MenuExtra],
    intercept: &[&str],
) -> MenuResult {
    let _com = super::ComGuard::new();
    unsafe {
        let (cm, flags) = match target {
            MenuTarget::Items(paths) => (
                bind_context_menu(owner, paths),
                CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME | CMF_ASYNCVERBSTATE,
            ),
            MenuTarget::Background(dir) => (
                bind_background_menu(owner, dir),
                CMF_NORMAL | CMF_EXPLORE | CMF_ASYNCVERBSTATE,
            ),
        };
        if cm.is_none() && extras.is_empty() {
            return MenuResult::None;
        }
        let Ok(hmenu) = CreatePopupMenu() else {
            return MenuResult::None;
        };
        let cm = cm.filter(|cm| cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, flags).is_ok());

        let has_extra_paste = extras.iter().any(|e| {
            matches!(
                e,
                MenuExtra::Item {
                    id: EXTRA_PASTE,
                    ..
                }
            )
        });
        if has_extra_paste {
            if let Some(cm) = &cm {
                // Lotus provides its own Paste (with conflict handling); drop the
                // native duplicates so the menu has one of each.
                let count = GetMenuItemCount(Some(hmenu));
                for pos in (0..count).rev() {
                    let id = GetMenuItemID(hmenu, pos);
                    if id == 0 || id == u32::MAX || id > 0x7FFF {
                        continue;
                    }
                    let verb = command_verb(cm, (id - 1) as usize);
                    if matches!(verb.as_deref(), Some("paste") | Some("pastelink")) {
                        let _ = DeleteMenu(hmenu, pos as u32, MF_BYPOSITION);
                    }
                }
            }
        }

        // Insert extras at the top; after the default "Open" item when the
        // native menu starts with one, like Explorer's "Open in new tab".
        let mut pos: u32 = 0;
        if let Some(cm) = &cm {
            let first = GetMenuItemID(hmenu, 0);
            if first != 0 && first != u32::MAX && first <= 0x7FFF {
                if let Some(v) = command_verb(cm, (first - 1) as usize) {
                    if v == "open" || v == "explore" {
                        pos = 1;
                    }
                }
            }
        }
        let has_native = cm.is_some() && GetMenuItemCount(Some(hmenu)) > 0;
        for extra in extras {
            match extra {
                MenuExtra::Item { id, label, enabled } => {
                    let text = wide(label.as_str());
                    let mut flags = MF_BYPOSITION | MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    let _ = InsertMenuW(
                        hmenu,
                        pos,
                        flags,
                        (EXTRA_ID_BASE + id) as usize,
                        PCWSTR(text.as_ptr()),
                    );
                }
                MenuExtra::Separator => {
                    let _ =
                        InsertMenuW(hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
            pos += 1;
        }
        if has_native && !extras.is_empty() {
            let _ = InsertMenuW(hmenu, pos, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
        }

        let ctx = MenuSubclassCtx {
            cm2: cm.as_ref().and_then(|c| c.cast::<IContextMenu2>().ok()),
            cm3: cm.as_ref().and_then(|c| c.cast::<IContextMenu3>().ok()),
        };
        let subclass = MenuSubclassGuard::install(owner, &ctx);

        // Clear any wait cursor set by Shell extensions before showing the menu.
        set_arrow_cursor();
        // Win32 requires the owner window to be foreground before TrackPopupMenuEx,
        // otherwise the native menu immediately dismisses itself.
        let _ = SetForegroundWindow(owner.hwnd());
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN).0,
            screen_pos.0,
            screen_pos.1,
            owner.hwnd(),
            None,
        );
        let _ = PostMessageW(Some(owner.hwnd()), WM_NULL, WPARAM(0), LPARAM(0));
        drop(subclass);
        drop(ctx);
        if cmd.0 == 0 && owner.0 != 0 {
            // Consume any queued dismissing left-click so it doesn't start a
            // marquee selection in Slint after the menu closes. Leave right-clicks
            // intact so right-clicking another item immediately opens its menu.
            let mut msg = MSG::default();
            while PeekMessageW(
                &mut msg,
                Some(owner.hwnd()),
                WM_LBUTTONDOWN,
                WM_LBUTTONDOWN,
                PM_REMOVE,
            )
            .as_bool()
            {}
        }

        let chosen = cmd.0 as u32;
        let result = if chosen == 0 {
            MenuResult::None
        } else if chosen > EXTRA_ID_BASE {
            MenuResult::Extra(chosen - EXTRA_ID_BASE)
        } else if let Some(cm) = &cm {
            let verb_id = (chosen as usize).saturating_sub(1);
            match command_verb(cm, verb_id) {
                Some(v) if intercept.contains(&v.as_str()) => MenuResult::Verb(v),
                _ => {
                    let info = CMINVOKECOMMANDINFO {
                        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                        hwnd: owner.hwnd(),
                        lpVerb: PCSTR(verb_id as *const u8),
                        nShow: SW_SHOWNORMAL.0,
                        ..Default::default()
                    };
                    if cm.InvokeCommand(&info).is_ok() {
                        MenuResult::Invoked
                    } else {
                        MenuResult::None
                    }
                }
            }
        } else {
            MenuResult::None
        };
        drop(cm);
        let _ = DestroyMenu(hmenu);
        set_arrow_cursor();
        result
    }
}

/// Extra-item id that marks Lotus's own Paste entry (native Paste is removed).
pub const EXTRA_PASTE: u32 = 6;

/// Canonical (language-independent) verb of a native menu command, lowercased.
unsafe fn command_verb(cm: &IContextMenu, verb_id: usize) -> Option<String> {
    let mut buf = [0u16; 128];
    cm.GetCommandString(
        verb_id,
        GCS_VERBW,
        None,
        PSTR(buf.as_mut_ptr() as *mut u8),
        buf.len() as u32,
    )
    .ok()?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let verb = String::from_utf16_lossy(&buf[..len]).to_lowercase();
    (!verb.is_empty()).then_some(verb)
}

/// Binds the background `IContextMenu` of folder `dir` (what Explorer shows
/// when right-clicking empty space: Properties, shell extensions, ...).
unsafe fn bind_background_menu(owner: OwnerWindow, dir: &Path) -> Option<IContextMenu> {
    let w = wide(dir.as_os_str());
    let pidl = ILCreateFromPathW(PCWSTR(w.as_ptr()));
    if pidl.is_null() {
        return None;
    }
    let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
    let folder: Option<IShellFolder> = SHBindToParent(pidl as *const ITEMIDLIST, Some(&mut child))
        .ok()
        .and_then(|parent: IShellFolder| {
            parent
                .BindToObject::<_, IShellFolder>(child as *const ITEMIDLIST, None)
                .ok()
        });
    let menu = folder.and_then(|f| f.CreateViewObject::<IContextMenu>(owner.hwnd()).ok());
    ILFree(Some(pidl as *const ITEMIDLIST));
    menu
}

const MENU_SUBCLASS_ID: usize = 0x4C4F_4D4E; // "LOMN"

struct MenuSubclassCtx {
    cm2: Option<IContextMenu2>,
    cm3: Option<IContextMenu3>,
}

struct MenuSubclassGuard {
    hwnd: HWND,
    installed: bool,
}

impl MenuSubclassGuard {
    unsafe fn install(owner: OwnerWindow, ctx: &MenuSubclassCtx) -> Self {
        let hwnd = owner.hwnd();
        let installed = if owner.0 != 0 {
            SetWindowSubclass(
                hwnd,
                Some(menu_subclass_proc),
                MENU_SUBCLASS_ID,
                ctx as *const MenuSubclassCtx as usize,
            )
            .as_bool()
        } else {
            false
        };
        MenuSubclassGuard { hwnd, installed }
    }
}

impl Drop for MenuSubclassGuard {
    fn drop(&mut self) {
        if self.installed {
            unsafe {
                let _ = RemoveWindowSubclass(self.hwnd, Some(menu_subclass_proc), MENU_SUBCLASS_ID);
            }
        }
    }
}

unsafe extern "system" fn menu_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    if msg == WM_LBUTTONDOWN {
        return LRESULT(0);
    }
    if msg == WM_ENTERMENULOOP {
        set_arrow_cursor();
    }
    if msg == WM_SETCURSOR && (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
        set_arrow_cursor();
        return LRESULT(1);
    }
    if let Some(ctx) = (dwrefdata as *const MenuSubclassCtx).as_ref() {
        match msg {
            WM_MENUCHAR => {
                if let Some(cm3) = &ctx.cm3 {
                    let mut res = LRESULT(0);
                    if cm3
                        .HandleMenuMsg2(msg, wparam, lparam, Some(&mut res))
                        .is_ok()
                    {
                        return res;
                    }
                }
            }
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM => {
                if let Some(cm3) = &ctx.cm3 {
                    let mut res = LRESULT(0);
                    if cm3
                        .HandleMenuMsg2(msg, wparam, lparam, Some(&mut res))
                        .is_ok()
                    {
                        return if msg == WM_INITMENUPOPUP {
                            LRESULT(0)
                        } else {
                            LRESULT(1)
                        };
                    }
                } else if let Some(cm2) = &ctx.cm2 {
                    if cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                        return if msg == WM_INITMENUPOPUP {
                            LRESULT(0)
                        } else {
                            LRESULT(1)
                        };
                    }
                }
            }
            _ => {}
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Binds an `IContextMenu` for one or more items located in the same parent folder.
unsafe fn bind_context_menu(owner: OwnerWindow, paths: &[PathBuf]) -> Option<IContextMenu> {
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
    // All items must share one parent: their child ids are resolved
    // relative to the first item's parent folder.
    let first = paths.first()?;
    let parent_dir = first.parent();
    if paths.iter().any(|p| p.parent() != parent_dir) {
        return None;
    }
    let first_w = wide(first.as_os_str());
    let first_pidl = ILCreateFromPathW(PCWSTR(first_w.as_ptr()));
    if first_pidl.is_null() {
        return None;
    }
    full_pidls.0.push(first_pidl);

    let mut first_child: *mut ITEMIDLIST = std::ptr::null_mut();
    let parent: IShellFolder =
        SHBindToParent(first_pidl as *const ITEMIDLIST, Some(&mut first_child)).ok()?;

    let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
    children.push(first_child as *const ITEMIDLIST);
    for path in &paths[1..] {
        if let Some(name) = path.file_name() {
            let w_name = wide(name);
            let mut child_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if parent
                .ParseDisplayName(
                    owner.hwnd(),
                    None,
                    PCWSTR(w_name.as_ptr()),
                    None,
                    &mut child_pidl,
                    std::ptr::null_mut(),
                )
                .is_ok()
                && !child_pidl.is_null()
            {
                full_pidls.0.push(child_pidl);
                children.push(child_pidl as *const ITEMIDLIST);
                continue;
            }
        }
        let w = wide(path.as_os_str());
        let pidl = ILCreateFromPathW(PCWSTR(w.as_ptr()));
        if !pidl.is_null() {
            full_pidls.0.push(pidl);
            let child = ILFindLastID(pidl as *const ITEMIDLIST);
            if !child.is_null() {
                children.push(child as *const ITEMIDLIST);
            }
        }
    }

    parent
        .GetUIObjectOf::<IContextMenu>(owner.hwnd(), &children, None)
        .ok()
}

/// Resolves a Windows `.lnk` shortcut file to its target filesystem path.
/// Requires COM (`ComGuard`) on the calling thread.
pub fn resolve_shortcut(path: &Path) -> Option<PathBuf> {
    let is_lnk = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    if !is_lnk {
        return None;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = link.cast().ok()?;
        let path_w = wide(path.as_os_str());
        persist.Load(PCWSTR(path_w.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        let mut data = WIN32_FIND_DATAW::default();
        if link.GetPath(&mut buf, &mut data, 0).is_ok() {
            let target = path_from_wide(&buf);
            if !target.as_os_str().is_empty() {
                return Some(target);
            }
        }
        // Fallback: resolve from the shortcut's PIDL.
        if let Ok(pidl) = link.GetIDList() {
            if !pidl.is_null() {
                let mut id_buf = [0u16; 260];
                let ok = SHGetPathFromIDListW(pidl as *const ITEMIDLIST, &mut id_buf).as_bool();
                CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
                if ok {
                    let target = path_from_wide(&id_buf);
                    if !target.as_os_str().is_empty() {
                        return Some(target);
                    }
                }
            }
        }
        None
    }
}

/// If `path` is a `.lnk` shortcut whose target is an existing directory,
/// returns that target directory path so Lotus can navigate into it directly.
pub fn resolve_folder_shortcut(path: &Path) -> Option<PathBuf> {
    let target = resolve_shortcut(path)?;
    target.is_dir().then_some(target)
}

/// Renames without ever replacing an existing file (no MOVEFILE_REPLACE_EXISTING).
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let from = wide(from.as_os_str());
    let to = wide(to.as_os_str());
    unsafe {
        MoveFileExW(
            PCWSTR(from.as_ptr()),
            PCWSTR(to.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

#[derive(Clone, Debug)]
pub enum FileOp {
    Copy {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// `recycle: false` deletes permanently.
    Delete { paths: Vec<PathBuf>, recycle: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileOpOutcome {
    Completed,
    /// The user cancelled or skipped at least one item.
    Aborted,
}

/// Runs a file operation through the Shell. Blocks until done (the Shell
/// shows its own progress UI); call on a background thread holding a
/// [`super::ComGuard`].
pub fn run_file_operation(owner: OwnerWindow, op: &FileOp) -> Result<FileOpOutcome, String> {
    unsafe {
        let fo: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|e| format!("Could not start the file operation: {}", e.message()))?;
        if owner.0 != 0 {
            let _ = fo.SetOwnerWindow(owner.hwnd());
        }

        let flags = match op {
            FileOp::Copy { .. } | FileOp::Move { .. } => FOF_ALLOWUNDO.0 | FOF_NOCONFIRMMKDIR.0,
            // Lotus already asked for confirmation; WANTNUKEWARNING still warns
            // if an item cannot go to the Recycle Bin.
            FileOp::Delete { recycle: true, .. } => {
                FOF_ALLOWUNDO.0
                    | FOF_NOCONFIRMATION.0
                    | FOF_WANTNUKEWARNING.0
                    | FOFX_RECYCLEONDELETE.0
            }
            FileOp::Delete { recycle: false, .. } => FOF_NOCONFIRMATION.0,
        };
        fo.SetOperationFlags(FILEOPERATION_FLAGS(flags))
            .map_err(|e| e.message().to_string())?;

        match op {
            FileOp::Copy { sources, dest } | FileOp::Move { sources, dest } => {
                let dest_item = shell_item(dest)?;
                for src in sources {
                    let item = shell_item(src)?;
                    let result = if matches!(op, FileOp::Copy { .. }) {
                        fo.CopyItem(&item, &dest_item, PCWSTR::null(), None)
                    } else {
                        fo.MoveItem(&item, &dest_item, PCWSTR::null(), None)
                    };
                    result.map_err(|e| e.message().to_string())?;
                }
            }
            FileOp::Delete { paths, .. } => {
                for path in paths {
                    fo.DeleteItem(&shell_item(path)?, None)
                        .map_err(|e| e.message().to_string())?;
                }
            }
        }

        match fo.PerformOperations() {
            Ok(()) => {}
            // ERROR_CANCELLED / user abort is reported via GetAnyOperationsAborted.
            Err(e) if e.code().0 as u32 == 0x8007_04C7 => return Ok(FileOpOutcome::Aborted),
            Err(e) => return Err(e.message().to_string()),
        }
        let aborted = fo
            .GetAnyOperationsAborted()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        Ok(if aborted {
            FileOpOutcome::Aborted
        } else {
            FileOpOutcome::Completed
        })
    }
}

fn shell_item(path: &Path) -> Result<IShellItem, String> {
    let w = wide(path.as_os_str());
    unsafe { SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None) }
        .map_err(|_| format!("\"{}\" could not be found.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lotus-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rename_never_replaces() {
        let dir = temp_dir("rename");
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        assert!(rename_no_replace(&dir.join("a.txt"), &dir.join("b.txt")).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "b");
        rename_no_replace(&dir.join("a.txt"), &dir.join("c.txt")).unwrap();
        assert!(dir.join("c.txt").exists() && !dir.join("a.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shell_copy_move_delete() {
        let _com = crate::win::ComGuard::new();
        let dir = temp_dir("fileop");
        let src = dir.join("src");
        let dest = dir.join("dest");
        std::fs::create_dir_all(src.join("nested")).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(src.join("nested").join("f.txt"), "x").unwrap();
        std::fs::write(dir.join("loose.txt"), "y").unwrap();
        let owner = OwnerWindow::default();

        let copy = FileOp::Copy {
            sources: vec![src.clone()],
            dest: dest.clone(),
        };
        assert_eq!(
            run_file_operation(owner, &copy).unwrap(),
            FileOpOutcome::Completed
        );
        assert!(dest.join("src").join("nested").join("f.txt").exists());
        assert!(src.exists(), "copy keeps the source");

        let mv = FileOp::Move {
            sources: vec![dir.join("loose.txt")],
            dest: dest.clone(),
        };
        assert_eq!(
            run_file_operation(owner, &mv).unwrap(),
            FileOpOutcome::Completed
        );
        assert!(dest.join("loose.txt").exists() && !dir.join("loose.txt").exists());

        // Permanent delete in tests so the Recycle Bin is not touched.
        let del = FileOp::Delete {
            paths: vec![dest.join("loose.txt"), src.clone()],
            recycle: false,
        };
        assert_eq!(
            run_file_operation(owner, &del).unwrap(),
            FileOpOutcome::Completed
        );
        assert!(!dest.join("loose.txt").exists() && !src.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolves_folder_and_file_shortcuts() {
        let _com = crate::win::ComGuard::new();
        let dir = temp_dir("shortcut");
        let target_folder = dir.join("TargetFolder");
        let target_file = dir.join("TargetFile.txt");
        std::fs::create_dir_all(&target_folder).unwrap();
        std::fs::write(&target_file, "hello").unwrap();

        let folder_lnk = dir.join("folder.lnk");
        let file_lnk = dir.join("file.lnk");

        for (target, lnk) in [(&target_folder, &folder_lnk), (&target_file, &file_lnk)] {
            unsafe {
                let link: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
                let target_w = wide(target.as_os_str());
                link.SetPath(PCWSTR(target_w.as_ptr())).unwrap();
                let persist: IPersistFile = link.cast().unwrap();
                let lnk_w = wide(lnk.as_os_str());
                persist.Save(PCWSTR(lnk_w.as_ptr()), true).unwrap();
            }
        }

        // IShellLinkW expands 8.3 short paths (e.g. RUNNER~1 -> runneradmin), so
        // compare canonicalized paths.
        let want_folder = std::fs::canonicalize(&target_folder).unwrap();
        let want_file = std::fs::canonicalize(&target_file).unwrap();
        assert_eq!(
            resolve_shortcut(&folder_lnk).map(|p| std::fs::canonicalize(p).unwrap()),
            Some(want_folder.clone())
        );
        assert_eq!(
            resolve_folder_shortcut(&folder_lnk).map(|p| std::fs::canonicalize(p).unwrap()),
            Some(want_folder)
        );
        assert_eq!(
            resolve_shortcut(&file_lnk).map(|p| std::fs::canonicalize(p).unwrap()),
            Some(want_file)
        );
        assert_eq!(resolve_folder_shortcut(&file_lnk), None);
        assert_eq!(resolve_shortcut(&dir.join("not_a_link.txt")), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn binds_shell_context_menu_with_items() {
        use windows::Win32::UI::WindowsAndMessaging::GetMenuItemCount;
        let _com = crate::win::ComGuard::new();
        let dir = temp_dir("ctxmenu");
        let file = dir.join("sample.txt");
        std::fs::write(&file, "hello").unwrap();

        unsafe {
            let cm = bind_context_menu(OwnerWindow::default(), &[file])
                .expect("expected IContextMenu for temp file");
            let hmenu = CreatePopupMenu().unwrap();
            cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE)
                .unwrap();
            let count = GetMenuItemCount(Some(hmenu));
            let _ = DestroyMenu(hmenu);
            assert!(count > 0, "expected native shell menu items, got {count}");
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
