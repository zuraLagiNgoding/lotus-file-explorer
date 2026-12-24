//! Application controller: owns all state, reacts to UI callbacks, starts
//! background jobs and pushes results back into the Slint UI.
//!
//! Submodules:
//! - [`commands`]: command dispatch, keyboard/mouse actions, shortcuts, context menus.
//! - [`file_ops`]: clipboard, drag-and-drop, create/rename/delete, dialogs.
//! - [`sync`]: theme management and Rust → Slint UI state synchronization.

mod batch_rename;
mod command_palette;
mod commands;
mod file_ops;
mod path_prompt;
mod storage_analyzer;
mod sync;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::config::{Config, ViewMode};
use crate::fs_scan::{self, FsEntry};
use crate::location::Location;
use crate::media;
use crate::tabs::{
    decode_session_entry, PaneLayoutRect, SplitNode, SplitOrientation, Tab, TabGroup, ViewOptions,
};
use crate::win::drag_drop::TabIpcMsg;
use crate::win::icons::RgbaImage;
use crate::win::shell::{self, DriveInfo};
use crate::win::{self, ComGuard, OwnerWindow};
use crate::{AppWindow, PaneRect, ShortcutInfo, TabItem};
use lotus::cli_target::OpenTarget;
use lotus::ipc::CliIpcMsg;

/// Maximum thumbnails retained as `slint::Image` inside one tab.
const MAX_TAB_THUMBS: usize = 200;
/// Extra items prefetched before and after the visible Grid viewport.
const THUMB_PREFETCH_ITEMS: usize = 24;
/// Opening more files than this at once requires the user to do it in batches.
const MAX_FILES_TO_OPEN: usize = 16;

thread_local! {
    static CONTROLLER: RefCell<Option<Rc<RefCell<Controller>>>> = const { RefCell::new(None) };
}

/// Runs `f` on the UI thread with the controller. Safe to call from any thread.
pub fn post(f: impl FnOnce(&mut Controller) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(f));
}

/// Runs `f` with the controller (UI thread only).
pub(super) fn with(f: impl FnOnce(&mut Controller)) {
    let ctrl = CONTROLLER.with(|c| c.borrow().clone());
    if let Some(ctrl) = ctrl {
        match ctrl.try_borrow_mut() {
            Ok(mut c) => f(&mut c),
            Err(_) => eprintln!("lotus: re-entrant controller access ignored"),
        }
    }
}

/// Runs `f` on the UI thread after the current callback returns (used for
/// Shell calls that may pump messages and re-enter the UI).
pub(super) fn defer(f: impl FnOnce() + 'static) {
    slint::Timer::single_shot(Duration::ZERO, f);
}

#[derive(Clone)]
pub(super) struct Clipboard {
    pub(super) paths: Vec<PathBuf>,
    pub(super) cut: bool,
}

/// An in-memory undoable file operation initiated inside Lotus.
pub(super) enum UndoEntry {
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    BatchRename {
        pairs: Vec<(PathBuf, PathBuf)>,
    },
    /// `(orig_dir, moved_paths)` groups for reversing a move.
    Move {
        groups: Vec<(PathBuf, Vec<PathBuf>)>,
    },
}

pub(super) enum PendingDialog {
    NewFolder(PathBuf),
    NewFile(PathBuf),
    Delete {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    Message,
}

/// A sidebar "place" (known folder).
pub(super) struct Place {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    pub(super) path: PathBuf,
}

/// Tracks the most recent primary click in a file view so double-click
/// activation works reliably even right after entering a folder.
pub(super) struct LastClick {
    pub(super) tab_id: u64,
    pub(super) generation: u64,
    pub(super) path: PathBuf,
    pub(super) at: Instant,
}

/// How the window was launched.
#[derive(Clone, Debug)]
pub enum StartupMode {
    Session,
    OpenInSession(Location),
    OpenTarget { target: OpenTarget, detached: bool },
    Detach(Location),
    DetachSplit(SplitOrientation, Vec<Location>),
    DetachEncoded(String),
}

fn target_location(target: &OpenTarget) -> (Location, Option<PathBuf>) {
    match target {
        OpenTarget::Directory(dir) => (Location::Folder(dir.clone()), None),
        OpenTarget::File { parent, file } => {
            (Location::Folder(parent.clone()), Some(file.clone()))
        }
    }
}

/// Whether the user is dragging a tab from the tab strip or a pane header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DragSource {
    Tab(usize),
    Pane(usize),
}

/// Active tab/pane drag state while the user holds the left mouse button.
pub(super) struct TabDragState {
    pub(super) source: DragSource,
    pub(super) title: String,
    pub(super) external_target: Option<OwnerWindow>,
    pub(super) capturing: bool,
}

pub struct Controller {
    pub(super) ui: slint::Weak<AppWindow>,
    pub(super) rt: tokio::runtime::Handle,
    pub(super) owner: OwnerWindow,
    pub(super) config: Config,
    pub(super) system_dark: bool,
    pub(super) detached: bool,

    pub(super) tabs: Vec<TabGroup>,
    pub(super) active: usize,
    pub(super) next_tab_id: u64,
    pub(super) opts: ViewOptions,
    pub(super) clipboard: Option<Clipboard>,

    pub(super) places: Vec<Place>,
    pub(super) drives: Vec<DriveInfo>,
    pub(super) recent_items: Vec<FsEntry>,
    /// Native icon indices for folders / drives shown on Home and in the sidebar.
    pub(super) path_icons: HashMap<PathBuf, i32>,

    pub(super) dialog: Option<PendingDialog>,
    pub(super) batch_rename: crate::batch_rename::BatchRenameState,
    pub(super) storage_analyzer: crate::storage_analyzer::StorageAnalyzerState,
    pub(super) command_palette: crate::command_palette::CommandPaletteState,
    pub(super) path_prompt: crate::path_prompt::PathPromptState,
    pub(super) path_prompt_debounce: slint::Timer,
    pub(super) rename_target: Option<PathBuf>,
    pub(super) context_key: Option<String>,
    pub(super) recent_context_path: Option<PathBuf>,
    pub(super) busy_ops: Vec<String>,
    pub(super) preview_gen: u64,
    pub(super) last_click: Option<LastClick>,
    pub(super) marquee_capturing: bool,
    pub(super) tab_drag: Option<TabDragState>,
    pub(super) split_drop_target_pane: usize,
    pub(super) search_debounce: slint::Timer,
    pub(super) undo_stack: Vec<UndoEntry>,
    pub(super) git_cache: HashMap<PathBuf, (Instant, crate::git::GitQueryResult)>,

    pub(super) tabs_model: Rc<VecModel<TabItem>>,
}

impl Controller {
    /// Creates the controller, wires all callbacks and restores session tabs (or `mode`).
    pub fn install(ui: &AppWindow, rt: tokio::runtime::Handle, mode: StartupMode) {
        let config = Config::load();
        let places = [
            ("desktop", "Desktop", &shell::FOLDERID_Desktop),
            ("downloads", "Downloads", &shell::FOLDERID_Downloads),
            ("documents", "Documents", &shell::FOLDERID_Documents),
            ("pictures", "Pictures", &shell::FOLDERID_Pictures),
            ("music", "Music", &shell::FOLDERID_Music),
            ("videos", "Videos", &shell::FOLDERID_Videos),
        ]
        .into_iter()
        .filter_map(|(key, label, id)| {
            Some(Place {
                key,
                label,
                path: shell::known_folder(id)?,
            })
        })
        .collect();

        let detached = matches!(
            mode,
            StartupMode::Detach(_)
                | StartupMode::DetachSplit(..)
                | StartupMode::DetachEncoded(_)
                | StartupMode::OpenTarget {
                    detached: true,
                    ..
                }
        );
        let mut ctrl = Controller {
            ui: ui.as_weak(),
            rt,
            owner: OwnerWindow::default(),
            opts: ViewOptions {
                show_hidden: config.show_hidden,
                cut: HashSet::new(),
            },
            system_dark: win::system::system_prefers_dark(),
            detached,
            config,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            clipboard: None,
            places,
            drives: Vec::new(),
            recent_items: Vec::new(),
            path_icons: HashMap::new(),
            dialog: None,
            batch_rename: crate::batch_rename::BatchRenameState::new(),
            storage_analyzer: crate::storage_analyzer::StorageAnalyzerState::new(),
            command_palette: crate::command_palette::CommandPaletteState::new(),
            path_prompt: crate::path_prompt::PathPromptState::new(),
            path_prompt_debounce: slint::Timer::default(),
            rename_target: None,
            context_key: None,
            recent_context_path: None,
            busy_ops: Vec::new(),
            preview_gen: 0,
            last_click: None,
            marquee_capturing: false,
            tab_drag: None,
            split_drop_target_pane: 0,
            search_debounce: slint::Timer::default(),
            undo_stack: Vec::new(),
            git_cache: HashMap::new(),
            tabs_model: Rc::new(VecModel::default()),
        };
        debug_assert!(
            crate::shortcuts::validate(crate::shortcuts::SHORTCUTS).is_ok(),
            "shortcut registry contains conflicting bindings"
        );
        ui.set_tabs(ModelRc::from(ctrl.tabs_model.clone()));
        let shortcuts: Vec<ShortcutInfo> = crate::shortcuts::grouped_shortcuts()
            .into_iter()
            .map(|(command, label)| ShortcutInfo {
                command: command.into(),
                label: label.into(),
            })
            .collect();
        ui.set_shortcuts(ModelRc::new(VecModel::from(shortcuts)));
        ui.set_shortcut_new_folder(
            crate::shortcuts::shortcut_label("new-folder")
                .unwrap_or_default()
                .into(),
        );
        ui.set_shortcut_split_vertical(
            crate::shortcuts::shortcut_label("split-vertical")
                .unwrap_or_default()
                .into(),
        );
        ui.set_shortcut_split_horizontal(
            crate::shortcuts::shortcut_label("split-horizontal")
                .unwrap_or_default()
                .into(),
        );
        ui.set_col_date_width(ctrl.config.col_date_width);
        ui.set_col_type_width(ctrl.config.col_type_width);
        ui.set_col_size_width(ctrl.config.col_size_width);
        ui.set_show_preview(ctrl.config.show_preview);

        let requested = match &mode {
            StartupMode::OpenInSession(loc) => Some((loc.clone(), None)),
            StartupMode::OpenTarget {
                target,
                detached: false,
            } => Some(target_location(target)),
            _ => None,
        };
        match mode {
            StartupMode::Detach(loc) => {
                let tab = ctrl.make_tab(loc);
                ctrl.tabs.push(TabGroup::single(tab));
                ctrl.active = 0;
            }
            StartupMode::DetachSplit(orient, locs) => {
                let panes: Vec<Tab> = locs.into_iter().map(|l| ctrl.make_tab(l)).collect();
                if panes.is_empty() {
                    let t = ctrl.make_tab(Location::Home);
                    ctrl.tabs.push(TabGroup::single(t));
                } else {
                    ctrl.tabs.push(TabGroup::from_panes(panes, orient));
                }
                ctrl.active = 0;
            }
            StartupMode::DetachEncoded(encoded) => {
                let (tree, locs) = decode_session_entry(&encoded);
                let panes: Vec<Tab> = locs.into_iter().map(|l| ctrl.make_tab(l)).collect();
                if panes.is_empty() {
                    let t = ctrl.make_tab(Location::Home);
                    ctrl.tabs.push(TabGroup::single(t));
                } else {
                    ctrl.tabs.push(TabGroup::from_tree(panes, tree));
                }
                ctrl.active = 0;
            }
            StartupMode::OpenTarget {
                target,
                detached: true,
            } => {
                let (loc, select) = target_location(&target);
                let mut tab = ctrl.make_tab(loc);
                tab.pending_select = select;
                ctrl.tabs.push(TabGroup::single(tab));
                ctrl.active = 0;
            }
            StartupMode::Session
            | StartupMode::OpenInSession(_)
            | StartupMode::OpenTarget { .. } => {
                // Restore the previous session. Folders are not checked here
                // (a call like `is_dir()` can block on an offline network drive).
                let mut entries: Vec<(SplitNode, Vec<Location>)> = ctrl
                    .config
                    .session_tabs
                    .iter()
                    .map(|k| decode_session_entry(k))
                    .collect();
                let mut active = ctrl.config.active_tab;
                let (requested_loc, requested_select) = match requested {
                    Some((loc, select)) => (Some(loc), select),
                    None => (None, None),
                };
                let mut target_pane: Option<(usize, usize)> = None;
                if let Some(loc) = requested_loc {
                    active = match entries.iter().position(|(_, locs)| locs.contains(&loc)) {
                        Some(existing) => {
                            if requested_select.is_some() {
                                target_pane = entries[existing]
                                    .1
                                    .iter()
                                    .position(|candidate| candidate == &loc)
                                    .map(|pane| (existing, pane));
                            }
                            existing
                        }
                        None => {
                            entries.push((SplitNode::Leaf(0), vec![loc]));
                            let index = entries.len() - 1;
                            if requested_select.is_some() {
                                target_pane = Some((index, 0));
                            }
                            index
                        }
                    };
                }
                if entries.is_empty() {
                    entries.push((SplitNode::Leaf(0), vec![Location::Home]));
                }
                for (tree, locs) in entries {
                    let panes: Vec<Tab> = locs.into_iter().map(|l| ctrl.make_tab(l)).collect();
                    let group = TabGroup::from_tree(panes, tree);
                    ctrl.tabs.push(group);
                }
                ctrl.active = active.min(ctrl.tabs.len() - 1);
                if let Some((group, pane)) = target_pane {
                    if let Some(group) = ctrl.tabs.get_mut(group) {
                        group.active_pane = pane.min(group.pane_count() - 1);
                        if let Some(select) = requested_select {
                            if let Some(tab) = group.pane_mut(pane) {
                                tab.pending_select = Some(select);
                            }
                        }
                    }
                }
            }
        }

        ctrl.apply_theme();
        ctrl.sync_sidebar();
        ctrl.load_places();
        ctrl.spawn_bg(shell::warm_up_context_menu);
        for g in 0..ctrl.tabs.len() {
            let count = ctrl.tabs[g].pane_count();
            for p in 0..count {
                ctrl.load_pane(g, p, false);
                ctrl.update_pane_watch(g, p);
            }
        }
        ctrl.save_session();
        ctrl.sync_all();

        CONTROLLER.with(|c| *c.borrow_mut() = Some(Rc::new(RefCell::new(ctrl))));
        wire_callbacks(ui);
    }

    /// Called once the native window exists.
    pub fn set_owner_window(&mut self, owner: OwnerWindow) {
        self.owner = owner;
        self.apply_theme();
        self.ui()
            .set_window_maximized(win::system::window_is_maximized(owner));
        win::drag_drop::install_window_hooks(
            owner,
            |paths, pt, modifiers| {
                let mut effect = win::drag_drop::DragEffect::None;
                with(|c| effect = c.drag_over(paths, pt, modifiers));
                effect
            },
            || with(|c| c.drag_leave()),
            |paths, pt, modifiers| post(move |c| c.files_dropped(paths, pt, modifiers)),
            || post(|c| c.on_system_theme_change()),
            || post(|c| c.on_system_clipboard_change()),
            |maximized| post(move |c| c.ui().set_window_maximized(maximized)),
            |forward| {
                post(move |c| {
                    if c.dialog.is_none()
                        && !c.path_prompt.open
                        && !c.batch_rename.open
                        && !c.storage_analyzer.open
                    {
                        c.command(if forward { "forward" } else { "back" });
                    }
                })
            },
            |ipc| {
                let mut ok = false;
                with(|c| ok = c.handle_tab_ipc(ipc));
                ok
            },
            |ipc| {
                let mut ok = false;
                with(|c| ok = c.handle_cli_ipc(ipc));
                ok
            },
            || with(|c| c.on_capture_lost()),
        );
    }

    pub(super) fn ui(&self) -> AppWindow {
        self.ui
            .upgrade()
            .expect("UI is alive while the controller runs")
    }

    /// Runs blocking work on Tokio's blocking pool with COM initialized.
    pub(super) fn spawn_bg(&self, job: impl FnOnce() + Send + 'static) {
        self.rt.spawn_blocking(move || {
            let _com = ComGuard::new();
            job();
        });
    }

    pub(super) fn tab(&self) -> &Tab {
        self.tabs[self.active].active_tab()
    }

    pub(super) fn tab_mut(&mut self) -> &mut Tab {
        self.tabs[self.active].active_tab_mut()
    }

    pub(super) fn make_tab(&mut self, location: Location) -> Tab {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        Tab::new(id, location, self.config.default_view)
    }

    pub(super) fn find_pane(&self, tab_id: u64) -> Option<(usize, usize)> {
        for (gi, g) in self.tabs.iter().enumerate() {
            if let Some(pi) = g.find_pane(tab_id) {
                return Some((gi, pi));
            }
        }
        None
    }

    pub(super) fn pane(&self, group: usize, pane: usize) -> Option<&Tab> {
        self.tabs.get(group).and_then(|g| g.pane(pane))
    }

    pub(super) fn pane_mut(&mut self, group: usize, pane: usize) -> Option<&mut Tab> {
        self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane))
    }

    pub(super) fn is_active_pane(&self, group: usize, pane: usize) -> bool {
        group == self.active && self.tabs[group].active_pane == pane
    }

    // =====================================================================
    // Navigation and listing
    // =====================================================================

    pub fn navigate(&mut self, location: Location) {
        if location == self.tab().location {
            self.refresh();
            return;
        }
        let tab = self.tab_mut();
        tab.go_to(location);
        self.after_location_change();
    }

    pub(super) fn handle_cli_ipc(&mut self, msg: CliIpcMsg) -> bool {
        match msg {
            CliIpcMsg::Activate => {
                win::system::bring_to_front(self.owner);
            }
            CliIpcMsg::Open(target) => {
                self.open_target(target);
                win::system::bring_to_front(self.owner);
            }
        }
        true
    }

    fn open_target(&mut self, target: OpenTarget) {
        match target {
            OpenTarget::Directory(dir) => {
                self.navigate(Location::Folder(dir));
            }
            OpenTarget::File { parent, file } => {
                let same_folder = self.tab().location == Location::Folder(parent.clone());
                if same_folder {
                    if !self.tab().loading {
                        if let Some(row) = self.tab().row_of_path(&file) {
                            self.tab_mut().press(row, false, false);
                            self.sync_selection();
                            self.ui().invoke_ensure_visible(row as i32);
                            return;
                        }
                    }
                    self.tab_mut().pending_select = Some(file);
                    self.refresh();
                } else {
                    self.navigate(Location::Folder(parent));
                    self.tab_mut().pending_select = Some(file);
                }
            }
        }
    }

    pub(super) fn after_location_change(&mut self) {
        self.inline_rename_cancelled();
        self.last_click = None;
        if self.marquee_capturing {
            self.marquee_capturing = false;
            win::system::set_mouse_capture(self.owner, false);
        }
        let active = self.active;
        let pane = self.tabs[active].active_pane;
        let tab = self.tabs[active].active_tab_mut();
        tab.search.clear();
        tab.pending_select = None;
        tab.pending_select_set.clear();
        tab.cancel.cancel();
        tab.clear_listing();
        tab.error = None;
        tab.loading = false;
        match tab.location {
            Location::Folder(_) => self.load_pane(active, pane, false),
            _ => self.load_places(),
        }
        self.update_pane_watch(active, pane);
        self.save_session();
        self.sync_all();
        self.ui().invoke_reset_scroll();
    }

    pub(super) fn save_session(&mut self) {
        if self.detached {
            return;
        }
        self.config.session_tabs = self.tabs.iter().map(TabGroup::encode_session).collect();
        self.config.active_tab = self.active;
        self.config.save();
    }

    /// Starts (or stops) a `ReadDirectoryChangesW` watcher for `(group, pane)`.
    pub(super) fn update_pane_watch(&mut self, group: usize, pane: usize) {
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        tab.watch.cancel();
        let Location::Folder(dir) = tab.location.clone() else {
            tab.watch = win::watch::WatchHandle::default();
            return;
        };
        let tab_id = tab.id;
        tab.watch = win::watch::watch_dir(dir.clone(), move || {
            let watched = dir.clone();
            post(move |c| c.on_dir_changed(tab_id, watched));
        });
    }

    pub(super) fn on_dir_changed(&mut self, tab_id: u64, watched_dir: PathBuf) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let busy = !self.busy_ops.is_empty();
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        if tab.location.folder() != Some(watched_dir.as_path()) {
            return;
        }
        if tab.loading || busy {
            // Don't drop the event: list again once the current listing or
            // file operation has finished.
            tab.dirty = true;
            return;
        }
        self.load_pane(group, pane, true);
        self.request_git_status(group, pane, true);
    }

    pub(super) fn refresh(&mut self) {
        let pane = self.tabs[self.active].active_pane;
        match self.tab().location {
            Location::Folder(_) => {
                self.load_pane(self.active, pane, true);
                self.request_git_status(self.active, pane, true);
            }
            _ => self.load_places(),
        }
        self.sync_location();
    }

    /// Asynchronously fetches Git status for `(group, pane)` when inside a
    /// repository, with a short per-repo cache to avoid redundant spawns.
    pub(super) fn request_git_status(&mut self, group: usize, pane: usize, force_refresh: bool) {
        const GIT_CACHE_TTL: Duration = Duration::from_secs(3);

        let Some(dir) = self
            .pane(group, pane)
            .and_then(|t| t.location.folder().map(PathBuf::from))
        else {
            if let Some(tab) = self.pane_mut(group, pane) {
                tab.git_gen = tab.git_gen.wrapping_add(1);
                tab.set_git_state(crate::git::GitQueryResult::NotRepo);
            }
            if self.is_active_pane(group, pane) {
                self.sync_status();
            }
            return;
        };

        let Some(repo_root) = crate::git::find_repo_marker(&dir) else {
            if let Some(tab) = self.pane_mut(group, pane) {
                tab.git_gen = tab.git_gen.wrapping_add(1);
                tab.set_git_state(crate::git::GitQueryResult::NotRepo);
            }
            if self.is_active_pane(group, pane) {
                self.sync_status();
            }
            return;
        };

        if !force_refresh {
            if let Some((fetched_at, cached)) = self.git_cache.get(&repo_root).cloned() {
                if fetched_at.elapsed() < GIT_CACHE_TTL {
                    if let Some(tab) = self.pane_mut(group, pane) {
                        tab.git_gen = tab.git_gen.wrapping_add(1);
                        tab.set_git_state(cached);
                    }
                    if self.is_active_pane(group, pane) {
                        self.sync_status();
                    }
                    return;
                }
            }
        } else {
            self.git_cache.remove(&repo_root);
        }

        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        tab.git_gen = tab.git_gen.wrapping_add(1);
        let git_gen = tab.git_gen;
        let tab_id = tab.id;
        let query_dir = dir;
        let cache_root = repo_root;

        self.spawn_bg(move || {
            let result = crate::git::query_git_status(&query_dir);
            post(move |c| c.git_status_ready(tab_id, git_gen, cache_root, result));
        });
    }

    fn git_status_ready(
        &mut self,
        tab_id: u64,
        git_gen: u64,
        repo_root: PathBuf,
        result: crate::git::GitQueryResult,
    ) {
        self.git_cache
            .insert(repo_root, (Instant::now(), result.clone()));
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        if tab.git_gen != git_gen {
            return;
        }
        tab.set_git_state(result);
        if self.is_active_pane(group, pane) {
            self.sync_status();
        }
    }

    /// Starts listing the folder of `(group, pane)` in the background.
    pub(super) fn load_pane(&mut self, group: usize, pane: usize, keep_selection: bool) {
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        let Location::Folder(path) = tab.location.clone() else {
            return;
        };
        let (generation, cancel) = tab.begin_listing(keep_selection);
        tab.dirty = false;
        let tab_id = tab.id;

        self.request_git_status(group, pane, false);

        self.spawn_bg(move || {
            let entries = match fs_scan::scan_dir(&path, cancel.flag()) {
                Ok(Some(entries)) => entries,
                Ok(None) => return,
                Err(message) => {
                    post(move |c| c.listing_failed(tab_id, generation, message));
                    return;
                }
            };
            media::ensure_icons(entries.iter().map(|e| e.icon));
            let precise: Vec<(usize, PathBuf)> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.needs_path_icon)
                .map(|(i, e)| (i, e.path.clone()))
                .collect();
            post(move |c| c.listing_ready(tab_id, generation, entries));

            // Phase 2: per-file icons (executables, shortcuts, custom folders).
            for chunk in precise.chunks(32) {
                if cancel.is_cancelled() {
                    return;
                }
                let updates: Vec<(usize, i32)> = chunk
                    .iter()
                    .filter_map(|(i, p)| win::icons::path_icon(p).map(|icon| (*i, icon)))
                    .collect();
                media::ensure_icons(updates.iter().map(|u| u.1));
                post(move |c| c.icons_ready(tab_id, generation, updates));
            }
        });
    }

    fn listing_ready(&mut self, tab_id: u64, generation: u64, entries: Vec<FsEntry>) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane)) else {
            return;
        };
        if tab.generation != generation {
            return;
        }
        let scroll_to = tab.set_entries(entries, &self.opts);
        let dirty = tab.dirty;
        let has_active_search = !tab.search.trim().is_empty();
        if dirty && self.busy_ops.is_empty() {
            // The folder changed while this listing was running.
            self.load_pane(group, pane, true);
            return;
        }
        if group == self.active {
            self.sync_location();
            if self.is_active_pane(group, pane) {
                if let Some(row) = scroll_to {
                    self.ui().invoke_ensure_visible(row as i32);
                }
                self.fix_inline_rename_row();
            }
        }
        if has_active_search {
            self.start_search(group, pane);
        } else {
            self.request_thumbnails(group, pane);
        }
    }

    /// Starts (or cancels, if the query is empty) a background recursive search
    /// for `(group, pane)` while immediately filtering already-loaded entries.
    pub(super) fn start_search(&mut self, group: usize, pane: usize) {
        self.search_debounce.stop();
        let Some(tab) = self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane)) else {
            return;
        };
        let (search_gen, _cancel) = tab.begin_search();
        tab.rebuild_view(&self.opts);
        let searching = tab.searching;
        let tab_id = tab.id;

        if group == self.active {
            self.sync_location();
            if self.is_active_pane(group, pane) {
                self.ui().invoke_reset_scroll();
            }
        }
        if !searching {
            self.request_thumbnails(group, pane);
            return;
        }

        self.search_debounce.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(150),
            move || with(move |c| c.launch_deep_search(tab_id, search_gen)),
        );
    }

    fn launch_deep_search(&mut self, tab_id: u64, search_gen: u64) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.pane(group, pane) else {
            return;
        };
        if tab.search_gen != search_gen || !tab.searching {
            return;
        }
        let query = tab.search.clone();
        let cancel = tab.search_cancel.clone();
        let include_root = tab.base_count() == 0;
        let show_hidden = self.opts.show_hidden;

        enum SearchRoots {
            Fixed(Vec<(PathBuf, bool)>),
            AllDrives,
        }

        let roots = match &tab.location {
            Location::Folder(dir) => SearchRoots::Fixed(vec![(dir.clone(), include_root)]),
            Location::Home => {
                let mut candidates: Vec<PathBuf> = self
                    .places
                    .iter()
                    .map(|p| p.path.clone())
                    .chain(self.config.pinned.iter().cloned())
                    .collect();
                candidates.sort_by_key(|p| p.components().count());
                let mut list: Vec<(PathBuf, bool)> = Vec::new();
                for path in candidates {
                    if !list.iter().any(|(existing, _)| path.starts_with(existing)) {
                        list.push((path, true));
                    }
                }
                SearchRoots::Fixed(list)
            }
            Location::ThisPc => {
                if self.drives.is_empty() {
                    SearchRoots::AllDrives
                } else {
                    SearchRoots::Fixed(self.drives.iter().map(|d| (d.root.clone(), true)).collect())
                }
            }
        };

        self.spawn_bg(move || {
            let roots = match roots {
                SearchRoots::Fixed(list) => list,
                SearchRoots::AllDrives => shell::drives()
                    .into_iter()
                    .map(|d| (d.root, true))
                    .collect(),
            };
            fs_scan::search_dirs_deep(roots, &query, show_hidden, cancel.flag(), |batch| {
                media::ensure_icons(batch.iter().map(|e| e.icon));
                post(move |c| c.search_batch_ready(tab_id, search_gen, batch));
            });
            if !cancel.is_cancelled() {
                post(move |c| c.search_finished(tab_id, search_gen));
            }
        });
    }

    fn search_batch_ready(&mut self, tab_id: u64, search_gen: u64, batch: Vec<FsEntry>) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane)) else {
            return;
        };
        if tab.search_gen != search_gen {
            return;
        }
        let generation = tab.generation;
        let cancel = tab.search_cancel.clone();
        let precise = tab.append_search_entries(batch, &self.opts);
        if group == self.active {
            self.sync_location();
            if self.is_active_pane(group, pane) {
                self.fix_inline_rename_row();
            }
        }
        if !precise.is_empty() {
            self.spawn_bg(move || {
                for chunk in precise.chunks(32) {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let updates: Vec<(usize, i32)> = chunk
                        .iter()
                        .filter_map(|(i, p)| win::icons::path_icon(p).map(|icon| (*i, icon)))
                        .collect();
                    media::ensure_icons(updates.iter().map(|u| u.1));
                    post(move |c| c.icons_ready(tab_id, generation, updates));
                }
            });
        }
    }

    fn search_finished(&mut self, tab_id: u64, search_gen: u64) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        if tab.search_gen != search_gen {
            return;
        }
        tab.searching = false;
        tab.thumbs_requested = false;
        if group == self.active {
            self.sync_location();
        }
        self.request_thumbnails(group, pane);
    }

    /// Keeps the inline rename editor on the item being renamed after the
    /// rows moved (refresh / sort), or cancels it if the item disappeared.
    pub(super) fn fix_inline_rename_row(&mut self) {
        let Some(target) = self.rename_target.clone() else {
            return;
        };
        match self.tab().row_of_path(&target) {
            Some(row) => self.ui().set_rename_row(row as i32),
            None => self.inline_rename_cancelled(),
        }
    }

    fn listing_failed(&mut self, tab_id: u64, generation: u64, message: String) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        if tab.generation != generation {
            return;
        }
        tab.loading = false;
        tab.error = Some(message);
        tab.clear_listing();
        if group == self.active {
            self.sync_location();
        }
    }

    fn icons_ready(&mut self, tab_id: u64, generation: u64, updates: Vec<(usize, i32)>) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane)) else {
            return;
        };
        if tab.generation != generation {
            return;
        }
        for (entry, icon) in updates {
            tab.set_entry_icon(entry, icon);
            tab.refresh_entry(entry, &self.opts);
        }
    }

    /// Generates thumbnails for visible image/video files (plus a small prefetch
    /// margin) when `(group, pane)` shows a grid.
    pub(super) fn request_thumbnails(&mut self, group: usize, pane: usize) {
        let Some(tab) = self.pane_mut(group, pane) else {
            return;
        };
        if tab.view_mode != ViewMode::Grid || tab.loading || tab.view_len() == 0 {
            return;
        }
        let len = tab.view_len();
        let (vis_first, vis_last) = tab.visible_range;
        let start = vis_first.saturating_sub(THUMB_PREFETCH_ITEMS).min(len);
        let end = vis_last.saturating_add(THUMB_PREFETCH_ITEMS).min(len);
        let jobs = tab.thumbnail_jobs(start, end);
        if jobs.is_empty() {
            return;
        }
        tab.thumbs_requested = true;
        tab.thumb_cancel.cancel();
        tab.thumb_cancel = crate::fs_scan::CancelToken::default();
        let (tab_id, generation, cancel) = (tab.id, tab.generation, tab.thumb_cancel.clone());
        self.spawn_bg(move || {
            let mut batch: Vec<(usize, Arc<RgbaImage>)> = Vec::new();
            for (i, path, modified) in jobs {
                if cancel.is_cancelled() {
                    return;
                }
                if let Some(image) = media::thumbnail(&path, modified) {
                    batch.push((i, image));
                }
                if batch.len() >= 8 {
                    let ready = std::mem::take(&mut batch);
                    post(move |c| c.thumbnails_ready(tab_id, generation, ready));
                }
            }
            if !batch.is_empty() {
                post(move |c| c.thumbnails_ready(tab_id, generation, batch));
            }
        });
    }

    pub(super) fn grid_visible_range_changed(&mut self, pane: usize, first: usize, last: usize) {
        let active = self.active;
        let Some(tab) = self.pane_mut(active, pane) else {
            return;
        };
        let next = (first, last.max(first));
        if tab.visible_range == next {
            return;
        }
        tab.visible_range = next;
        tab.thumbs_requested = false;
        self.request_thumbnails(active, pane);
    }

    fn thumbnails_ready(
        &mut self,
        tab_id: u64,
        generation: u64,
        images: Vec<(usize, Arc<RgbaImage>)>,
    ) {
        let Some((group, pane)) = self.find_pane(tab_id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(group).and_then(|g| g.pane_mut(pane)) else {
            return;
        };
        if tab.generation != generation || tab.thumb_cancel.is_cancelled() {
            return;
        }
        for (entry, pixels) in images {
            tab.insert_thumb(entry, media::to_image(&pixels));
            tab.refresh_entry(entry, &self.opts);
        }
        tab.trim_thumbs(MAX_TAB_THUMBS);
    }

    /// Loads drives, recent files, and native icons for sidebar / Home places.
    pub(super) fn load_places(&self) {
        let mut paths: Vec<PathBuf> = self.places.iter().map(|p| p.path.clone()).collect();
        paths.extend(self.config.pinned.iter().cloned());
        let recent_paths = self.config.recent_files.clone();
        self.spawn_bg(move || {
            let drives = shell::drives();
            let mut icons: Vec<(PathBuf, i32)> = Vec::new();
            for path in paths.iter().chain(drives.iter().map(|d| &d.root)) {
                if let Some(icon) = win::icons::path_icon(path) {
                    icons.push((path.clone(), icon));
                }
            }

            let mut recent: Vec<FsEntry> = Vec::new();
            for path in recent_paths {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_dir() {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let (mut icon, type_name) = fs_scan::type_info(&ext, false);
                if let Some(specific) = win::icons::path_icon(&path) {
                    icon = specific;
                }
                let modified = meta.modified().ok();
                recent.push(FsEntry {
                    name,
                    path,
                    is_dir: false,
                    size: meta.len(),
                    modified,
                    ext,
                    type_name,
                    icon,
                    hidden: false,
                    needs_path_icon: false,
                    selected: false,
                });
            }

            media::ensure_icons(
                icons
                    .iter()
                    .map(|i| i.1)
                    .chain(recent.iter().map(|r| r.icon)),
            );
            post(move |c| c.places_ready(drives, icons, recent));
        });
    }

    fn places_ready(
        &mut self,
        drives: Vec<DriveInfo>,
        icons: Vec<(PathBuf, i32)>,
        recent: Vec<FsEntry>,
    ) {
        self.drives = drives;
        self.path_icons.extend(icons);
        self.recent_items = recent;
        self.sync_sidebar();
        self.sync_home();
        self.sync_tabs();
        self.sync_location();
    }

    // =====================================================================
    // Tabs & Split Panes
    // =====================================================================

    pub(super) fn new_tab(&mut self, location: Location) {
        let tab = self.make_tab(location);
        self.tabs.insert(self.active + 1, TabGroup::single(tab));
        self.active += 1;
        self.after_location_change();
        self.sync_tabs();
    }

    pub(super) fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tab_drag.is_some() {
            self.tab_drag_cancelled();
        }
        if self.tabs.len() == 1 {
            self.save_session();
            let _ = slint::quit_event_loop();
            return;
        }
        self.inline_rename_cancelled();
        let group = self.tabs.remove(index);
        group.cancel_all();
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.save_session();
        self.sync_all();
    }

    pub(super) fn select_tab(&mut self, index: usize) {
        if index < self.tabs.len() && index != self.active {
            self.inline_rename_cancelled();
            if self.marquee_capturing {
                self.marquee_capturing = false;
                win::system::set_mouse_capture(self.owner, false);
            }
            // Release thumbnail images held by the outgoing tab; they reload
            // quickly from the global LRU cache when returning.
            for pane in self.tabs[self.active].panes_mut() {
                pane.release_thumbs();
            }
            self.active = index;
            self.save_session();
            self.sync_all();
            let count = self.tabs[index].pane_count();
            for p in 0..count {
                self.request_thumbnails(index, p);
            }
        }
    }

    pub(super) fn split_active(&mut self, orient: SplitOrientation, loc: Option<Location>) {
        let active = self.active;
        if !self.tabs[active].can_add_pane() {
            if let Some(location) = loc {
                self.new_tab(location);
            }
            return;
        }
        let target_pane = self.tabs[active].active_pane;
        let target_loc = loc.unwrap_or_else(|| self.tabs[active].active_tab().location.clone());
        let new_tab = self.make_tab(target_loc);
        if let Some(pane_idx) = self.tabs[active].split_pane(target_pane, new_tab, orient, false) {
            self.inline_rename_cancelled();
            self.load_pane(active, pane_idx, false);
            self.update_pane_watch(active, pane_idx);
            self.save_session();
            self.sync_all();
        }
    }

    pub(super) fn close_pane(&mut self, pane: usize) {
        let active = self.active;
        if !self.tabs[active].is_split() {
            return;
        }
        self.inline_rename_cancelled();
        let Some(removed) = self.tabs[active].remove_pane(pane) else {
            return;
        };
        removed.cancel.cancel();
        removed.search_cancel.cancel();
        removed.watch.cancel();
        self.save_session();
        self.sync_all();
    }

    pub(super) fn detach_pane(&mut self, pane: usize) {
        let active = self.active;
        if !self.tabs[active].is_split() {
            return;
        }
        self.inline_rename_cancelled();
        let Some(detached) = self.tabs[active].remove_pane(pane) else {
            return;
        };
        self.tabs.insert(active + 1, TabGroup::single(detached));
        self.active = active + 1;
        self.save_session();
        self.sync_all();
    }

    pub(super) fn focus_pane(&mut self, pane: usize) {
        let active = self.active;
        if !self.tabs[active].is_split()
            || pane >= self.tabs[active].pane_count()
            || self.tabs[active].active_pane == pane
        {
            return;
        }
        self.inline_rename_cancelled();
        if self.marquee_capturing {
            self.marquee_capturing = false;
            win::system::set_mouse_capture(self.owner, false);
        }
        self.tabs[active].active_pane = pane;
        self.sync_location();
        self.request_thumbnails(active, pane);
    }

    pub(super) fn swap_panes(&mut self) {
        if !self.tabs[self.active].is_split() {
            return;
        }
        self.inline_rename_cancelled();
        self.tabs[self.active].swap_panes();
        self.save_session();
        self.sync_all();
    }

    pub(super) fn set_divider_ratio(&mut self, node_id: usize, ratio: f32) {
        self.tabs[self.active].set_divider_ratio(node_id, ratio);
        self.sync_layout();
    }

    pub(super) fn merge_tab_into(
        &mut self,
        src: usize,
        dst: usize,
        target_pane: Option<usize>,
        orient: SplitOrientation,
        insert_first: bool,
    ) {
        if src == dst || src >= self.tabs.len() || dst >= self.tabs.len() {
            return;
        }
        let combined = self.tabs[src].pane_count() + self.tabs[dst].pane_count();
        if combined > crate::tabs::MAX_SPLIT_PANES {
            self.reorder_tab(src, dst);
            return;
        }
        self.inline_rename_cancelled();
        let src_group = self.tabs.remove(src);
        let new_dst = if src < dst { dst - 1 } else { dst };
        let mut target = target_pane.unwrap_or(self.tabs[new_dst].active_pane);
        for tab in src_group.panes {
            if let Some(new_idx) =
                self.tabs[new_dst].split_pane(target, tab, orient, insert_first)
            {
                target = new_idx;
            }
        }
        self.active = new_dst;
        self.save_session();
        self.sync_all();
    }

    pub(super) fn reorder_tab(&mut self, src: usize, mut slot: usize) {
        if src >= self.tabs.len() {
            return;
        }
        slot = slot.min(self.tabs.len());
        if slot == src || slot == src + 1 {
            return;
        }
        let active_id = self.tabs[self.active].panes[0].id;
        let moved = self.tabs.remove(src);
        if src < slot {
            slot -= 1;
        }
        self.tabs.insert(slot, moved);
        if let Some(idx) = self.tabs.iter().position(|g| g.panes[0].id == active_id) {
            self.active = idx;
        }
        self.save_session();
        self.sync_tabs();
    }

    fn detach_tab_to_new_window(&mut self, index: usize, screen_pt: (i32, i32)) {
        let Some(group) = self.tabs.get(index) else {
            return;
        };
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        if group.is_split() {
            cmd.arg("--detach-tree").arg(group.encode_session());
        } else {
            cmd.arg("--detach").arg(group.panes[0].location.key());
        }
        cmd.arg("--pos").arg(format!(
            "{},{}",
            (screen_pt.0 - 140).max(0),
            (screen_pt.1 - 18).max(0)
        ));
        if cmd.spawn().is_ok() && self.tabs.len() > 1 {
            self.close_tab(index);
        }
    }

    fn detach_pane_to_new_window(&mut self, pane: usize, screen_pt: (i32, i32)) {
        let active = self.active;
        let Some(tab) = self.tabs[active].pane(pane) else {
            return;
        };
        let loc_key = tab.location.key();
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--detach").arg(loc_key).arg("--pos").arg(format!(
            "{},{}",
            (screen_pt.0 - 140).max(0),
            (screen_pt.1 - 18).max(0)
        ));
        if cmd.spawn().is_ok() {
            self.close_pane(pane);
        }
    }

    // =====================================================================
    // Tab & Pane Dragging (reorder / group / detach / cross-window split)
    // =====================================================================

    /// Computes the hovered pane, split zone (1 left, 2 right, 3 top, 4 bottom,
    /// 5 full/new tab), and normalized `[0..1]` overlay rectangle for `(lx, ly)`.
    fn compute_pane_drop_zone(&self, lx: f32, ly: f32) -> Option<(usize, i32, PaneLayoutRect)> {
        let ui = self.ui();
        let cx = ui.invoke_canvas_x();
        let cy = ui.invoke_canvas_y();
        let cw = ui.invoke_canvas_w();
        let ch = ui.invoke_canvas_h();
        if cw <= 0.0 || ch <= 0.0 || lx < cx || lx > cx + cw || ly < cy || ly > cy + ch {
            return None;
        }
        let full = PaneLayoutRect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        };
        if !self.tabs[self.active].can_add_pane() {
            return Some((0, 5, full));
        }
        let nx = (lx - cx) / cw;
        let ny = (ly - cy) / ch;
        let (rects, _) = self.tabs[self.active].layout();
        let (pane_idx, r) = rects
            .iter()
            .enumerate()
            .find(|(_, r)| nx >= r.x && nx <= r.x + r.w && ny >= r.y && ny <= r.y + r.h)
            .map(|(i, r)| (i, *r))
            .unwrap_or((self.tabs[self.active].active_pane, full));
        let px = ((nx - r.x) / r.w.max(0.001)).clamp(0.0, 1.0);
        let py = ((ny - r.y) / r.h.max(0.001)).clamp(0.0, 1.0);
        let dx = px.min(1.0 - px);
        let dy = py.min(1.0 - py);
        let (zone, half) = if dx <= dy {
            if px < 0.5 {
                (1, PaneLayoutRect { x: r.x, y: r.y, w: r.w * 0.5, h: r.h })
            } else {
                (2, PaneLayoutRect { x: r.x + r.w * 0.5, y: r.y, w: r.w * 0.5, h: r.h })
            }
        } else if py < 0.5 {
            (3, PaneLayoutRect { x: r.x, y: r.y, w: r.w, h: r.h * 0.5 })
        } else {
            (4, PaneLayoutRect { x: r.x, y: r.y + r.h * 0.5, w: r.w, h: r.h * 0.5 })
        };
        Some((pane_idx, zone, half))
    }

    fn set_split_drop_overlay(&mut self, zone_info: Option<(usize, i32, PaneLayoutRect)>, title: &str) {
        let ui = self.ui();
        if let Some((pane_idx, zone, rect)) = zone_info {
            self.split_drop_target_pane = pane_idx;
            ui.set_split_drop_zone(zone);
            ui.set_split_drop_rect(PaneRect {
                x: rect.x,
                y: rect.y,
                w: rect.w,
                h: rect.h,
            });
            ui.set_split_drop_title(title.into());
        } else {
            ui.set_split_drop_zone(0);
            ui.set_split_drop_title("".into());
        }
    }

    fn clear_tab_drag_ui(&self) {
        let ui = self.ui();
        ui.set_drag_tab_index(-1);
        ui.set_drag_tab_title("".into());
        ui.set_drag_pane_index(-1);
        ui.set_pane_drop_target(-1);
        ui.set_tab_drop_mode(0);
        ui.set_tab_drop_slot(-1);
        ui.set_tab_drop_target(-1);
        ui.set_split_drop_zone(0);
        ui.set_split_drop_title("".into());
    }

    fn tab_drag_started(&mut self, index: usize, _lx: f32, _ly: f32) {
        if index >= self.tabs.len() {
            return;
        }
        let title = self.location_title(&self.tabs[index].panes[0].location);
        let ui = self.ui();
        ui.set_drag_tab_index(index as i32);
        ui.set_drag_tab_title(title.clone().into());
        ui.set_drag_pane_index(-1);
        ui.set_pane_drop_target(-1);
        ui.set_tab_drop_mode(0);
        ui.set_tab_drop_slot(-1);
        ui.set_tab_drop_target(-1);
        self.tab_drag = Some(TabDragState {
            source: DragSource::Tab(index),
            title,
            external_target: None,
            capturing: true,
        });
        win::system::set_mouse_capture(self.owner, true);
    }

    fn pane_drag_started(&mut self, pane: usize, _lx: f32, _ly: f32) {
        let active = self.active;
        if !self.tabs[active].is_split() || pane >= self.tabs[active].pane_count() {
            return;
        }
        let title = self.location_title(&self.tabs[active].panes[pane].location);
        let ui = self.ui();
        ui.set_drag_tab_index(-1);
        ui.set_drag_tab_title(title.clone().into());
        ui.set_drag_pane_index(pane as i32);
        ui.set_pane_drop_target(-1);
        ui.set_tab_drop_mode(0);
        ui.set_tab_drop_slot(-1);
        ui.set_tab_drop_target(-1);
        self.tab_drag = Some(TabDragState {
            source: DragSource::Pane(pane),
            title,
            external_target: None,
            capturing: true,
        });
        win::system::set_mouse_capture(self.owner, true);
    }

    fn drag_moved_common(&mut self, lx: f32, ly: f32) {
        let Some(drag) = self.tab_drag.as_mut() else {
            return;
        };
        let source = drag.source;
        let drag_title = drag.title.clone();
        let prev_ext = drag.external_target;
        let screen_pt = win::system::cursor_screen_pos();
        let in_self = screen_pt
            .and_then(|(sx, sy)| {
                win::system::window_rect(self.owner)
                    .map(|(l, t, r, b)| sx >= l && sx <= r && sy >= t && sy <= b)
            })
            .unwrap_or(true);

        if in_self {
            if let Some(ext) = prev_ext {
                win::drag_drop::send_tab_ipc(ext, &TabIpcMsg::Leave);
                if let Some(d) = self.tab_drag.as_mut() {
                    d.external_target = None;
                }
            }
            let ui = self.ui();
            if ly <= 44.0 {
                // Inside tab strip: center 50% groups into a tab (up to MAX_SPLIT_PANES);
                // outer edges show a reorder insertion bar.
                ui.set_split_drop_zone(0);
                ui.set_split_drop_title("".into());
                ui.set_pane_drop_target(-1);
                let area_x = ui.invoke_tab_area_x();
                let stride = ui.invoke_tab_stride().max(1.0);
                let rel_x = lx - area_x;
                let count = self.tabs.len() as i32;
                let idx = (rel_x / stride).floor() as i32;
                if idx >= 0 && idx < count {
                    let frac = (rel_x - idx as f32 * stride) / stride;
                    let target = idx as usize;
                    let can_group = match source {
                        DragSource::Tab(drag_idx) => {
                            target != drag_idx
                                && self.tabs[drag_idx].pane_count()
                                    + self.tabs[target].pane_count()
                                    <= crate::tabs::MAX_SPLIT_PANES
                        }
                        DragSource::Pane(_) => {
                            target != self.active && self.tabs[target].can_add_pane()
                        }
                    };
                    if can_group && (0.25..=0.75).contains(&frac) {
                        ui.set_tab_drop_mode(2);
                        ui.set_tab_drop_target(idx);
                        ui.set_tab_drop_slot(-1);
                    } else {
                        let slot = if frac < 0.5 { idx } else { idx + 1 };
                        let is_noop = match source {
                            DragSource::Tab(drag_idx) => {
                                slot == drag_idx as i32 || slot == drag_idx as i32 + 1
                            }
                            DragSource::Pane(_) => false,
                        };
                        if is_noop {
                            ui.set_tab_drop_mode(0);
                            ui.set_tab_drop_slot(-1);
                        } else {
                            ui.set_tab_drop_mode(1);
                            ui.set_tab_drop_slot(slot);
                        }
                        ui.set_tab_drop_target(-1);
                    }
                } else {
                    let slot = if rel_x < 0.0 { 0 } else { count };
                    let is_noop = match source {
                        DragSource::Tab(drag_idx) => {
                            slot == drag_idx as i32 || slot == drag_idx as i32 + 1
                        }
                        DragSource::Pane(_) => false,
                    };
                    if is_noop {
                        ui.set_tab_drop_mode(0);
                        ui.set_tab_drop_slot(-1);
                    } else {
                        ui.set_tab_drop_mode(1);
                        ui.set_tab_drop_slot(slot);
                    }
                    ui.set_tab_drop_target(-1);
                }
            } else {
                ui.set_tab_drop_mode(0);
                ui.set_tab_drop_slot(-1);
                ui.set_tab_drop_target(-1);
                match source {
                    DragSource::Tab(drag_idx) => {
                        ui.set_pane_drop_target(-1);
                        if drag_idx != self.active
                            && self.tabs[drag_idx].pane_count()
                                + self.tabs[self.active].pane_count()
                                <= crate::tabs::MAX_SPLIT_PANES
                        {
                            let info = self.compute_pane_drop_zone(lx, ly);
                            self.set_split_drop_overlay(info, &drag_title);
                        } else {
                            self.set_split_drop_overlay(None, "");
                        }
                    }
                    DragSource::Pane(src_pane) => {
                        let cx = ui.invoke_canvas_x();
                        let cy = ui.invoke_canvas_y();
                        let cw = ui.invoke_canvas_w();
                        let ch = ui.invoke_canvas_h();
                        let mut swap_target = -1;
                        let mut redock_info = None;
                        if cw > 0.0 && ch > 0.0 && lx >= cx && lx <= cx + cw && ly >= cy && ly <= cy + ch {
                            let nx = (lx - cx) / cw;
                            let ny = (ly - cy) / ch;
                            let (rects, _) = self.tabs[self.active].layout();
                            if let Some((pane_idx, r)) = rects
                                .iter()
                                .enumerate()
                                .find(|(_, r)| nx >= r.x && nx <= r.x + r.w && ny >= r.y && ny <= r.y + r.h)
                                .map(|(i, r)| (i, *r))
                            {
                                if pane_idx != src_pane {
                                    let px = ((nx - r.x) / r.w.max(0.001)).clamp(0.0, 1.0);
                                    let py = ((ny - r.y) / r.h.max(0.001)).clamp(0.0, 1.0);
                                    if (0.30..=0.70).contains(&px) && (0.30..=0.70).contains(&py) {
                                        swap_target = pane_idx as i32;
                                    } else {
                                        let dx = px.min(1.0 - px);
                                        let dy = py.min(1.0 - py);
                                        let (zone, half) = if dx <= dy {
                                            if px < 0.5 {
                                                (1, PaneLayoutRect { x: r.x, y: r.y, w: r.w * 0.5, h: r.h })
                                            } else {
                                                (2, PaneLayoutRect { x: r.x + r.w * 0.5, y: r.y, w: r.w * 0.5, h: r.h })
                                            }
                                        } else if py < 0.5 {
                                            (3, PaneLayoutRect { x: r.x, y: r.y, w: r.w, h: r.h * 0.5 })
                                        } else {
                                            (4, PaneLayoutRect { x: r.x, y: r.y + r.h * 0.5, w: r.w, h: r.h * 0.5 })
                                        };
                                        redock_info = Some((pane_idx, zone, half));
                                    }
                                }
                            }
                        }
                        ui.set_pane_drop_target(swap_target);
                        self.set_split_drop_overlay(redock_info, &drag_title);
                    }
                }
            }
            return;
        }

        // Outside our window: check for another Lotus window underneath cursor.
        let ui = self.ui();
        ui.set_tab_drop_slot(-1);
        ui.set_tab_drop_target(-1);
        ui.set_pane_drop_target(-1);
        ui.set_split_drop_zone(0);
        ui.set_split_drop_title("".into());
        if let Some((sx, sy)) = screen_pt {
            let ext = win::drag_drop::find_lotus_window_at((sx, sy), self.owner);
            if prev_ext != ext {
                if let Some(old) = prev_ext {
                    win::drag_drop::send_tab_ipc(old, &TabIpcMsg::Leave);
                }
                if let Some(d) = self.tab_drag.as_mut() {
                    d.external_target = ext;
                }
            }
            if let Some(target) = ext {
                win::drag_drop::send_tab_ipc(
                    target,
                    &TabIpcMsg::Hover {
                        screen_x: sx,
                        screen_y: sy,
                        title: drag_title,
                    },
                );
                ui.set_tab_drop_mode(0);
            } else {
                let can_detach = match source {
                    DragSource::Tab(_) => self.tabs.len() > 1,
                    DragSource::Pane(_) => self.tabs[self.active].is_split(),
                };
                ui.set_tab_drop_mode(if can_detach { 3 } else { 0 });
            }
        }
    }

    fn tab_drag_moved(&mut self, _index: usize, lx: f32, ly: f32) {
        self.drag_moved_common(lx, ly);
    }

    fn pane_drag_moved(&mut self, _pane: usize, lx: f32, ly: f32) {
        self.drag_moved_common(lx, ly);
    }

    fn drag_ended_common(&mut self, lx: f32, ly: f32) {
        let Some(drag) = self.tab_drag.take() else {
            return;
        };
        if drag.capturing {
            win::system::set_mouse_capture(self.owner, false);
        }
        let ui = self.ui();
        let drop_mode = ui.get_tab_drop_mode();
        let drop_slot = ui.get_tab_drop_slot();
        let drop_target = ui.get_tab_drop_target();
        let own_split_zone = ui.get_split_drop_zone();
        let pane_target = ui.get_pane_drop_target();
        self.clear_tab_drag_ui();

        if let Some(ext) = drag.external_target {
            if let Some((sx, sy)) = win::system::cursor_screen_pos() {
                let loc_key = match drag.source {
                    DragSource::Tab(i) => self
                        .tabs
                        .get(i)
                        .map(|g| g.panes[0].location.key())
                        .unwrap_or_default(),
                    DragSource::Pane(p) => self.tabs[self.active]
                        .pane(p)
                        .map(|t| t.location.key())
                        .unwrap_or_default(),
                };
                let sent = win::drag_drop::send_tab_ipc(
                    ext,
                    &TabIpcMsg::Drop {
                        screen_x: sx,
                        screen_y: sy,
                        location_key: loc_key,
                    },
                );
                if sent {
                    win::system::bring_to_front(ext);
                    match drag.source {
                        DragSource::Tab(i) => self.close_tab(i),
                        DragSource::Pane(p) => self.close_pane(p),
                    }
                    return;
                }
            }
            win::drag_drop::send_tab_ipc(ext, &TabIpcMsg::Leave);
        }

        match drag.source {
            DragSource::Tab(drag_idx) => {
                if (1..=4).contains(&own_split_zone) {
                    let orient = if own_split_zone == 1 || own_split_zone == 2 {
                        SplitOrientation::Vertical
                    } else {
                        SplitOrientation::Horizontal
                    };
                    let insert_first = own_split_zone == 1 || own_split_zone == 3;
                    let target_pane = self.split_drop_target_pane;
                    self.merge_tab_into(
                        drag_idx,
                        self.active,
                        Some(target_pane),
                        orient,
                        insert_first,
                    );
                    return;
                }
                match drop_mode {
                    1 if drop_slot >= 0 => self.reorder_tab(drag_idx, drop_slot as usize),
                    2 if drop_target >= 0 => self.merge_tab_into(
                        drag_idx,
                        drop_target as usize,
                        None,
                        SplitOrientation::Vertical,
                        false,
                    ),
                    3 if self.tabs.len() > 1 => {
                        let screen_pt =
                            win::system::cursor_screen_pos().unwrap_or((lx as i32, ly as i32));
                        self.detach_tab_to_new_window(drag_idx, screen_pt);
                    }
                    _ => {}
                }
            }
            DragSource::Pane(src_pane) => {
                if (1..=4).contains(&own_split_zone) {
                    let orient = if own_split_zone == 1 || own_split_zone == 2 {
                        SplitOrientation::Vertical
                    } else {
                        SplitOrientation::Horizontal
                    };
                    let insert_first = own_split_zone == 1 || own_split_zone == 3;
                    let target_pane = self.split_drop_target_pane;
                    self.inline_rename_cancelled();
                    if self.tabs[self.active].redock_pane(
                        src_pane,
                        target_pane,
                        orient,
                        insert_first,
                    ) {
                        self.save_session();
                        self.sync_all();
                    }
                    return;
                }
                if pane_target >= 0 {
                    self.inline_rename_cancelled();
                    self.tabs[self.active].move_pane(src_pane, pane_target as usize);
                    self.save_session();
                    self.sync_all();
                    return;
                }
                match drop_mode {
                    1 if drop_slot >= 0 => {
                        if let Some(tab) = self.tabs[self.active].remove_pane(src_pane) {
                            let slot = (drop_slot as usize).min(self.tabs.len());
                            self.tabs.insert(slot, TabGroup::single(tab));
                            self.active = slot;
                            self.save_session();
                            self.sync_all();
                        }
                    }
                    2 if drop_target >= 0 => {
                        let target = drop_target as usize;
                        if target != self.active
                            && target < self.tabs.len()
                            && self.tabs[target].can_add_pane()
                        {
                            if let Some(tab) = self.tabs[self.active].remove_pane(src_pane) {
                                let t_pane = self.tabs[target].active_pane;
                                self.tabs[target].split_pane(
                                    t_pane,
                                    tab,
                                    SplitOrientation::Vertical,
                                    false,
                                );
                                self.active = target;
                                self.save_session();
                                self.sync_all();
                            }
                        }
                    }
                    3 => {
                        let screen_pt =
                            win::system::cursor_screen_pos().unwrap_or((lx as i32, ly as i32));
                        self.detach_pane_to_new_window(src_pane, screen_pt);
                    }
                    _ => {}
                }
            }
        }
    }

    fn tab_drag_ended(&mut self, _index: usize, lx: f32, ly: f32) {
        self.drag_ended_common(lx, ly);
    }

    fn pane_drag_ended(&mut self, _pane: usize, lx: f32, ly: f32) {
        self.drag_ended_common(lx, ly);
    }

    fn tab_drag_cancelled(&mut self) {
        if let Some(drag) = self.tab_drag.take() {
            if drag.capturing {
                win::system::set_mouse_capture(self.owner, false);
            }
            if let Some(ext) = drag.external_target {
                win::drag_drop::send_tab_ipc(ext, &TabIpcMsg::Leave);
            }
        }
        self.clear_tab_drag_ui();
    }

    fn on_capture_lost(&mut self) {
        if self.tab_drag.is_some() {
            self.tab_drag_cancelled();
        }
    }

    fn handle_tab_ipc(&mut self, msg: TabIpcMsg) -> bool {
        match msg {
            TabIpcMsg::Hover {
                screen_x,
                screen_y,
                title,
            } => {
                let (cx, cy) = win::system::screen_to_client(self.owner, screen_x, screen_y)
                    .unwrap_or((0, 0));
                let scale = self.ui().window().scale_factor().max(0.1);
                let info = self.compute_pane_drop_zone(cx as f32 / scale, cy as f32 / scale);
                let info = info.or_else(|| {
                    let full = PaneLayoutRect {
                        x: 0.0,
                        y: 0.0,
                        w: 1.0,
                        h: 1.0,
                    };
                    if !self.tabs[self.active].can_add_pane() {
                        Some((0, 5, full))
                    } else {
                        Some((
                            self.tabs[self.active].active_pane,
                            2,
                            PaneLayoutRect {
                                x: 0.5,
                                y: 0.0,
                                w: 0.5,
                                h: 1.0,
                            },
                        ))
                    }
                });
                self.set_split_drop_overlay(info, &title);
                true
            }
            TabIpcMsg::Leave => {
                self.set_split_drop_overlay(None, "");
                true
            }
            TabIpcMsg::Drop {
                screen_x,
                screen_y,
                location_key,
            } => {
                let ui = self.ui();
                let current_zone = ui.get_split_drop_zone();
                let current_pane = self.split_drop_target_pane;
                self.set_split_drop_overlay(None, "");

                let (cx, cy) = win::system::screen_to_client(self.owner, screen_x, screen_y)
                    .unwrap_or((0, 0));
                let scale = self.ui().window().scale_factor().max(0.1);
                let (target_pane, zone) = self
                    .compute_pane_drop_zone(cx as f32 / scale, cy as f32 / scale)
                    .map(|(p, z, _)| (p, z))
                    .unwrap_or((current_pane, current_zone));
                let loc = Location::from_key(&location_key);
                if (1..=4).contains(&zone) && self.tabs[self.active].can_add_pane() {
                    let orient = if zone == 1 || zone == 2 {
                        SplitOrientation::Vertical
                    } else {
                        SplitOrientation::Horizontal
                    };
                    let insert_first = zone == 1 || zone == 3;
                    let active = self.active;
                    let tab = self.make_tab(loc);
                    if let Some(pane_idx) =
                        self.tabs[active].split_pane(target_pane, tab, orient, insert_first)
                    {
                        self.inline_rename_cancelled();
                        self.load_pane(active, pane_idx, false);
                        self.update_pane_watch(active, pane_idx);
                        self.save_session();
                        self.sync_all();
                    }
                } else {
                    self.new_tab(loc);
                }
                true
            }
        }
    }
}

fn wire_callbacks(ui: &AppWindow) {
    ui.on_command(|name: SharedString| with(|c| c.command(&name)));
    ui.on_navigate(|key: SharedString| with(|c| c.navigate(Location::from_key(&key))));
    ui.on_address_submitted(|text: SharedString| with(|c| c.address_submitted(&text)));
    ui.on_search_changed(|text: SharedString| with(|c| c.search_changed(&text)));
    ui.on_select_tab(|i| with(|c| c.select_tab(i as usize)));
    ui.on_close_tab(|i| with(|c| c.close_tab(i as usize)));
    ui.on_tab_drag_started(|i, x, y| with(|c| c.tab_drag_started(i as usize, x, y)));
    ui.on_tab_drag_moved(|i, x, y| with(|c| c.tab_drag_moved(i as usize, x, y)));
    ui.on_tab_drag_ended(|i, x, y| with(|c| c.tab_drag_ended(i as usize, x, y)));
    ui.on_tab_drag_cancelled(|| with(|c| c.tab_drag_cancelled()));
    ui.on_focus_pane(|p| with(|c| c.focus_pane(p as usize)));
    ui.on_close_pane(|p| with(|c| c.close_pane(p as usize)));
    ui.on_detach_pane(|p| with(|c| c.detach_pane(p as usize)));
    ui.on_pane_drag_started(|p, x, y| with(|c| c.pane_drag_started(p as usize, x, y)));
    ui.on_pane_drag_moved(|p, x, y| with(|c| c.pane_drag_moved(p as usize, x, y)));
    ui.on_pane_drag_ended(|p, x, y| with(|c| c.pane_drag_ended(p as usize, x, y)));
    ui.on_pane_drag_cancelled(|| with(|c| c.tab_drag_cancelled()));
    ui.on_divider_moved(|node_id, ratio| with(|c| c.set_divider_ratio(node_id as usize, ratio)));
    ui.on_item_pressed(|i, ctrl, shift| with(|c| c.item_pressed(i as usize, ctrl, shift)));
    ui.on_item_activated(|i| with(|c| c.item_activated(i as usize)));
    ui.on_item_drag_started(|i| with(|c| c.item_drag_started(i as usize)));
    ui.on_item_context(|i, x, y| with(|c| c.item_context(i as usize, x, y)));
    ui.on_background_pressed(|additive| with(|c| c.background_pressed(additive)));
    ui.on_background_context(|x, y| with(|c| c.background_context(x, y)));
    ui.on_marquee_changed(|x0, y0, x1, y1| with(|c| c.marquee_changed(x0, y0, x1, y1)));
    ui.on_marquee_ended(|| with(|c| c.marquee_ended()));
    ui.on_rename_committed(|text: SharedString| with(|c| c.inline_rename_committed(&text)));
    ui.on_rename_cancelled(|| with(|c| c.inline_rename_cancelled()));
    ui.on_column_resized(|d, t, s| with(|c| c.column_resized(d, t, s)));
    ui.on_recent_activated(|path: SharedString| with(|c| c.recent_activated(&path)));
    ui.on_recent_context(|path: SharedString, x, y| with(|c| c.recent_context(&path, x, y)));
    ui.on_sidebar_context(|key: SharedString, x, y| with(|c| c.sidebar_context(&key, x, y)));
    ui.on_grid_visible_range_changed(|pane, first, last| {
        with(|c| c.grid_visible_range_changed(pane as usize, first.max(0) as usize, last.max(0) as usize))
    });
    ui.on_dialog_accepted(|| with(|c| c.dialog_accepted()));
    ui.on_type_ahead(|text: SharedString| {
        let mut used = false;
        with(|c| used = c.type_ahead(&text));
        used
    });
    ui.on_dialog_cancelled(|| with(|c| c.dialog_cancelled()));
    ui.on_window_drag(|| {
        with(|c| {
            let owner = c.owner;
            defer(move || win::system::window_start_drag(owner));
        })
    });
    ui.on_path_prompt_edited(|text: SharedString| with(|c| c.path_prompt_edited(&text)));
    ui.on_path_prompt_tab(|shift| with(|c| c.path_prompt_tab(shift)));
    ui.on_path_prompt_move(|delta| with(|c| c.path_prompt_move(delta)));
    ui.on_path_prompt_accept_ghost(|| with(|c| c.path_prompt_accept_ghost()));
    ui.on_path_prompt_ctrl_backspace(|| with(|c| c.path_prompt_ctrl_backspace()));
    ui.on_path_prompt_submitted(|| with(|c| c.path_prompt_submitted()));
    ui.on_path_prompt_closed(|| with(|c| c.close_path_prompt()));
    ui.on_path_prompt_candidate_clicked(|index| {
        with(|c| c.path_prompt_candidate_clicked(index as usize))
    });
    ui.on_command_palette_edited(|text: SharedString| {
        with(|c| c.command_palette_edited(&text))
    });
    ui.on_command_palette_moved(|delta| with(|c| c.command_palette_move(delta)));
    ui.on_command_palette_submitted(|| with(|c| c.command_palette_submitted()));
    ui.on_command_palette_closed(|| with(|c| c.close_command_palette()));
    ui.on_command_palette_row_clicked(|index| {
        with(|c| c.command_palette_row_clicked(index.max(0) as usize))
    });
    ui.on_settings_theme_cycle(|| {
        with(|c| {
            c.command("theme-cycle");
            c.sync_settings();
        })
    });
    ui.on_settings_toggle_hidden(|| {
        with(|c| {
            c.command("toggle-hidden");
            c.sync_settings();
        })
    });
    ui.on_settings_toggle_preview(|| {
        with(|c| {
            c.command("toggle-preview");
            c.sync_settings();
        })
    });
    ui.on_settings_closed(|| with(|c| c.close_settings()));
    ui.on_batch_rename_find_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.find = t.to_string()))
    });
    ui.on_batch_rename_replace_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.replace = t.to_string()))
    });
    ui.on_batch_rename_case_sensitive_toggled(|| {
        with(|c| c.batch_rename_update(|r| r.case_sensitive = !r.case_sensitive))
    });
    ui.on_batch_rename_prefix_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.prefix = t.to_string()))
    });
    ui.on_batch_rename_suffix_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.suffix = t.to_string()))
    });
    ui.on_batch_rename_numbering_mode_changed(|mode| {
        with(|c| c.set_batch_rename_numbering(mode))
    });
    ui.on_batch_rename_number_start_edited(|t: SharedString| {
        with(|c| {
            let parsed = t.trim().parse::<u32>().unwrap_or(1);
            c.batch_rename_update(|r| r.number_start = parsed);
        })
    });
    ui.on_batch_rename_number_step_edited(|t: SharedString| {
        with(|c| {
            let parsed = t.trim().parse::<u32>().unwrap_or(1).max(1);
            c.batch_rename_update(|r| r.number_step = parsed);
        })
    });
    ui.on_batch_rename_number_pad_edited(|t: SharedString| {
        with(|c| {
            let parsed = t.trim().parse::<u32>().unwrap_or(1).clamp(1, 6);
            c.batch_rename_update(|r| r.number_pad = parsed);
        })
    });
    ui.on_batch_rename_number_sep_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.number_separator = t.to_string()))
    });
    ui.on_batch_rename_case_mode_changed(|mode| with(|c| c.set_batch_rename_case(mode)));
    ui.on_batch_rename_extension_mode_changed(|mode| {
        with(|c| c.set_batch_rename_extension_mode(mode))
    });
    ui.on_batch_rename_extension_replace_edited(|t: SharedString| {
        with(|c| c.batch_rename_update(|r| r.extension_replace = t.to_string()))
    });
    ui.on_batch_rename_reset(|| with(|c| c.batch_rename_reset()));
    ui.on_batch_rename_apply(|| with(|c| c.batch_rename_apply()));
    ui.on_batch_rename_closed(|| with(|c| c.close_batch_rename()));
    ui.on_storage_analyzer_drive_selected(|p: SharedString| {
        with(|c| c.storage_analyzer_select_drive(&p))
    });
    ui.on_storage_analyzer_cancel(|| with(|c| c.storage_analyzer_cancel()));
    ui.on_storage_analyzer_rescan(|| with(|c| c.storage_analyzer_rescan()));
    ui.on_storage_analyzer_node_selected(|id| with(|c| c.storage_analyzer_select_node(id)));
    ui.on_storage_analyzer_node_opened(|id| with(|c| c.storage_analyzer_open_node(id)));
    ui.on_storage_analyzer_up(|| with(|c| c.storage_analyzer_up()));
    ui.on_storage_analyzer_sort_changed(|m| with(|c| c.storage_analyzer_set_sort(m)));
    ui.on_storage_analyzer_open_in_lotus(|| with(|c| c.storage_analyzer_open_in_lotus()));
    ui.on_storage_analyzer_reveal_in_parent(|| with(|c| c.storage_analyzer_reveal_in_parent()));
    ui.on_storage_analyzer_closed(|| with(|c| c.close_storage_analyzer()));
}

/// Gives the controller the native window handle once the window exists.
pub fn set_owner_window(owner: OwnerWindow) {
    with(|c| c.set_owner_window(owner));
}
