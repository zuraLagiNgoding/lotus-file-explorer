//! Controller glue for the Storage Analyzer overlay: drive selection,
//! background scanning with progress and cancellation, hierarchical navigation,
//! treemap sync, and Open / Reveal actions in Lotus.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use slint::{ModelRc, VecModel};

use crate::format::format_size;
use crate::location::Location;
use crate::storage_analyzer::{compute_treemap, scan_path, AnalyzerSort, ScanProgress, ScanResult};
use crate::{AnalyzerDrive, StorageRow, TreemapTile};

use super::{defer, post, Controller};

fn drive_root_of(path: &Path) -> Option<PathBuf> {
    let mut comps = path.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Prefix(p)), Some(Component::RootDir)) => {
            let mut root = PathBuf::new();
            root.push(p.as_os_str());
            root.push("\\");
            Some(root)
        }
        _ => None,
    }
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

impl Controller {
    pub(super) fn open_storage_analyzer(&mut self, explicit_drive: Option<PathBuf>) {
        if self.dialog.is_some()
            || self.ui().get_inspector_expanded()
            || self.ui().get_settings_open()
            || self.path_prompt.open
            || self.command_palette.open
            || self.batch_rename.open
        {
            return;
        }

        let target_drive = explicit_drive
            .or_else(|| self.tab().location.folder().and_then(drive_root_of))
            .or_else(|| self.drives.first().map(|d| d.root.clone()));

        let Some(drive_root) = target_drive else {
            self.show_message("Analyze Drive", "No drives are available to analyze.");
            return;
        };

        self.inline_rename_cancelled();
        self.sync_storage_analyzer_drives();
        self.ui().set_storage_analyzer_open(true);
        self.start_storage_scan(drive_root);

        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_storage_analyzer();
            }
        });
    }

    pub(super) fn close_storage_analyzer(&mut self) {
        if !self.storage_analyzer.open {
            return;
        }
        self.storage_analyzer.close();
        let ui = self.ui();
        ui.set_storage_analyzer_open(false);
        ui.set_storage_analyzer_scanning(false);
        ui.set_storage_analyzer_rows(ModelRc::new(VecModel::from(Vec::<StorageRow>::new())));
        ui.set_storage_analyzer_tiles(ModelRc::new(VecModel::from(Vec::<TreemapTile>::new())));
        ui.invoke_focus_main();
    }

    fn sync_storage_analyzer_drives(&self) {
        let drives: Vec<AnalyzerDrive> = self
            .drives
            .iter()
            .map(|d| {
                let letter = d
                    .root
                    .to_string_lossy()
                    .trim_end_matches('\\')
                    .to_string();
                AnalyzerDrive {
                    label: letter.into(),
                    path: d.root.to_string_lossy().into_owned().into(),
                }
            })
            .collect();
        self.ui()
            .set_storage_analyzer_drives(ModelRc::new(VecModel::from(drives)));
    }

    pub(super) fn start_storage_scan(&mut self, drive_root: PathBuf) {
        let (gen, cancel) = self.storage_analyzer.begin_scan(drive_root.clone());
        self.sync_storage_analyzer();

        self.spawn_bg(move || {
            let result = scan_path(&drive_root, cancel.flag(), move |progress| {
                post(move |c| c.storage_analyzer_progress(gen, progress));
            });
            let result = Arc::new(result);
            post(move |c| c.storage_analyzer_finished(gen, result));
        });
    }

    fn storage_analyzer_progress(&mut self, gen: u64, progress: ScanProgress) {
        if !self.storage_analyzer.open || self.storage_analyzer.generation != gen {
            return;
        }
        self.storage_analyzer.progress = progress;
        self.sync_storage_analyzer_stats_only();
    }

    fn storage_analyzer_finished(&mut self, gen: u64, result: Arc<ScanResult>) {
        if !self.storage_analyzer.open || self.storage_analyzer.generation != gen {
            return;
        }
        self.storage_analyzer.scanning = false;
        self.storage_analyzer.result = Some(result);
        self.storage_analyzer.current_node = 0;
        self.storage_analyzer.selected_node = None;
        self.sync_storage_analyzer();
    }

    pub(super) fn storage_analyzer_select_drive(&mut self, path: &str) {
        if !self.storage_analyzer.open {
            return;
        }
        let target = PathBuf::from(path);
        if target == self.storage_analyzer.drive_root && self.storage_analyzer.scanning {
            return;
        }
        self.start_storage_scan(target);
    }

    pub(super) fn storage_analyzer_cancel(&mut self) {
        if !self.storage_analyzer.open || !self.storage_analyzer.scanning {
            return;
        }
        self.storage_analyzer.cancel_scan();
        self.sync_storage_analyzer_stats_only();
    }

    pub(super) fn storage_analyzer_rescan(&mut self) {
        if !self.storage_analyzer.open {
            return;
        }
        let drive = self.storage_analyzer.drive_root.clone();
        if !drive.as_os_str().is_empty() {
            self.start_storage_scan(drive);
        }
    }

    pub(super) fn storage_analyzer_select_node(&mut self, node_id: i32) {
        if node_id < 0 {
            return;
        }
        let Some(result) = &self.storage_analyzer.result else {
            return;
        };
        if (node_id as usize) < result.nodes.len() {
            self.storage_analyzer.selected_node = Some(node_id as usize);
            let ui = self.ui();
            ui.set_storage_analyzer_selected_node(node_id);
            ui.set_storage_analyzer_has_selection(true);
        }
    }

    pub(super) fn storage_analyzer_open_node(&mut self, node_id: i32) {
        if node_id < 0 {
            return;
        }
        let Some(result) = &self.storage_analyzer.result else {
            return;
        };
        let Some(node) = result.nodes.get(node_id as usize) else {
            return;
        };
        if !node.is_dir {
            return;
        }
        self.storage_analyzer.current_node = node.id;
        self.storage_analyzer.selected_node = None;
        self.sync_storage_analyzer();
    }

    pub(super) fn storage_analyzer_up(&mut self) {
        let Some(result) = &self.storage_analyzer.result else {
            return;
        };
        let Some(current) = result.nodes.get(self.storage_analyzer.current_node) else {
            return;
        };
        if let Some(parent_id) = current.parent {
            self.storage_analyzer.current_node = parent_id;
            self.storage_analyzer.selected_node = None;
            self.sync_storage_analyzer();
        }
    }

    pub(super) fn storage_analyzer_set_sort(&mut self, mode: i32) {
        self.storage_analyzer.sort = AnalyzerSort::from_index(mode);
        self.sync_storage_analyzer();
    }

    pub(super) fn storage_analyzer_open_in_lotus(&mut self) {
        let Some(target_path) = self.selected_analyzer_node().map(|n| (n.path.clone(), n.is_dir))
        else {
            return;
        };
        let (path, is_dir) = target_path;
        self.close_storage_analyzer();
        if is_dir {
            self.navigate(Location::Folder(path));
        } else if let Some(parent) = path.parent().map(Path::to_path_buf) {
            self.navigate(Location::Folder(parent));
            self.tab_mut().pending_select = Some(path);
        }
    }

    pub(super) fn storage_analyzer_reveal_in_parent(&mut self) {
        let Some(path) = self.selected_analyzer_node().map(|n| n.path.clone()) else {
            return;
        };
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        self.close_storage_analyzer();
        self.navigate(Location::Folder(parent));
        self.tab_mut().pending_select = Some(path);
    }

    fn selected_analyzer_node(&self) -> Option<&crate::storage_analyzer::ScanNode> {
        let result = self.storage_analyzer.result.as_ref()?;
        let id = self.storage_analyzer.selected_node?;
        result.nodes.get(id)
    }

    fn sync_storage_analyzer_stats_only(&self) {
        let ui = self.ui();
        ui.set_storage_analyzer_scanning(self.storage_analyzer.scanning);
        if self.storage_analyzer.scanning {
            let p = &self.storage_analyzer.progress;
            ui.set_storage_analyzer_total_size(format_size(p.scanned_size).into());
            ui.set_storage_analyzer_files(p.file_count.to_string().into());
            ui.set_storage_analyzer_dirs(p.dir_count.to_string().into());
            ui.set_storage_analyzer_duration(format_duration_ms(p.elapsed_ms).into());
            let status = if p.skipped_count > 0 {
                format!("Scanning… ({} skipped)", p.skipped_count)
            } else {
                "Scanning…".to_string()
            };
            ui.set_storage_analyzer_status(status.into());
            ui.set_storage_analyzer_status_warn(p.skipped_count > 0);
            if !p.current_path.is_empty() {
                ui.set_storage_analyzer_path(p.current_path.as_str().into());
            }
        } else if let Some(result) = &self.storage_analyzer.result {
            let s = &result.stats;
            ui.set_storage_analyzer_total_size(format_size(s.total_size).into());
            ui.set_storage_analyzer_files(s.file_count.to_string().into());
            ui.set_storage_analyzer_dirs(s.dir_count.to_string().into());
            ui.set_storage_analyzer_duration(format_duration_ms(s.duration_ms).into());
            let mut notes = Vec::new();
            if s.cancelled {
                notes.push("Cancelled".to_string());
            } else {
                notes.push("Complete".to_string());
            }
            if s.skipped_count > 0 {
                let sample = result
                    .skipped_samples
                    .first()
                    .map(|loc| format!(" (e.g. {}: {})", loc.path.display(), loc.reason))
                    .unwrap_or_default();
                notes.push(format!("{} skipped/inaccessible{sample}", s.skipped_count));
            }
            if s.truncated {
                notes.push("node cap reached".to_string());
            }
            ui.set_storage_analyzer_status(notes.join(" • ").into());
            ui.set_storage_analyzer_status_warn(s.skipped_count > 0 || s.truncated || s.cancelled);
        } else {
            ui.set_storage_analyzer_status("Cancelling…".into());
            ui.set_storage_analyzer_status_warn(true);
        }
    }

    fn sync_storage_analyzer(&self) {
        let ui = self.ui();
        ui.set_storage_analyzer_drive(self.storage_analyzer.drive_root.to_string_lossy().as_ref().into());
        ui.set_storage_analyzer_sort_mode(self.storage_analyzer.sort.as_index());
        self.sync_storage_analyzer_stats_only();

        let Some(result) = &self.storage_analyzer.result else {
            ui.set_storage_analyzer_path(self.storage_analyzer.drive_root.to_string_lossy().as_ref().into());
            ui.set_storage_analyzer_can_up(false);
            ui.set_storage_analyzer_has_selection(false);
            ui.set_storage_analyzer_selected_node(-1);
            ui.set_storage_analyzer_rows(ModelRc::new(VecModel::from(Vec::<StorageRow>::new())));
            ui.set_storage_analyzer_tiles(ModelRc::new(VecModel::from(Vec::<TreemapTile>::new())));
            return;
        };

        let Some(current) = result.nodes.get(self.storage_analyzer.current_node) else {
            return;
        };
        ui.set_storage_analyzer_path(current.path.to_string_lossy().as_ref().into());
        ui.set_storage_analyzer_can_up(current.parent.is_some());
        ui.set_storage_analyzer_selected_node(
            self.storage_analyzer
                .selected_node
                .map_or(-1, |id| id as i32),
        );
        ui.set_storage_analyzer_has_selection(self.storage_analyzer.selected_node.is_some());

        let mut children: Vec<usize> = current.children.clone();
        match self.storage_analyzer.sort {
            AnalyzerSort::SizeDesc => {
                children.sort_unstable_by(|&a, &b| {
                    result.nodes[b].logical_size.cmp(&result.nodes[a].logical_size)
                });
            }
            AnalyzerSort::NameAsc => {
                children.sort_unstable_by(|&a, &b| {
                    crate::format::natural_cmp(&result.nodes[a].name, &result.nodes[b].name)
                });
            }
            AnalyzerSort::ItemsDesc => {
                children.sort_unstable_by(|&a, &b| {
                    let items_a = result.nodes[a].file_count + result.nodes[a].dir_count;
                    let items_b = result.nodes[b].file_count + result.nodes[b].dir_count;
                    items_b.cmp(&items_a)
                });
            }
        }

        let parent_size = current.logical_size.max(1) as f64;
        let rows: Vec<StorageRow> = children
            .into_iter()
            .filter_map(|cid| result.nodes.get(cid))
            .map(|n| {
                let frac = (n.logical_size as f64 / parent_size).clamp(0.0, 1.0) as f32;
                let pct = frac * 100.0;
                let pct_text = if n.logical_size == 0 {
                    "0%".to_string()
                } else if pct < 0.1 {
                    "<0.1%".to_string()
                } else {
                    format!("{pct:.1}%")
                };
                let items = if n.is_dir {
                    (n.file_count + n.dir_count).to_string()
                } else {
                    "1".to_string()
                };
                StorageRow {
                    node_id: n.id as i32,
                    name: n.name.as_str().into(),
                    is_dir: n.is_dir,
                    size_text: format_size(n.logical_size).into(),
                    percent: frac,
                    percent_text: pct_text.into(),
                    items_text: items.into(),
                }
            })
            .collect();
        ui.set_storage_analyzer_rows(ModelRc::new(VecModel::from(rows)));

        let rects = compute_treemap(result, self.storage_analyzer.current_node);
        let tiles: Vec<TreemapTile> = rects
            .into_iter()
            .map(|r| TreemapTile {
                node_id: r.node_id,
                name: r.name.into(),
                size_text: r.size_text.into(),
                is_dir: r.is_dir,
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                color_idx: r.color_idx,
            })
            .collect();
        ui.set_storage_analyzer_tiles(ModelRc::new(VecModel::from(tiles)));
    }
}
