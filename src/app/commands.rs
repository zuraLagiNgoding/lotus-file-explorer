//! Command dispatch, keyboard focus movement, address/search input, item
//! activation (including `.lnk` folder shortcuts), and context menu handlers.

use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use crate::config::ViewMode;
use crate::location::Location;
use crate::tabs::{SortKey, SplitOrientation};
use crate::win::shell::{MenuExtra, MenuResult, MenuTarget};
use crate::win::{self, shell};

use super::{defer, post, with, Controller, MAX_FILES_TO_OPEN};

/// What a native context menu was opened for.
pub(super) enum MenuFor {
    /// The selected items of the active tab.
    Items,
    /// The empty background of a folder.
    Background(PathBuf),
    /// A sidebar entry or a Home / This PC card (location key).
    Place(String),
    /// A Recent Files entry on Home.
    Recent(PathBuf),
}

// Ids of Lotus items merged into the native context menu.
const X_OPEN_NEW_TAB: u32 = 1;
const X_PIN: u32 = 2;
const X_UNPIN: u32 = 3;
const X_NEW_FOLDER: u32 = 4;
const X_NEW_FILE: u32 = 5;
const X_PASTE: u32 = shell::EXTRA_PASTE;
const X_REFRESH: u32 = 7;
const X_OPEN_LOCATION: u32 = 8;
const X_REMOVE_RECENT: u32 = 9;
const X_OPEN_SPLIT: u32 = 10;
const X_BATCH_RENAME: u32 = 11;
const X_ANALYZE_STORAGE: u32 = 12;

fn extra(id: u32, label: &str, enabled: bool) -> MenuExtra {
    MenuExtra::Item {
        id,
        label: label.to_string(),
        enabled,
    }
}

impl Controller {
    pub fn command(&mut self, name: &str) {
        if cfg!(debug_assertions) {
            eprintln!("lotus: command {name}");
        }
        let in_folder = self.tab().location.folder().is_some();
        match name {
            "new-tab" => self.new_tab(Location::Home),
            "close-tab" => self.close_tab(self.active),
            "next-tab" => self.select_tab((self.active + 1) % self.tabs.len()),
            "prev-tab" => self.select_tab((self.active + self.tabs.len() - 1) % self.tabs.len()),
            "split-vertical" => self.split_active(SplitOrientation::Vertical, None),
            "split-horizontal" => self.split_active(SplitOrientation::Horizontal, None),
            "split-swap" => self.swap_panes(),
            "split-detach-pane" => {
                let pane = self.tabs[self.active].active_pane;
                self.detach_pane(pane);
            }
            "split-close" => {
                let pane = self.tabs[self.active].active_pane;
                self.close_pane(pane);
            }
            "split-focus-other" => {
                if self.tabs[self.active].is_split() {
                    let count = self.tabs[self.active].pane_count();
                    let next = (self.tabs[self.active].active_pane + 1) % count;
                    self.focus_pane(next);
                }
            }
            "back" => {
                if self.tab_mut().go_back() {
                    self.after_location_change();
                }
            }
            "forward" => {
                if self.tab_mut().go_forward() {
                    self.after_location_change();
                }
            }
            "up" => {
                if let Some(parent) = self.tab().location.parent() {
                    let child = self.tab().location.folder().map(Path::to_path_buf);
                    self.navigate(parent);
                    // Select the folder we came from, like Explorer.
                    self.tab_mut().pending_select = child;
                }
            }
            "refresh" => self.refresh(),
            "edit-address" => {
                let weak = self.ui.clone();
                defer(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_start_address_edit();
                    }
                });
            }
            "focus-search" => {
                let weak = self.ui.clone();
                defer(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_focus_search();
                    }
                });
            }
            "open-path-prompt" => self.open_path_prompt(),
            "open-command-palette" => self.open_command_palette(),
            "open-settings" => self.open_settings(),
            "analyze-drive" => self.open_storage_analyzer(None),

            "select-all" => {
                self.tab_mut().select_all();
                self.sync_selection();
            }
            "clear-selection" => {
                self.tab_mut().clear_selection();
                self.sync_selection();
            }
            _ if name.starts_with("move-") || name.starts_with("extend-") => self.move_focus(name),

            "open" => self.open_selection(),
            "open-new-tab" => {
                if let [entry] = self.tab().selected_entries().as_slice() {
                    if entry.is_dir {
                        let loc = Location::Folder(entry.path.clone());
                        self.new_tab(loc);
                    } else if entry.ext == "lnk" {
                        let path = entry.path.clone();
                        self.spawn_bg(move || {
                            if let Some(target) = shell::resolve_folder_shortcut(&path) {
                                post(move |c| c.new_tab(Location::Folder(target)));
                            }
                        });
                    }
                }
            }
            "open-split-pane" => {
                if let [entry] = self.tab().selected_entries().as_slice() {
                    if entry.is_dir {
                        let loc = Location::Folder(entry.path.clone());
                        self.split_active(SplitOrientation::Vertical, Some(loc));
                    } else if entry.ext == "lnk" {
                        let path = entry.path.clone();
                        self.spawn_bg(move || {
                            if let Some(target) = shell::resolve_folder_shortcut(&path) {
                                post(move |c| {
                                    c.split_active(
                                        SplitOrientation::Vertical,
                                        Some(Location::Folder(target)),
                                    )
                                });
                            }
                        });
                    }
                }
            }

            "new-folder" if in_folder => self.prompt_new(true),
            "new-file" if in_folder => self.prompt_new(false),
            "cut" if in_folder => self.set_clipboard(true),
            "copy" if in_folder => self.set_clipboard(false),
            "paste" if in_folder => self.paste(),
            "rename" if in_folder => self.prompt_rename(),
            "batch-rename" if in_folder => self.open_batch_rename(),
            "undo" => self.undo(),
            "delete" if in_folder => self.confirm_delete(false),
            "delete-permanent" if in_folder => self.confirm_delete(true),

            "properties" => {
                let selected = self.tab().selected_paths();
                if !selected.is_empty() {
                    self.show_properties_multi(selected);
                } else if let Some(path) = self.current_folder() {
                    self.show_properties(path);
                }
            }
            "properties-current" => {
                if let Some(path) = self.tab().location.folder().map(Path::to_path_buf) {
                    self.show_properties(path);
                }
            }
            "shell-menu" => {
                if !self.tab().selected_entries().is_empty() {
                    self.open_context_menu(MenuFor::Items, None);
                } else if let Some(dir) = self.tab().location.folder().map(Path::to_path_buf) {
                    self.open_context_menu(MenuFor::Background(dir), None);
                }
            }
            "folder-context" => {
                self.last_click = None;
                self.tab_mut().clear_selection();
                self.sync_selection();
                if let Some(dir) = self.tab().location.folder().map(Path::to_path_buf) {
                    self.open_context_menu(MenuFor::Background(dir), None);
                }
            }
            "pin" => {
                if let [entry] = self.tab().selected_entries().as_slice() {
                    if entry.is_dir {
                        let path = entry.path.clone();
                        self.pin(path);
                    } else if entry.ext == "lnk" {
                        let path = entry.path.clone();
                        self.spawn_bg(move || {
                            if let Some(target) = shell::resolve_folder_shortcut(&path) {
                                post(move |c| c.pin(target));
                            }
                        });
                    }
                }
            }
            "pin-current" => {
                if let Some(path) = self.tab().location.folder().map(Path::to_path_buf) {
                    self.pin(path);
                }
            }

            "context-open"
            | "context-open-new-tab"
            | "context-open-split"
            | "context-pin"
            | "context-unpin"
            | "context-properties" => self.context_command(name),

            "recent-open" | "recent-open-location" | "recent-remove" | "recent-properties" => {
                self.recent_command(name)
            }

            "view-details" | "view-grid" => {
                self.inline_rename_cancelled();
                let mode = if name == "view-grid" {
                    ViewMode::Grid
                } else {
                    ViewMode::Details
                };
                self.set_view(mode);
            }
            "toggle-view" if in_folder => {
                self.inline_rename_cancelled();
                let mode = if self.tab().view_mode == ViewMode::Grid {
                    ViewMode::Details
                } else {
                    ViewMode::Grid
                };
                self.set_view(mode);
            }
            "copy-path" if in_folder => self.copy_path(),
            "open-terminal" if in_folder => self.open_terminal(),
            "sort-name" => self.sort_by(SortKey::Name, None),
            "sort-date" => self.sort_by(SortKey::Modified, None),
            "sort-type" => self.sort_by(SortKey::Type, None),
            "sort-size" => self.sort_by(SortKey::Size, None),
            "sort-asc" => self.sort_by(self.tab().sort, Some(true)),
            "sort-desc" => self.sort_by(self.tab().sort, Some(false)),
            "toggle-hidden" => {
                self.inline_rename_cancelled();
                self.config.show_hidden = !self.config.show_hidden;
                self.opts.show_hidden = self.config.show_hidden;
                self.config.save();
                for group in &mut self.tabs {
                    for tab in group.panes_mut() {
                        tab.rebuild_view(&self.opts);
                    }
                }
                self.sync_all();
            }
            "toggle-preview" => {
                self.config.show_preview = !self.config.show_preview;
                self.config.save();
                self.ui().set_show_preview(self.config.show_preview);
                if self.config.show_preview {
                    self.sync_preview();
                }
            }
            "preview-space" => {
                let ui = self.ui();
                if ui.get_inspector_expanded() {
                    ui.set_inspector_expanded(false);
                    ui.invoke_focus_main();
                } else if let [entry] = self.tab().selected_entries().as_slice() {
                    if crate::preview::can_modal_preview(&entry.path, entry.is_dir, &entry.ext) {
                        ui.set_inspector_expanded(true);
                        ui.invoke_focus_inspector_modal();
                        if !self.config.show_preview {
                            self.sync_preview();
                        }
                    }
                }
            }
            "theme-cycle" => {
                self.config.theme = self.config.theme.next();
                self.config.save();
                self.apply_theme();
            }
            "window-min" => self.ui().window().set_minimized(true),
            "window-toggle-max" => {
                let ui = self.ui();
                let next = !ui.window().is_maximized();
                ui.window().set_maximized(next);
                ui.set_window_maximized(next);
            }
            "window-close" => win::system::window_close(self.owner),
            _ => {}
        }
    }

    fn set_view(&mut self, mode: ViewMode) {
        self.tab_mut().view_mode = mode;
        self.config.default_view = mode;
        self.config.save();
        self.sync_location();
        let pane = self.tabs[self.active].active_pane;
        self.request_thumbnails(self.active, pane);
    }

    fn copy_path(&mut self) {
        let paths = self.tab().selected_paths();
        let text = if paths.is_empty() {
            match self.tab().location.folder() {
                Some(dir) => dir.to_string_lossy().into_owned(),
                None => return,
            }
        } else {
            paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\r\n")
        };
        let owner = self.owner;
        self.spawn_bg(move || {
            if let Err(error) = win::clipboard::set_text(owner, &text) {
                post(move |c| c.show_message("Can't copy path", &error));
            }
        });
    }

    fn open_terminal(&mut self) {
        let Some(dir) = self.tab().location.folder().map(Path::to_path_buf) else {
            return;
        };
        self.spawn_bg(move || {
            if let Err(error) = shell::open_terminal(&dir) {
                post(move |c| c.show_message("Can't open terminal", &error));
            }
        });
    }

    fn sort_by(&mut self, key: SortKey, ascending: Option<bool>) {
        let tab = self.tabs[self.active].active_tab_mut();
        tab.ascending = match ascending {
            Some(a) => a,
            None if tab.sort == key => !tab.ascending,
            None => true,
        };
        tab.sort = key;
        tab.rebuild_view(&self.opts);
        self.sync_location();
    }

    /// Keyboard navigation: `move-*` selects the target item, `extend-*`
    /// (Shift held) selects the range from the anchor to it.
    fn move_focus(&mut self, name: &str) {
        if self.tab().location.folder().is_none() {
            return;
        }
        let (extend, direction) = match name.split_once('-') {
            Some(("extend", d)) => (true, d),
            Some((_, d)) => (false, d),
            None => return,
        };
        let grid = self.tab().view_mode == ViewMode::Grid;
        let ui = self.ui();
        let columns = if grid {
            ui.invoke_grid_columns().max(1) as isize
        } else {
            1
        };
        let page = ui.invoke_page_items().max(1) as isize;
        let delta = match direction {
            "up" => -columns,
            "down" => columns,
            "left" if grid => -1,
            "right" if grid => 1,
            "first" => isize::MIN / 2,
            "last" => isize::MAX / 2,
            "page-up" => -page,
            "page-down" => page,
            _ => return,
        };
        if let Some(row) = self.tab_mut().move_focus(delta, extend) {
            ui.invoke_ensure_visible(row as i32);
        }
        self.sync_selection();
    }

    /// Type-to-select. Returns false for keys that are not text, so the UI
    /// can keep processing them.
    pub fn type_ahead(&mut self, text: &str) -> bool {
        let mut chars = text.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return false;
        };
        // Slint encodes special keys in the Unicode private use area.
        let private_use = ('\u{E000}'..='\u{F8FF}').contains(&c);
        let now = std::time::Instant::now();
        if c.is_control() || private_use || (c == ' ' && !self.tab().type_ahead_active(now)) {
            return false;
        }
        if self.tab().location.folder().is_none() {
            return false;
        }
        if let Some(row) = self.tab_mut().type_ahead(text, now) {
            self.ui().invoke_ensure_visible(row as i32);
            self.sync_selection();
        }
        // Unmatched letters are swallowed so they don't trigger anything else.
        true
    }

    pub fn search_changed(&mut self, text: &str) {
        self.inline_rename_cancelled();
        self.last_click = None;
        let active = self.active;
        let pane = self.tabs[active].active_pane;
        if self.tabs[active].active_tab().search == text {
            return;
        }
        self.tabs[active].active_tab_mut().search = text.to_string();
        self.start_search(active, pane);
    }

    pub fn background_pressed(&mut self, additive: bool) {
        self.inline_rename_cancelled();
        self.tab_mut().begin_marquee(additive);
        self.sync_selection();
    }

    pub fn marquee_changed(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if !self.marquee_capturing {
            self.marquee_capturing = true;
            win::system::set_mouse_capture(self.owner, true);
        }
        let grid = self.tab().view_mode == ViewMode::Grid;
        let changed = if grid {
            let cols = self.ui().invoke_grid_columns().max(1) as usize;
            self.tab_mut().update_marquee(|idx| {
                let col = (idx % cols) as i32;
                let row = (idx / cols) as i32;
                let tx0 = 10 + col * 108;
                let ty0 = 10 + row * 122;
                let tx1 = tx0 + 104;
                let ty1 = ty0 + 118;
                tx1 > x0 && tx0 < x1 && ty1 > y0 && ty0 < y1
            })
        } else {
            self.tab_mut().update_marquee(|row| {
                let ry0 = 4 + (row as i32) * 28;
                let ry1 = ry0 + 28;
                ry1 > y0 && ry0 < y1
            })
        };
        if changed {
            self.sync_selection_light();
        }
    }

    pub fn marquee_ended(&mut self) {
        if self.marquee_capturing {
            self.marquee_capturing = false;
            win::system::set_mouse_capture(self.owner, false);
        }
        self.sync_selection();
    }

    pub fn column_resized(&mut self, date_px: i32, type_px: i32, size_px: i32) {
        self.config.col_date_width = date_px.clamp(90, 340);
        self.config.col_type_width = type_px.clamp(80, 340);
        self.config.col_size_width = size_px.clamp(64, 240);
        self.config.save();
    }

    pub fn address_submitted(&mut self, text: &str) {
        let text = expand_env(text.trim().trim_matches('"'));
        if text.is_empty() {
            return;
        }
        match text.to_lowercase().as_str() {
            "home" => return self.navigate(Location::Home),
            "this pc" | "thispc" | "computer" => return self.navigate(Location::ThisPc),
            _ => {}
        }
        let mut path = PathBuf::from(&text);
        if path.is_relative() {
            if let Some(current) = self.tab().location.folder() {
                path = current.join(path);
            }
        }
        let tab_id = self.tab().id;
        let generation = self.tab().generation;
        let start_location = self.tab().location.clone();
        self.spawn_bg(move || {
            let is_file = path.is_file();
            post(move |c| {
                if c.tab().id != tab_id
                    || c.tab().generation != generation
                    || c.tab().location != start_location
                {
                    return;
                }
                if is_file {
                    c.open_files(vec![path]);
                } else {
                    c.navigate(Location::from_key(&path.to_string_lossy()));
                }
            });
        });
    }

    pub fn item_pressed(&mut self, row: usize, ctrl: bool, shift: bool) {
        if self.ui().get_rename_row() != row as i32 {
            self.inline_rename_cancelled();
        }
        let now = std::time::Instant::now();
        let tab_id = self.tab().id;
        let generation = self.tab().generation;
        let clicked_path = self.tab().entry_at_row(row).map(|e| e.path.clone());

        if !ctrl && !shift {
            if let (Some(last), Some(path)) = (&self.last_click, &clicked_path) {
                if last.tab_id == tab_id
                    && last.generation == generation
                    && &last.path == path
                    && now.duration_since(last.at) <= win::system::double_click_time()
                {
                    self.last_click = None;
                    self.tab_mut().press(row, false, false);
                    self.sync_selection();
                    self.item_activated(row);
                    return;
                }
            }
            self.last_click = clicked_path.map(|path| super::LastClick {
                tab_id,
                generation,
                path,
                at: now,
            });
        } else {
            self.last_click = None;
        }

        self.tab_mut().press(row, ctrl, shift);
        self.sync_selection();
    }

    fn menu_screen_pos(&self, lx: f32, ly: f32) -> (i32, i32) {
        let scale = self.ui().window().scale_factor().max(0.1);
        let cx = (lx * scale).round() as i32;
        let cy = (ly * scale).round() as i32;
        shell::client_to_screen(self.owner, cx, cy)
    }

    pub fn item_context(&mut self, row: usize, x: f32, y: f32) {
        self.inline_rename_cancelled();
        self.last_click = None;
        self.tab_mut().context_press(row);
        self.sync_selection();
        let pos = self.menu_screen_pos(x, y);
        self.open_context_menu(MenuFor::Items, Some(pos));
    }

    pub fn background_context(&mut self, x: f32, y: f32) {
        self.last_click = None;
        self.tab_mut().clear_selection();
        self.sync_selection();
        if let Some(dir) = self.tab().location.folder().map(Path::to_path_buf) {
            let pos = self.menu_screen_pos(x, y);
            self.open_context_menu(MenuFor::Background(dir), Some(pos));
        }
    }

    pub fn item_activated(&mut self, row: usize) {
        self.last_click = None;
        let Some(entry) = self.tab().entry_at_row(row) else {
            return;
        };
        if entry.is_dir {
            let loc = Location::Folder(entry.path.clone());
            self.navigate(loc);
        } else {
            let path = entry.path.clone();
            self.activate_or_open_files(vec![path], true);
        }
    }

    pub fn item_drag_started(&mut self, row: usize) {
        self.last_click = None;
        if row >= self.tab().view_len() {
            return;
        }
        let already_selected = self.tab().entry_at_row(row).is_some_and(|e| e.selected);
        if !already_selected {
            self.tab_mut().press(row, false, false);
            self.sync_selection();
        }
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let owner = self.owner;
        defer(move || {
            if win::drag_drop::start_file_drag(owner, &paths) {
                with(|c| c.refresh());
            }
        });
    }

    fn open_selection(&mut self) {
        let selected: Vec<(PathBuf, bool)> = self
            .tab()
            .selected_entries()
            .iter()
            .map(|e| (e.path.clone(), e.is_dir))
            .collect();
        let (dirs, files): (Vec<_>, Vec<_>) = selected.into_iter().partition(|(_, is_dir)| *is_dir);
        if dirs.len() == 1 && files.is_empty() {
            self.navigate(Location::Folder(dirs[0].0.clone()));
            return;
        }
        let navigate_single_shortcut = dirs.is_empty() && files.len() == 1;
        for (dir, _) in dirs {
            self.new_tab(Location::Folder(dir));
        }
        self.activate_or_open_files(
            files.into_iter().map(|(p, _)| p).collect(),
            navigate_single_shortcut,
        );
    }

    /// Resolves any `.lnk` folder shortcuts to navigate inside Lotus (or open
    /// new tabs), and opens regular files via the Shell.
    fn activate_or_open_files(&mut self, files: Vec<PathBuf>, single_navigate: bool) {
        if files.is_empty() {
            return;
        }
        if files.len() > MAX_FILES_TO_OPEN {
            self.show_message(
                "Too many files",
                &format!("Lotus opens at most {MAX_FILES_TO_OPEN} files at once. Select fewer files and try again."),
            );
            return;
        }
        self.spawn_bg(move || {
            for file in files {
                if let Some(target_dir) = shell::resolve_folder_shortcut(&file) {
                    post(move |c| {
                        let loc = Location::Folder(target_dir);
                        if single_navigate {
                            c.navigate(loc);
                        } else {
                            c.new_tab(loc);
                        }
                    });
                    continue;
                }
                match shell::open(&file) {
                    Ok(()) => {
                        let opened = file.clone();
                        post(move |c| {
                            c.config.record_recent(opened);
                            c.config.save();
                            if c.tab().location == Location::Home {
                                c.load_places();
                            }
                        });
                    }
                    Err(message) => {
                        post(move |c| c.show_message("Can't open file", &message));
                    }
                }
            }
        });
    }

    fn open_files(&mut self, files: Vec<PathBuf>) {
        self.activate_or_open_files(files, true);
    }

    pub(super) fn show_properties(&self, path: PathBuf) {
        let owner = self.owner;
        defer(move || {
            shell::show_properties(owner, &path);
        });
    }

    fn show_properties_multi(&self, paths: Vec<PathBuf>) {
        let owner = self.owner;
        defer(move || {
            shell::show_properties_multi(owner, &paths);
        });
    }

    // ---- Native Windows context menu -------------------------------------

    /// Opens the native Windows Shell context menu (the main context menu
    /// everywhere in Lotus) with Lotus actions merged in.
    pub(super) fn open_context_menu(&mut self, menu: MenuFor, pos: Option<(i32, i32)>) {
        let in_folder = self.tab().location.folder().is_some();
        let mut extras = Vec::new();
        let mut intercept: Vec<&'static str> = Vec::new();
        let mut items: Vec<PathBuf> = Vec::new();
        let mut background: Option<PathBuf> = None;
        match &menu {
            MenuFor::Items => {
                let entries = self.tab().selected_entries();
                if entries.is_empty() {
                    return;
                }
                let single_folder = matches!(entries.as_slice(), [e] if e.is_dir || e.ext == "lnk");
                let pinned = single_folder && self.config.pinned.contains(&entries[0].path);
                items = entries.iter().map(|e| e.path.clone()).collect();
                if single_folder {
                    extras.push(extra(X_OPEN_NEW_TAB, "Open in new tab", true));
                    extras.push(extra(X_OPEN_SPLIT, "Open in split pane", true));
                    extras.push(if pinned {
                        extra(X_UNPIN, "Unpin from sidebar", true)
                    } else {
                        extra(X_PIN, "Pin to sidebar", true)
                    });
                }
                if in_folder && entries.len() >= 2 {
                    extras.push(extra(X_BATCH_RENAME, "Batch rename...", true));
                }
                intercept.extend(["open", "explore", "opennewwindow"]);
                if in_folder {
                    intercept.extend(["rename", "delete", "cut", "copy"]);
                }
            }
            MenuFor::Background(dir) => {
                let pinned = self.config.pinned.contains(dir);
                let can_paste = win::clipboard::has_files() || self.clipboard.is_some();
                background = Some(dir.clone());
                extras.push(extra(X_NEW_FOLDER, "New folder", true));
                extras.push(extra(X_NEW_FILE, "New text document", true));
                extras.push(extra(X_PASTE, "Paste", can_paste));
                extras.push(extra(X_REFRESH, "Refresh", true));
                extras.push(MenuExtra::Separator);
                extras.push(if pinned {
                    extra(X_UNPIN, "Unpin from sidebar", true)
                } else {
                    extra(X_PIN, "Pin this folder to sidebar", true)
                });
            }
            MenuFor::Place(key) => {
                let path = PathBuf::from(key);
                let pinned = self.config.pinned.contains(&path);
                let is_drive = crate::location::is_drive_root(&path);
                items.push(path);
                extras.push(extra(X_OPEN_NEW_TAB, "Open in new tab", true));
                extras.push(extra(X_OPEN_SPLIT, "Open in split pane", true));
                if is_drive {
                    extras.push(extra(X_ANALYZE_STORAGE, "Analyze Storage", true));
                }
                extras.push(if pinned {
                    extra(X_UNPIN, "Unpin from sidebar", true)
                } else {
                    extra(X_PIN, "Pin to sidebar", true)
                });
                intercept.extend(["open", "explore", "opennewwindow"]);
            }
            MenuFor::Recent(path) => {
                items.push(path.clone());
                extras.push(extra(X_OPEN_LOCATION, "Open file location", true));
                extras.push(extra(X_REMOVE_RECENT, "Remove from recent", true));
                intercept.push("open");
            }
        }
        let owner = self.owner;
        let pos = pos.unwrap_or_else(shell::cursor_screen_pos);
        defer(move || {
            let target = match &background {
                Some(dir) => MenuTarget::Background(dir),
                None => MenuTarget::Items(&items),
            };
            let result = shell::show_context_menu(owner, target, pos, &extras, &intercept);
            with(move |c| c.context_menu_result(menu, result));
        });
    }

    fn context_menu_result(&mut self, menu: MenuFor, result: MenuResult) {
        match (menu, result) {
            (_, MenuResult::None) => {}
            (_, MenuResult::Invoked) => self.refresh(),
            (MenuFor::Items, MenuResult::Verb(verb)) => match verb.as_str() {
                "open" | "explore" => self.command("open"),
                "opennewwindow" => self.command("open-new-tab"),
                "rename" => self.command("rename"),
                "delete" => self.command("delete"),
                "cut" => self.command("cut"),
                "copy" => self.command("copy"),
                _ => {}
            },
            (MenuFor::Items, MenuResult::Extra(id)) => match id {
                X_OPEN_NEW_TAB => self.command("open-new-tab"),
                X_OPEN_SPLIT => self.command("open-split-pane"),
                X_BATCH_RENAME => self.command("batch-rename"),
                X_PIN => self.command("pin"),
                X_UNPIN => {
                    if let [entry] = self.tab().selected_entries().as_slice() {
                        let key = entry.path.to_string_lossy().into_owned();
                        self.context_key = Some(key);
                        self.context_command("context-unpin");
                    }
                }
                _ => {}
            },
            (MenuFor::Background(dir), MenuResult::Extra(id)) => match id {
                X_NEW_FOLDER => self.command("new-folder"),
                X_NEW_FILE => self.command("new-file"),
                X_PASTE => self.command("paste"),
                X_REFRESH => self.command("refresh"),
                X_PIN => self.command("pin-current"),
                X_UNPIN => {
                    self.context_key = Some(dir.to_string_lossy().into_owned());
                    self.context_command("context-unpin");
                }
                _ => {}
            },
            (MenuFor::Place(key), result) => {
                if matches!(result, MenuResult::Extra(X_ANALYZE_STORAGE)) {
                    self.open_storage_analyzer(Some(PathBuf::from(key)));
                    return;
                }
                self.context_key = Some(key);
                let name = match result {
                    MenuResult::Verb(v) if v == "open" || v == "explore" => "context-open",
                    MenuResult::Verb(v) if v == "opennewwindow" => "context-open-new-tab",
                    MenuResult::Extra(X_OPEN_NEW_TAB) => "context-open-new-tab",
                    MenuResult::Extra(X_OPEN_SPLIT) => "context-open-split",
                    MenuResult::Extra(X_PIN) => "context-pin",
                    MenuResult::Extra(X_UNPIN) => "context-unpin",
                    _ => return,
                };
                self.context_command(name);
            }
            (MenuFor::Recent(path), result) => {
                self.recent_context_path = Some(path);
                let name = match result {
                    MenuResult::Verb(_) => "recent-open",
                    MenuResult::Extra(X_OPEN_LOCATION) => "recent-open-location",
                    MenuResult::Extra(X_REMOVE_RECENT) => "recent-remove",
                    _ => return,
                };
                self.recent_command(name);
            }
            _ => {}
        }
    }

    // ---- Sidebar / Home context menu -----------------------------------

    pub fn sidebar_context(&mut self, key: &str, x: f32, y: f32) {
        let pinned = self
            .config
            .pinned
            .iter()
            .any(|p| p.to_string_lossy() == key);
        self.context_key = Some(key.to_string());
        let ui = self.ui();
        ui.set_context_path(key.into());
        ui.set_context_is_pinned(pinned);
        if matches!(Location::from_key(key), Location::Folder(_)) {
            let pos = self.menu_screen_pos(x, y);
            self.open_context_menu(MenuFor::Place(key.to_string()), Some(pos));
        }
    }

    fn context_command(&mut self, name: &str) {
        let Some(key) = self.context_key.clone() else {
            return;
        };
        let location = Location::from_key(&key);
        match name {
            "context-open" => self.navigate(location),
            "context-open-new-tab" => self.new_tab(location),
            "context-open-split" => self.split_active(SplitOrientation::Vertical, Some(location)),
            "context-pin" => {
                if let Location::Folder(path) = location {
                    self.pin(path);
                }
            }
            "context-unpin" => {
                if let Location::Folder(path) = location {
                    self.config.pinned.retain(|p| *p != path);
                    self.config.save();
                    self.sync_sidebar();
                    self.sync_home();
                }
            }
            "context-properties" => {
                if let Location::Folder(path) = location {
                    self.show_properties(path);
                }
            }
            _ => {}
        }
    }

    pub(super) fn pin(&mut self, path: PathBuf) {
        if !self.config.pinned.contains(&path) {
            self.config.pinned.push(path);
            self.config.save();
            self.sync_sidebar();
            self.sync_home();
            self.load_places();
        }
    }

    pub fn recent_activated(&mut self, path: &str) {
        let p = PathBuf::from(path);
        self.spawn_bg(move || {
            let exists = p.exists();
            post(move |c| {
                if exists {
                    c.activate_or_open_files(vec![p], true);
                } else {
                    c.config.remove_recent(&p);
                    c.config.save();
                    c.load_places();
                    c.show_message(
                        "File not found",
                        "This file has been moved or deleted and was removed from Recent Files.",
                    );
                }
            });
        });
    }

    pub fn recent_context(&mut self, path: &str, x: f32, y: f32) {
        self.recent_context_path = Some(PathBuf::from(path));
        let pos = self.menu_screen_pos(x, y);
        self.open_context_menu(MenuFor::Recent(PathBuf::from(path)), Some(pos));
    }

    fn recent_command(&mut self, name: &str) {
        let Some(path) = self.recent_context_path.clone() else {
            return;
        };
        match name {
            "recent-open" => self.recent_activated(&path.to_string_lossy()),
            "recent-open-location" => {
                if let Some(parent) = path.parent().map(Path::to_path_buf) {
                    self.navigate(Location::Folder(parent));
                    self.tab_mut().pending_select = Some(path);
                }
            }
            "recent-remove" => {
                self.config.remove_recent(&path);
                self.config.save();
                self.load_places();
            }
            "recent-properties" => self.show_properties(path),
            _ => {}
        }
    }
}

/// Expands %VARIABLE% references (e.g. %USERPROFILE%\Downloads).
pub(super) fn expand_env(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) if !name.is_empty() => out.push_str(&value),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_expansion() {
        std::env::set_var("LOTUS_TEST_VAR", r"C:\x");
        assert_eq!(expand_env(r"%LOTUS_TEST_VAR%\y"), r"C:\x\y");
        assert_eq!(expand_env("%NOPE_LOTUS%"), "%NOPE_LOTUS%");
        assert_eq!(expand_env("50%"), "50%");
        assert_eq!(expand_env("plain"), "plain");
    }
}
