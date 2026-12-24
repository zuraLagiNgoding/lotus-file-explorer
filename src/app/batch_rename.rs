//! Controller glue for Batch Rename: modal lifecycle, async sibling-name
//! scanning, live preview sync, safe background execution, and undo integration.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use slint::{ModelRc, VecModel};

use crate::batch_rename::{
    build_preview, collect_existing_names, execute_rename_pairs, BatchRenameItem,
    BatchRenameReport, BatchRenameRules, CaseMode, ExtensionMode, NumberingMode, PreviewStatus,
};
use crate::BatchRenameRow;

use super::{defer, post, Controller, UndoEntry};

impl Controller {
    pub(super) fn open_batch_rename(&mut self) {
        if self.dialog.is_some()
            || self.ui().get_inspector_expanded()
            || self.ui().get_settings_open()
            || self.path_prompt.open
            || self.command_palette.open
            || self.batch_rename.open
            || self.storage_analyzer.open
        {
            return;
        }
        let selected = self.tab().selected_entries();
        if selected.is_empty() {
            return;
        }
        let items: Vec<BatchRenameItem> = selected
            .into_iter()
            .filter_map(|entry| {
                let parent = entry.path.parent()?.to_path_buf();
                let old_name = entry
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.name.clone());
                Some(BatchRenameItem {
                    source: entry.path.clone(),
                    parent,
                    old_name,
                    is_dir: entry.is_dir,
                })
            })
            .collect();
        if items.is_empty() {
            return;
        }

        self.inline_rename_cancelled();
        let gen = self.batch_rename.open(items);
        let parents = self.batch_rename.unique_parents();
        self.sync_batch_rename_rules_to_ui();
        self.sync_batch_rename();
        self.ui().set_batch_rename_open(true);

        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_batch_rename();
            }
        });

        self.spawn_bg(move || {
            let existing = collect_existing_names(&parents);
            post(move |c| {
                if !c.batch_rename.open || c.batch_rename.generation != gen {
                    return;
                }
                c.batch_rename.existing_names = existing;
                c.sync_batch_rename();
            });
        });
    }

    pub(super) fn close_batch_rename(&mut self) {
        if !self.batch_rename.open || self.batch_rename.busy {
            return;
        }
        self.batch_rename.close();
        let ui = self.ui();
        ui.set_batch_rename_open(false);
        ui.set_batch_rename_busy(false);
        ui.set_batch_rename_done(false);
        ui.set_batch_rename_rows(ModelRc::new(VecModel::from(Vec::<BatchRenameRow>::new())));
        ui.invoke_focus_main();
    }

    pub(super) fn batch_rename_update(&mut self, update: impl FnOnce(&mut BatchRenameRules)) {
        if !self.batch_rename.open || self.batch_rename.busy {
            return;
        }
        update(&mut self.batch_rename.rules);
        self.batch_rename.last_report = None;
        self.sync_batch_rename();
    }

    pub(super) fn batch_rename_reset(&mut self) {
        if !self.batch_rename.open || self.batch_rename.busy {
            return;
        }
        self.batch_rename.rules = BatchRenameRules::default();
        self.batch_rename.last_report = None;
        self.sync_batch_rename_rules_to_ui();
        self.sync_batch_rename();
    }

    pub(super) fn batch_rename_apply(&mut self) {
        if !self.batch_rename.open || self.batch_rename.busy || self.batch_rename.last_report.is_some()
        {
            return;
        }
        let preview = build_preview(
            &self.batch_rename.items,
            &self.batch_rename.rules,
            &self.batch_rename.existing_names,
        );
        if preview.changed_count == 0 || preview.error_count > 0 {
            self.sync_batch_rename();
            return;
        }
        let pairs: Vec<(PathBuf, PathBuf)> = preview
            .rows
            .iter()
            .filter(|r| matches!(r.status, PreviewStatus::Ready))
            .map(|r| (r.source.clone(), r.parent.join(&r.new_name)))
            .collect();
        let skipped = preview.unchanged_count;
        let gen = self.batch_rename.generation;
        self.batch_rename.busy = true;
        self.ui().set_batch_rename_busy(true);
        self.sync_status();

        self.spawn_bg(move || {
            let report = execute_rename_pairs(&pairs, skipped);
            post(move |c| c.batch_rename_finished(gen, report));
        });
    }

    fn batch_rename_finished(&mut self, gen: u64, report: BatchRenameReport) {
        let mut affected: Vec<PathBuf> = Vec::new();
        let mut select_paths: HashSet<PathBuf> = HashSet::new();
        for (from, to) in &report.succeeded {
            if let Some(parent) = from.parent() {
                if !affected.iter().any(|p| p == parent) {
                    affected.push(parent.to_path_buf());
                }
            }
            select_paths.insert(to.clone());
        }

        if !report.succeeded.is_empty() {
            self.push_undo(UndoEntry::BatchRename {
                pairs: report.succeeded.clone(),
            });
            for group in &mut self.tabs {
                for tab in group.panes_mut() {
                    if let Some(dir) = tab.location.folder() {
                        if affected.iter().any(|a| a == dir) {
                            tab.pending_select_set = select_paths.clone();
                        }
                    }
                }
            }
            self.refresh_folders(&affected);
        }

        if self.batch_rename.open && self.batch_rename.generation == gen {
            self.batch_rename.busy = false;
            self.batch_rename.last_report = Some(report);
            self.sync_batch_rename();
        }
        self.sync_status();
    }

    fn sync_batch_rename_rules_to_ui(&self) {
        let ui = self.ui();
        let rules = &self.batch_rename.rules;
        ui.set_batch_rename_find(rules.find.clone().into());
        ui.set_batch_rename_replace(rules.replace.clone().into());
        ui.set_batch_rename_case_sensitive(rules.case_sensitive);
        ui.set_batch_rename_prefix(rules.prefix.clone().into());
        ui.set_batch_rename_suffix(rules.suffix.clone().into());
        ui.set_batch_rename_numbering_mode(rules.numbering.as_index());
        ui.set_batch_rename_number_start(rules.number_start.to_string().into());
        ui.set_batch_rename_number_step(rules.number_step.to_string().into());
        ui.set_batch_rename_number_pad(rules.number_pad.to_string().into());
        ui.set_batch_rename_number_sep(rules.number_separator.clone().into());
        ui.set_batch_rename_case_mode(rules.case_mode.as_index());
        ui.set_batch_rename_extension_mode(rules.extension_mode.as_index());
        ui.set_batch_rename_extension_replace(rules.extension_replace.clone().into());
    }

    pub(super) fn sync_batch_rename(&self) {
        let ui = self.ui();
        let preview = build_preview(
            &self.batch_rename.items,
            &self.batch_rename.rules,
            &self.batch_rename.existing_names,
        );
        ui.set_batch_rename_busy(self.batch_rename.busy);
        ui.set_batch_rename_item_count(self.batch_rename.items.len() as i32);
        ui.set_batch_rename_error_count(preview.error_count as i32);

        if let Some(report) = &self.batch_rename.last_report {
            let succeeded_set: HashSet<PathBuf> =
                report.succeeded.iter().map(|(from, _)| from.clone()).collect();
            let failed_map: HashMap<(&str, &str), &str> = report
                .failed
                .iter()
                .map(|f| ((f.old_name.as_str(), f.new_name.as_str()), f.error.as_str()))
                .collect();

            let rows: Vec<BatchRenameRow> = preview
                .rows
                .iter()
                .map(|row| {
                    let (status_kind, status_text) = if succeeded_set.contains(&row.source) {
                        (3, "Renamed".to_string())
                    } else if let Some(err) =
                        failed_map.get(&(row.old_name.as_str(), row.new_name.as_str()))
                    {
                        (4, format!("Failed: {err}"))
                    } else {
                        (0, "Skipped".to_string())
                    };
                    BatchRenameRow {
                        old_stem: row.old_stem.clone().into(),
                        old_ext: row.old_ext.clone().into(),
                        new_stem: row.new_stem.clone().into(),
                        new_ext: row.new_ext.clone().into(),
                        is_dir: row.is_dir,
                        status_kind,
                        status_text: status_text.into(),
                    }
                })
                .collect();

            let summary = format!(
                "Renamed {}, skipped {}, failed {}",
                report.succeeded.len(),
                report.skipped,
                report.failed.len()
            );
            ui.set_batch_rename_done(true);
            ui.set_batch_rename_can_apply(false);
            ui.set_batch_rename_result_text(summary.clone().into());
            ui.set_batch_rename_result_has_errors(!report.failed.is_empty());
            ui.set_batch_rename_summary(summary.into());
            ui.set_batch_rename_rows(ModelRc::new(VecModel::from(rows)));
            return;
        }

        let rows: Vec<BatchRenameRow> = preview
            .rows
            .iter()
            .map(|row| {
                let (status_kind, status_text) = match &row.status {
                    PreviewStatus::Unchanged => (0, "Unchanged".to_string()),
                    PreviewStatus::Ready => (1, "Ready".to_string()),
                    PreviewStatus::Invalid(msg) => (2, msg.clone()),
                    PreviewStatus::Conflict(msg) => (2, msg.clone()),
                };
                BatchRenameRow {
                    old_stem: row.old_stem.clone().into(),
                    old_ext: row.old_ext.clone().into(),
                    new_stem: row.new_stem.clone().into(),
                    new_ext: row.new_ext.clone().into(),
                    is_dir: row.is_dir,
                    status_kind,
                    status_text: status_text.into(),
                }
            })
            .collect();

        let summary = if preview.error_count > 0 {
            format!(
                "{} to rename, {} unchanged, {} {}",
                preview.changed_count,
                preview.unchanged_count,
                preview.error_count,
                if preview.error_count == 1 {
                    "issue"
                } else {
                    "issues"
                }
            )
        } else {
            format!(
                "{} to rename, {} unchanged",
                preview.changed_count, preview.unchanged_count
            )
        };
        ui.set_batch_rename_done(false);
        ui.set_batch_rename_result_text("".into());
        ui.set_batch_rename_result_has_errors(false);
        ui.set_batch_rename_can_apply(preview.changed_count > 0 && preview.error_count == 0);
        ui.set_batch_rename_summary(summary.into());
        ui.set_batch_rename_rows(ModelRc::new(VecModel::from(rows)));
    }

    pub(super) fn set_batch_rename_numbering(&mut self, mode: i32) {
        self.batch_rename_update(|r| r.numbering = NumberingMode::from_index(mode));
    }

    pub(super) fn set_batch_rename_case(&mut self, mode: i32) {
        self.batch_rename_update(|r| r.case_mode = CaseMode::from_index(mode));
    }

    pub(super) fn set_batch_rename_extension_mode(&mut self, mode: i32) {
        self.batch_rename_update(|r| r.extension_mode = ExtensionMode::from_index(mode));
    }
}
