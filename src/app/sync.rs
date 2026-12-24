//! Theme management and Rust → Slint UI state synchronization (`sync_*`).

use std::path::Path;

use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};

use crate::config::ThemeMode;
use crate::format::format_size;
use crate::fs_scan;
use crate::location::{breadcrumb_segments, is_drive_root, Location};
use crate::media;
use crate::preview::{self, EnrichedPreview};
use crate::win;
use crate::{Crumb, DividerRect, FileItem, NavItem, PaneRect, PaneState, PreviewMeta, TabItem, Theme};

use super::{post, Controller};

impl Controller {
    // =====================================================================
    // Theme
    // =====================================================================

    pub(super) fn apply_theme(&mut self) {
        if self.config.theme == ThemeMode::System {
            self.system_dark = win::system::system_prefers_dark();
        }
        let dark = match self.config.theme {
            ThemeMode::System => self.system_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        };
        let ui = self.ui();
        ui.global::<Theme>().set_dark(dark);
        ui.set_theme_mode(self.config.theme.ui_index());
        win::system::set_title_bar_dark(self.owner, dark);
    }

    pub(super) fn on_system_theme_change(&mut self) {
        if self.config.theme == ThemeMode::System {
            let prefers_dark = win::system::system_prefers_dark();
            if prefers_dark != self.system_dark {
                self.apply_theme();
            }
        }
    }

    // =====================================================================
    // UI synchronisation
    // =====================================================================

    pub(super) fn sync_all(&mut self) {
        self.sync_tabs();
        self.sync_location();
        self.sync_home();
        let ui = self.ui();
        ui.set_show_hidden(self.config.show_hidden);
    }

    pub(super) fn location_title(&self, location: &Location) -> String {
        if let Location::Folder(path) = location {
            if is_drive_root(path) {
                if let Some(drive) = self.drives.iter().find(|d| d.root == *path) {
                    return drive.name.clone();
                }
            }
        }
        location.title()
    }

    pub(super) fn sync_tabs(&mut self) {
        let titles: Vec<TabItem> = self
            .tabs
            .iter()
            .map(|g| {
                let first = self.location_title(&g.panes[0].location);
                let rest: Vec<String> = g.panes[1..]
                    .iter()
                    .map(|t| self.location_title(&t.location))
                    .collect();
                let p1 = g
                    .panes
                    .get(1)
                    .map(|t| self.location_title(&t.location))
                    .unwrap_or_default();
                let p2 = g
                    .panes
                    .get(2)
                    .map(|t| self.location_title(&t.location))
                    .unwrap_or_default();
                TabItem {
                    title: first.into(),
                    is_split: g.is_split(),
                    secondary_title: rest.join(" | ").into(),
                    pane_count: g.pane_count() as i32,
                    pane1_title: p1.into(),
                    pane2_title: p2.into(),
                }
            })
            .collect();
        let model = &self.tabs_model;
        if model.row_count() == titles.len() {
            for (i, item) in titles.into_iter().enumerate() {
                if model.row_data(i).is_none_or(|old| {
                    old.title != item.title
                        || old.is_split != item.is_split
                        || old.secondary_title != item.secondary_title
                        || old.pane_count != item.pane_count
                        || old.pane1_title != item.pane1_title
                        || old.pane2_title != item.pane2_title
                }) {
                    model.set_row_data(i, item);
                }
            }
        } else {
            model.set_vec(titles);
        }
        let ui = self.ui();
        ui.set_active_tab(self.active as i32);
        let group = &self.tabs[self.active];
        let joined: Vec<String> = group
            .panes
            .iter()
            .map(|t| self.location_title(&t.location))
            .collect();
        ui.set_window_title(format!("{} - Lotus", joined.join(" | ")).into());
    }

    fn pane_state(&self, tab: &crate::tabs::Tab) -> PaneState {
        let has_search = !tab.search.trim().is_empty();
        let page = match tab.location {
            Location::Folder(_) => 0,
            Location::Home | Location::ThisPc if has_search => 0,
            Location::Home => 1,
            Location::ThisPc => 2,
        };
        let empty = if tab.loading {
            "Loading…"
        } else if tab.searching {
            "Searching…"
        } else if !tab.search.is_empty() {
            "No items match your search."
        } else {
            "This folder is empty."
        };
        PaneState {
            title: self.location_title(&tab.location).into(),
            path_hint: match &tab.location {
                Location::Folder(p) => p.to_string_lossy().as_ref().into(),
                _ => "".into(),
            },
            page,
            view_mode: tab.view_mode.ui_index(),
            sort_column: tab.sort.ui_index(),
            sort_ascending: tab.ascending,
            error_text: tab.error.clone().unwrap_or_default().into(),
            empty_text: empty.into(),
            multi_selection: tab.selected_entries().len() > 1,
        }
    }

    pub(super) fn sync_layout(&self) {
        let ui = self.ui();
        let (panes, divs) = self.tabs[self.active].layout();
        let pane_rect = |i: usize| {
            panes
                .get(i)
                .map(|r| PaneRect {
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                })
                .unwrap_or(PaneRect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                })
        };
        let div_rect = |i: usize| {
            divs.get(i)
                .map(|d| DividerRect {
                    visible: true,
                    node_id: d.node_id as i32,
                    horizontal: d.horizontal,
                    x: d.x,
                    y: d.y,
                    w: d.w,
                    h: d.h,
                    parent_origin: d.parent_origin,
                    parent_span: d.parent_span,
                    ratio: d.ratio,
                })
                .unwrap_or(DividerRect {
                    visible: false,
                    node_id: 0,
                    horizontal: false,
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                    parent_origin: 0.0,
                    parent_span: 0.0,
                    ratio: 0.5,
                })
        };
        ui.set_p0_rect(pane_rect(0));
        ui.set_p1_rect(pane_rect(1));
        ui.set_p2_rect(pane_rect(2));
        ui.set_p3_rect(pane_rect(3));
        ui.set_d0_rect(div_rect(0));
        ui.set_d1_rect(div_rect(1));
        ui.set_d2_rect(div_rect(2));
    }

    pub(super) fn sync_location(&mut self) {
        let ui = self.ui();
        let group = &self.tabs[self.active];
        let count = group.pane_count();
        let is_split = group.is_split();
        let active_pane = if is_split { group.active_pane.min(count - 1) } else { 0 };
        ui.set_pane_count(count as i32);
        ui.set_is_split(is_split);
        ui.set_active_pane(active_pane as i32);
        self.sync_layout();

        if let Some(p) = group.panes.first() {
            ui.set_pane0_state(self.pane_state(p));
            ui.set_pane0_files(ModelRc::from(p.model.clone()));
        }
        if let Some(p) = group.panes.get(1) {
            ui.set_pane1_state(self.pane_state(p));
            ui.set_pane1_files(ModelRc::from(p.model.clone()));
        }
        if let Some(p) = group.panes.get(2) {
            ui.set_pane2_state(self.pane_state(p));
            ui.set_pane2_files(ModelRc::from(p.model.clone()));
        }
        if let Some(p) = group.panes.get(3) {
            ui.set_pane3_state(self.pane_state(p));
            ui.set_pane3_files(ModelRc::from(p.model.clone()));
        }

        // Top-level chrome (address bar, nav buttons, search, toolbar) follows the active pane.
        let tab = group.active_tab();
        let has_search = !tab.search.trim().is_empty();
        let page = match tab.location {
            Location::Folder(_) => 0,
            Location::Home | Location::ThisPc if has_search => 0,
            Location::Home => 1,
            Location::ThisPc => 2,
        };
        ui.set_page(page);
        ui.set_current_key(tab.location.key().into());
        ui.set_address_text(match &tab.location {
            Location::Folder(p) => p.to_string_lossy().as_ref().into(),
            other => self.location_title(other).into(),
        });
        ui.set_crumbs(ModelRc::new(VecModel::from(self.crumbs(&tab.location))));
        ui.set_can_back(tab.can_back());
        ui.set_can_forward(tab.can_forward());
        ui.set_can_up(tab.location.parent().is_some());
        ui.set_can_modify(tab.location.folder().is_some());
        ui.set_files(ModelRc::from(tab.model.clone()));
        ui.set_view_mode(tab.view_mode.ui_index());
        ui.set_sort_column(tab.sort.ui_index());
        ui.set_sort_ascending(tab.ascending);
        ui.set_search_text(tab.search.as_str().into());
        ui.set_loading(tab.loading || tab.searching);
        ui.set_error_text(tab.error.clone().unwrap_or_default().into());
        let empty = if tab.loading {
            "Loading…"
        } else if tab.searching {
            "Searching…"
        } else if !tab.search.is_empty() {
            "No items match your search."
        } else {
            "This folder is empty."
        };
        ui.set_empty_text(empty.into());
        self.sync_tabs();
        self.sync_selection();
    }

    fn crumbs(&self, location: &Location) -> Vec<Crumb> {
        let crumb = |label: &str, key: String| Crumb {
            label: label.into(),
            key: key.into(),
        };
        match location {
            Location::Home => vec![crumb("Home", location.key())],
            Location::ThisPc => vec![crumb("This PC", location.key())],
            Location::Folder(path) => {
                let mut crumbs = vec![crumb("This PC", Location::ThisPc.key())];
                for (i, (label, seg_path)) in breadcrumb_segments(path).into_iter().enumerate() {
                    let label = if i == 0 {
                        self.drives
                            .iter()
                            .find(|d| d.root == seg_path)
                            .map(|d| d.name.clone())
                            .unwrap_or(label)
                    } else {
                        label
                    };
                    crumbs.push(crumb(&label, seg_path.to_string_lossy().into_owned()));
                }
                crumbs
            }
        }
    }

    /// Lightweight selection sync used during high-frequency marquee drags
    /// (skips clipboard syscall and background preview thread spawning).
    pub(super) fn sync_selection_light(&self) {
        let ui = self.ui();
        let group = &self.tabs[self.active];
        let tab = group.active_tab();
        let entries = tab.selected_entries();
        let selected = entries.len();
        let can_open_new_tab = matches!(entries.as_slice(), [e] if e.is_dir || e.ext == "lnk");
        ui.set_has_selection(selected > 0);
        ui.set_single_selection(selected == 1);
        ui.set_can_open_new_tab(can_open_new_tab);
        let state = self.pane_state(tab);
        match group.active_pane {
            0 => ui.set_pane0_state(state),
            1 => ui.set_pane1_state(state),
            2 => ui.set_pane2_state(state),
            3 => ui.set_pane3_state(state),
            _ => {}
        }
        self.sync_status();
    }

    pub(super) fn sync_selection(&mut self) {
        self.sync_selection_light();
        self.ui()
            .set_can_paste(win::clipboard::has_files() || self.clipboard.is_some());
        self.sync_preview();
    }

    /// Populates the always-visible right preview panel immediately from in-memory
    /// state and kicks off a background task for enriched content (high-res image,
    /// text/code snippet, folder contents count, or `.lnk` target).
    pub(super) fn sync_preview(&mut self) {
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let gen = self.preview_gen;
        let ui = self.ui();
        let folder_icon = media::icon_image(fs_scan::type_info("", true).0);

        let meta_row = |label: &str, value: String| PreviewMeta {
            label: label.into(),
            value: value.into(),
        };

        let selected = self.tab().selected_entries();
        match selected.as_slice() {
            [entry] => {
                let path = entry.path.clone();
                let is_dir = entry.is_dir;
                let ext = entry.ext.clone();
                let icon = media::icon_image(entry.icon);
                let cached_thumb = self.tab().thumb_of_path(&path);

                ui.set_preview_title(entry.name.as_str().into());
                ui.set_preview_subtitle(entry.type_name.as_ref().into());
                ui.set_preview_icon(icon);
                ui.set_preview_has_image(cached_thumb.is_some());
                ui.set_preview_image(cached_thumb.unwrap_or_default());
                ui.set_preview_text("".into());

                let mut base_meta = vec![meta_row("Type", entry.type_name.to_string())];
                if !is_dir {
                    base_meta.push(meta_row(
                        "Size",
                        format!("{} ({} bytes)", format_size(entry.size), entry.size),
                    ));
                }
                if let Some(modified) = entry.modified {
                    let text = win::system::format_datetime(modified);
                    if !text.is_empty() {
                        base_meta.push(meta_row("Modified", text));
                    }
                }
                if let Some(parent) = path.parent() {
                    base_meta.push(meta_row("Location", parent.display().to_string()));
                }
                ui.set_preview_meta(ModelRc::new(VecModel::from(base_meta.clone())));

                // The enriched preview reads the file; skip it while both the
                // Inspector panel and modal are hidden.
                if !self.config.show_preview && !ui.get_inspector_expanded() {
                    return;
                }
                self.spawn_bg(move || {
                    let enriched = preview::inspect_path(&path, is_dir, &ext);
                    post(move |c| c.preview_ready(gen, base_meta, enriched));
                });
            }
            many if !many.is_empty() => {
                let total = many.len();
                let dirs = many.iter().filter(|e| e.is_dir).count();
                let files = total - dirs;
                let bytes: u64 = many.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();

                ui.set_preview_title(format!("{total} items selected").into());
                ui.set_preview_subtitle(
                    match (dirs, files) {
                        (d, 0) => format!("{d} folders"),
                        (0, f) => format!("{f} files"),
                        (d, f) => format!("{d} folders, {f} files"),
                    }
                    .into(),
                );
                ui.set_preview_icon(folder_icon);
                ui.set_preview_has_image(false);
                ui.set_preview_image(Image::default());
                ui.set_preview_text("".into());

                let mut meta = vec![meta_row("Selected", format!("{total} items"))];
                if dirs > 0 {
                    meta.push(meta_row("Folders", dirs.to_string()));
                }
                if files > 0 {
                    meta.push(meta_row("Files", files.to_string()));
                    meta.push(meta_row(
                        "Total size",
                        format!("{} ({} bytes)", format_size(bytes), bytes),
                    ));
                }
                if let Some(loc) = self.tab().location.folder() {
                    meta.push(meta_row("Location", loc.display().to_string()));
                }
                ui.set_preview_meta(ModelRc::new(VecModel::from(meta)));
            }
            _ => match &self.tab().location {
                Location::Folder(path) => {
                    let tab = self.tab();
                    let title = self.location_title(&tab.location);
                    let icon = self
                        .path_icons
                        .get(path)
                        .copied()
                        .map(media::icon_image)
                        .unwrap_or(folder_icon);
                    let (total, dirs, files, bytes) = tab.folder_stats();

                    ui.set_preview_title(title.into());
                    ui.set_preview_subtitle("Current Folder".into());
                    ui.set_preview_icon(icon);
                    ui.set_preview_has_image(false);
                    ui.set_preview_image(Image::default());
                    ui.set_preview_text("".into());

                    let mut meta = vec![
                        meta_row("Items", total.to_string()),
                        meta_row("Folders", dirs.to_string()),
                        meta_row("Files", files.to_string()),
                    ];
                    if bytes > 0 {
                        meta.push(meta_row("Total size", format_size(bytes)));
                    }
                    meta.push(meta_row("Path", path.display().to_string()));
                    ui.set_preview_meta(ModelRc::new(VecModel::from(meta)));
                }
                Location::Home | Location::ThisPc => {
                    let is_home = self.tab().location == Location::Home;
                    ui.set_preview_title(if is_home { "Home" } else { "This PC" }.into());
                    ui.set_preview_subtitle(
                        if is_home {
                            "Workspace Overview"
                        } else {
                            "Storage Overview"
                        }
                        .into(),
                    );
                    ui.set_preview_icon(folder_icon);
                    ui.set_preview_has_image(false);
                    ui.set_preview_image(Image::default());
                    ui.set_preview_text("".into());

                    let total_cap: u64 = self.drives.iter().map(|d| d.total_bytes).sum();
                    let total_free: u64 = self.drives.iter().map(|d| d.free_bytes).sum();
                    let mut meta = vec![
                        meta_row("Drives", self.drives.len().to_string()),
                        meta_row(
                            "Quick access",
                            (self.places.len() + self.config.pinned.len()).to_string(),
                        ),
                    ];
                    if total_cap > 0 {
                        meta.push(meta_row("Capacity", format_size(total_cap)));
                        meta.push(meta_row("Available", format_size(total_free)));
                    }
                    ui.set_preview_meta(ModelRc::new(VecModel::from(meta)));
                }
            },
        }
    }

    fn preview_ready(&mut self, gen: u64, mut meta: Vec<PreviewMeta>, enriched: EnrichedPreview) {
        if self.preview_gen != gen {
            return;
        }
        let ui = self.ui();
        if let Some(pixels) = enriched.image {
            ui.set_preview_image(media::to_image(&pixels));
            ui.set_preview_has_image(true);
        }
        if !enriched.text_snippet.is_empty() {
            ui.set_preview_text(enriched.text_snippet.into());
        }
        if !enriched.extra_meta.is_empty() {
            for (k, v) in enriched.extra_meta {
                meta.push(PreviewMeta {
                    label: k.into(),
                    value: v.into(),
                });
            }
            ui.set_preview_meta(ModelRc::new(VecModel::from(meta)));
        }
    }

    pub(super) fn sync_status(&self) {
        let ui = self.ui();
        let tab = self.tab();
        let has_search = !tab.search.trim().is_empty();
        let left = match tab.location {
            Location::Folder(_) if tab.error.is_none() && !tab.loading => tab.status_text(),
            Location::Folder(_) => String::new(),
            Location::Home | Location::ThisPc if has_search => tab.status_text(),
            Location::Home => count_label(
                self.places.len()
                    + self.config.pinned.len()
                    + self.drives.len()
                    + self.recent_items.len(),
            ),
            Location::ThisPc => count_label(self.drives.len()),
        };
        ui.set_status_left(left.into());
        let (git_label, git_error) = match &tab.git_state {
            crate::git::GitQueryResult::NotRepo => (String::new(), false),
            crate::git::GitQueryResult::Ready(snapshot) => {
                (snapshot.summary.display_label(), false)
            }
            crate::git::GitQueryResult::Unavailable(msg) => (msg.clone(), true),
        };
        ui.set_git_status_label(git_label.into());
        ui.set_git_status_error(git_error);
        let right = match self.busy_ops.as_slice() {
            [] if tab.loading => "Loading…".to_string(),
            [] if tab.searching => "Searching…".to_string(),
            [] => String::new(),
            [one] => format!("{one}…"),
            many => format!("{} operations in progress…", many.len()),
        };
        ui.set_status_right(right.into());
    }

    pub(super) fn sync_sidebar(&self) {
        let ui = self.ui();
        let mut places = vec![NavItem {
            label: "Home".into(),
            key: Location::Home.key().into(),
            icon_key: "home".into(),
        }];
        places.extend(self.places.iter().map(|p| NavItem {
            label: p.label.into(),
            key: p.path.to_string_lossy().as_ref().into(),
            icon_key: p.key.into(),
        }));
        ui.set_nav_places(ModelRc::new(VecModel::from(places)));

        let pinned: Vec<NavItem> = self
            .config
            .pinned
            .iter()
            .map(|p| NavItem {
                label: Location::Folder(p.clone()).title().into(),
                key: p.to_string_lossy().as_ref().into(),
                icon_key: "pinned".into(),
            })
            .collect();
        ui.set_nav_pinned(ModelRc::new(VecModel::from(pinned)));

        let drives: Vec<NavItem> = self
            .drives
            .iter()
            .map(|d| NavItem {
                label: d.name.as_str().into(),
                key: d.root.to_string_lossy().as_ref().into(),
                icon_key: "drive".into(),
            })
            .collect();
        ui.set_nav_drives(ModelRc::new(VecModel::from(drives)));
    }

    pub(super) fn sync_home(&self) {
        let ui = self.ui();
        let folder_icon = fs_scan::type_info("", true).0;
        let tile = |label: String, path: &Path| FileItem {
            name: label.into(),
            path: path.to_string_lossy().as_ref().into(),
            is_dir: true,
            icon: media::icon_image(self.path_icons.get(path).copied().unwrap_or(folder_icon)),
            ..Default::default()
        };
        let mut pinned: Vec<FileItem> = self
            .places
            .iter()
            .map(|p| tile(p.label.to_string(), &p.path))
            .collect();
        pinned.extend(
            self.config
                .pinned
                .iter()
                .map(|p| tile(Location::Folder(p.clone()).title(), p)),
        );
        ui.set_home_pinned(ModelRc::new(VecModel::from(pinned)));

        let drives: Vec<FileItem> = self
            .drives
            .iter()
            .map(|d| {
                let used = d.total_bytes.saturating_sub(d.free_bytes);
                FileItem {
                    name: d.name.as_str().into(),
                    path: d.root.to_string_lossy().as_ref().into(),
                    is_dir: true,
                    icon: media::icon_image(
                        self.path_icons.get(&d.root).copied().unwrap_or(folder_icon),
                    ),
                    usage: if d.total_bytes > 0 {
                        used as f32 / d.total_bytes as f32
                    } else {
                        0.0
                    },
                    detail: if d.total_bytes > 0 {
                        format!(
                            "{} free of {}",
                            crate::format::format_size(d.free_bytes),
                            crate::format::format_size(d.total_bytes)
                        )
                        .into()
                    } else {
                        "".into()
                    },
                    ..Default::default()
                }
            })
            .collect();
        ui.set_drives(ModelRc::new(VecModel::from(drives)));

        let recent: Vec<FileItem> = self
            .recent_items
            .iter()
            .map(|e| FileItem {
                name: e.name.as_str().into(),
                path: e.path.to_string_lossy().as_ref().into(),
                is_dir: false,
                type_name: e.type_name.as_ref().into(),
                size_text: format_size(e.size).into(),
                modified_text: e
                    .modified
                    .map(win::system::format_datetime)
                    .unwrap_or_default()
                    .into(),
                icon: media::icon_image(e.icon),
                detail: e
                    .path
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into(),
                ..Default::default()
            })
            .collect();
        ui.set_home_recent(ModelRc::new(VecModel::from(recent)));
    }
}

pub(super) fn count_label(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} items")
    }
}
