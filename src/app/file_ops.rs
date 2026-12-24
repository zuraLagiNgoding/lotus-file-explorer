//! File operations: clipboard (`CF_HDROP`), drag-and-drop destination hit-testing,
//! `IFileOperation` copy/move/delete runner, new folder/file creation, safe rename,
//! and confirmation/input dialogs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use crate::format::{stem_len, unique_name, validate_file_name};
use crate::location::Location;
use crate::win::drag_drop::{DragEffect, DropModifiers};
use crate::win::shell::{self, FileOp, FileOpOutcome};
use crate::win::{self, ComGuard};

use super::sync::count_label;
use super::{defer, post, Clipboard, Controller, PendingDialog, UndoEntry};

const MAX_UNDO_STACK: usize = 50;

impl Controller {
    pub(super) fn current_folder(&self) -> Option<PathBuf> {
        self.tab().location.folder().map(Path::to_path_buf)
    }

    pub(super) fn set_clipboard(&mut self, cut: bool) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        if let Err(err) = win::clipboard::set_files(self.owner, &paths, cut) {
            eprintln!("lotus: {err}");
        }
        self.opts.cut = if cut {
            paths.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        self.clipboard = Some(Clipboard { paths, cut });
        for group in &self.tabs {
            for tab in group.panes() {
                tab.refresh_all_rows(&self.opts);
            }
        }
        self.sync_selection();
    }

    pub(super) fn paste(&mut self) {
        let Some(dest) = self.current_folder() else {
            return;
        };
        let clip = win::clipboard::get_files(self.owner)
            .map(|c| Clipboard {
                paths: c.paths,
                cut: c.cut,
            })
            .or_else(|| self.clipboard.clone());
        let Some(clip) = clip else {
            return;
        };
        if clip.cut
            && clip
                .paths
                .iter()
                .all(|p| p.parent() == Some(dest.as_path()))
        {
            return; // Moving into the same folder is a no-op.
        }
        let mut affected: Vec<PathBuf> = vec![dest.clone()];
        let op = if clip.cut {
            affected.extend(
                clip.paths
                    .iter()
                    .filter_map(|p| p.parent().map(Path::to_path_buf)),
            );
            win::clipboard::clear(self.owner);
            self.clipboard = None;
            self.opts.cut.clear();
            for group in &self.tabs {
                for tab in group.panes() {
                    tab.refresh_all_rows(&self.opts);
                }
            }
            FileOp::Move {
                sources: clip.paths,
                dest,
            }
        } else {
            FileOp::Copy {
                sources: clip.paths,
                dest,
            }
        };
        let label = match &op {
            FileOp::Move { sources, .. } => format!("Moving {}", count_label(sources.len())),
            FileOp::Copy { sources, .. } => format!("Copying {}", count_label(sources.len())),
            FileOp::Delete { .. } => unreachable!(),
        };
        self.run_file_op(op, label, affected);
    }

    /// Handles files dropped onto the Lotus window via `WM_DROPFILES`.
    /// Uses the drop client pixel coordinates `pt` to hit-test whether the
    /// user dropped onto a specific subfolder row/tile, sidebar item, or
    /// Home/Drive card; otherwise falls back to the current folder.
    ///
    /// Copy vs. move follows Explorer: Shift moves, Ctrl copies, otherwise
    /// items on the same drive are moved and items from other drives copied.
    pub(super) fn files_dropped(
        &mut self,
        paths: Vec<PathBuf>,
        pt: (i32, i32),
        modifiers: DropModifiers,
    ) {
        let Some(dest) = self.resolve_drop_destination(pt) else {
            return;
        };
        let plan = plan_drop(&paths, &dest, modifiers);
        let mut affected = vec![dest.clone()];
        if let Some(current) = self.current_folder() {
            if current != dest {
                affected.push(current);
            }
        }
        if !plan.moves.is_empty() {
            let mut move_affected = affected.clone();
            move_affected.extend(
                plan.moves
                    .iter()
                    .filter_map(|p| p.parent().map(Path::to_path_buf)),
            );
            let label = format!("Moving {}", count_label(plan.moves.len()));
            self.run_file_op(
                FileOp::Move {
                    sources: plan.moves,
                    dest: dest.clone(),
                },
                label,
                move_affected,
            );
        }
        if !plan.copies.is_empty() {
            let label = format!("Copying {}", count_label(plan.copies.len()));
            self.run_file_op(
                FileOp::Copy {
                    sources: plan.copies,
                    dest,
                },
                label,
                affected,
            );
        }
    }

    /// Live OLE drag-over hit-testing: updates `drop-target-row` / `drop-target-pane` /
    /// `drop-target-path` for hover feedback and returns the allowed drop effect.
    pub(super) fn drag_over(
        &mut self,
        paths: &[PathBuf],
        pt: (i32, i32),
        modifiers: DropModifiers,
    ) -> DragEffect {
        let ui = self.ui();
        let (dest, highlight_pane, highlight_row, highlight_path) =
            self.hit_test_drop_target(pt, paths, modifiers);
        ui.set_drop_target_pane(highlight_pane);
        ui.set_drop_target_row(highlight_row);
        ui.set_drop_target_path(highlight_path.into());

        let Some(dest) = dest else {
            return DragEffect::None;
        };
        if paths.is_empty() {
            return DragEffect::Copy;
        }
        let plan = plan_drop(paths, &dest, modifiers);
        if !plan.moves.is_empty() {
            DragEffect::Move
        } else if !plan.copies.is_empty() {
            DragEffect::Copy
        } else {
            DragEffect::None
        }
    }

    pub(super) fn drag_leave(&mut self) {
        let ui = self.ui();
        ui.set_drop_target_pane(-1);
        ui.set_drop_target_row(-1);
        ui.set_drop_target_path("".into());
    }

    fn hit_test_drop_target(
        &self,
        pt: (i32, i32),
        paths: &[PathBuf],
        modifiers: DropModifiers,
    ) -> (Option<PathBuf>, i32, i32, String) {
        let ui = self.ui();
        let scale = ui.window().scale_factor().max(0.1);
        let lx = pt.0 as f32 / scale;
        let ly = pt.1 as f32 / scale;

        let valid_for = |dest: &Path| {
            paths.is_empty() || {
                let plan = plan_drop(paths, dest, modifiers);
                !plan.moves.is_empty() || !plan.copies.is_empty()
            }
        };

        // 1. Sidebar item or Home / This PC card under the cursor.
        let hit_path = ui.invoke_drop_hit_path(lx, ly);
        if !hit_path.is_empty() {
            if let Location::Folder(folder) = Location::from_key(&hit_path) {
                if folder.is_dir() && valid_for(&folder) {
                    return (Some(folder), -1, -1, hit_path.into());
                }
            }
        }

        // 2. Folder row or tile in the hovered pane.
        let hit_pane = ui.invoke_drop_hit_pane(lx, ly).max(0);
        let hit_row = ui.invoke_drop_hit_row(hit_pane, lx, ly);
        if hit_row >= 0 {
            if let Some(tab) = self.tabs[self.active].pane(hit_pane as usize) {
                if let Some(entry) = tab.entry_at_row(hit_row as usize) {
                    if entry.is_dir && valid_for(&entry.path) {
                        return (Some(entry.path.clone()), hit_pane, hit_row, String::new());
                    }
                    if entry.ext == "lnk" {
                        let _com = ComGuard::new();
                        if let Some(target_dir) = shell::resolve_folder_shortcut(&entry.path) {
                            if valid_for(&target_dir) {
                                return (Some(target_dir), hit_pane, hit_row, String::new());
                            }
                        }
                    }
                }
            }
        }

        // 3. Fallback: hovered pane's folder directory (no specific item highlighted).
        let fallback = self.tabs[self.active]
            .pane(hit_pane as usize)
            .and_then(|t| t.location.folder().map(Path::to_path_buf))
            .or_else(|| self.current_folder());
        (fallback, -1, -1, String::new())
    }

    /// Hit-tests `pt` (in physical client pixels) against the sidebar, Home/This PC
    /// cards, and Details/Grid folder rows.
    fn resolve_drop_destination(&self, pt: (i32, i32)) -> Option<PathBuf> {
        self.hit_test_drop_target(pt, &[], DropModifiers::default())
            .0
    }

    pub(super) fn on_system_clipboard_change(&mut self) {
        if !self.opts.cut.is_empty() {
            let still_cut = win::clipboard::get_files(self.owner)
                .is_some_and(|c| c.cut && c.paths.iter().all(|p| self.opts.cut.contains(p)));
            if !still_cut {
                self.opts.cut.clear();
                for group in &self.tabs {
                    for tab in group.panes() {
                        tab.refresh_all_rows(&self.opts);
                    }
                }
            }
        }
        // Only the Paste state depends on the clipboard; a full selection sync
        // would re-run the preview inspection on every clipboard change.
        self.ui()
            .set_can_paste(win::clipboard::has_files() || self.clipboard.is_some());
    }

    /// Runs a Shell file operation in the background and refreshes the
    /// affected folders when it finishes.
    pub(super) fn run_file_op(&mut self, op: FileOp, label: String, affected: Vec<PathBuf>) {
        self.run_file_op_inner(op, label, affected, true);
    }

    fn run_file_op_inner(
        &mut self,
        op: FileOp,
        label: String,
        affected: Vec<PathBuf>,
        record_undo: bool,
    ) {
        let undo_entry = if record_undo {
            match &op {
                FileOp::Move { sources, dest } => {
                    let groups = build_undo_move_groups(sources, dest);
                    (!groups.is_empty()).then_some(UndoEntry::Move { groups })
                }
                _ => None,
            }
        } else {
            None
        };
        self.busy_ops.push(label.clone());
        self.sync_status();
        let owner = self.owner;
        self.spawn_bg(move || {
            let result = shell::run_file_operation(owner, &op);
            post(move |c| {
                if let Some(pos) = c.busy_ops.iter().position(|l| *l == label) {
                    c.busy_ops.remove(pos);
                }
                match result {
                    Ok(FileOpOutcome::Completed) => {
                        if let Some(entry) = undo_entry {
                            c.push_undo(entry);
                        }
                    }
                    Ok(FileOpOutcome::Aborted) => {}
                    Err(message) => {
                        c.show_message("The operation could not be completed", &message)
                    }
                }
                c.refresh_folders(&affected);
                // Changes seen by watchers during the operation were deferred.
                if c.busy_ops.is_empty() {
                    for g in 0..c.tabs.len() {
                        let pane_count = c.tabs[g].pane_count();
                        for p in 0..pane_count {
                            if c.tabs[g]
                                .pane(p)
                                .is_some_and(|t| t.dirty && !t.loading)
                            {
                                c.load_pane(g, p, true);
                            }
                        }
                    }
                }
                c.sync_status();
            });
        });
    }

    pub(super) fn refresh_folders(&mut self, folders: &[PathBuf]) {
        for g in 0..self.tabs.len() {
            let pane_count = self.tabs[g].pane_count();
            for p in 0..pane_count {
                let matches = self.tabs[g]
                    .pane(p)
                    .and_then(|t| t.location.folder())
                    .is_some_and(|path| folders.iter().any(|f| f == path));
                if matches {
                    self.load_pane(g, p, true);
                }
            }
        }
        if self.tab().location.folder().is_none() {
            self.load_places();
        }
    }

    pub(super) fn prompt_new(&mut self, folder: bool) {
        let Some(dir) = self.current_folder() else {
            return;
        };
        let (stem, ext) = if folder {
            ("New folder", "")
        } else {
            ("New Text Document", "txt")
        };
        let name = unique_name(stem, ext, |candidate| dir.join(candidate).exists());
        let select_end = stem_len(&name, folder);
        let (title, pending) = if folder {
            ("New folder", PendingDialog::NewFolder(dir))
        } else {
            ("New text document", PendingDialog::NewFile(dir))
        };
        self.open_dialog(1, title, "", "Create", false, &name, select_end, pending);
    }

    pub(super) fn prompt_rename(&mut self) {
        let Some((row, path, is_dir, entry_name)) = self.tab().first_selected_rename_target()
        else {
            return;
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(entry_name);
        let select_end = stem_len(&name, is_dir);

        self.rename_target = Some(path);
        let ui = self.ui();
        ui.set_rename_text(name.into());
        ui.set_rename_row(row as i32);
        ui.invoke_ensure_visible(row as i32);

        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_inline_rename(select_end as i32);
            }
        });
    }

    pub fn inline_rename_committed(&mut self, new_name: &str) {
        self.ui().set_rename_row(-1);
        let Some(from) = self.rename_target.take() else {
            return;
        };
        let input = new_name.trim().to_string();
        let old_name = from
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if input.is_empty() || input == old_name {
            return;
        }
        if let Err(error) = validate_file_name(&input) {
            self.show_message("Invalid name", &error);
            return;
        }
        self.rename_item(from, input);
    }

    pub fn inline_rename_cancelled(&mut self) {
        self.rename_target = None;
        self.ui().set_rename_row(-1);
    }

    pub(super) fn confirm_delete(&mut self, permanent: bool) {
        let entries = self.tab().selected_entries();
        if entries.is_empty() {
            return;
        }
        let what = match entries.as_slice() {
            [single] => format!("\"{}\"", single.name),
            many => count_label(many.len()),
        };
        let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
        let (title, message, ok) = if permanent {
            (
                "Permanently delete?",
                format!("{what} will be permanently deleted. This can't be undone."),
                "Delete permanently",
            )
        } else {
            (
                "Move to Recycle Bin?",
                format!("{what} will be moved to the Recycle Bin."),
                "Delete",
            )
        };
        self.open_dialog(
            2,
            title,
            &message,
            ok,
            true,
            "",
            0,
            PendingDialog::Delete { paths, permanent },
        );
    }

    fn create_item(&mut self, dir: PathBuf, name: String, folder: bool) {
        self.spawn_bg(move || {
            let target = dir.join(&name);
            let result = if folder {
                std::fs::create_dir(&target)
            } else {
                // create_new never overwrites an existing file.
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .map(|_| ())
            };
            post(move |c| match result {
                Ok(()) => {
                    c.select_after_refresh(&dir, target);
                    c.refresh_folders(&[dir]);
                }
                Err(err) => c.show_message("Couldn't create the item", &io_message(&err, &name)),
            });
        });
    }

    pub(super) fn push_undo(&mut self, entry: UndoEntry) {
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_UNDO_STACK {
            self.undo_stack.remove(0);
        }
    }

    pub(super) fn undo(&mut self) {
        if self.dialog.is_some()
            || self.rename_target.is_some()
            || self.batch_rename.open
            || !self.busy_ops.is_empty()
        {
            return;
        }
        let Some(entry) = self.undo_stack.pop() else {
            return;
        };
        match entry {
            UndoEntry::Rename { from, to } => {
                let Some(dir) = from.parent().map(Path::to_path_buf) else {
                    return;
                };
                let target_name = from
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.spawn_bg(move || {
                    let result = shell::rename_no_replace(&to, &from);
                    post(move |c| match result {
                        Ok(()) => {
                            c.select_after_refresh(&dir, from);
                            c.refresh_folders(&[dir]);
                        }
                        Err(err) => {
                            c.show_message("Couldn't undo rename", &io_message(&err, &target_name))
                        }
                    });
                });
            }
            UndoEntry::BatchRename { pairs } => {
                let reverse_pairs: Vec<(PathBuf, PathBuf)> = pairs
                    .into_iter()
                    .rev()
                    .map(|(from, to)| (to, from))
                    .collect();
                let label = format!("Undoing rename of {}", count_label(reverse_pairs.len()));
                self.busy_ops.push(label.clone());
                self.sync_status();
                self.spawn_bg(move || {
                    let report = crate::batch_rename::execute_rename_pairs(&reverse_pairs, 0);
                    post(move |c| {
                        if let Some(pos) = c.busy_ops.iter().position(|l| *l == label) {
                            c.busy_ops.remove(pos);
                        }
                        let mut affected: Vec<PathBuf> = Vec::new();
                        let mut select_paths: HashSet<PathBuf> = HashSet::new();
                        for (_, to) in &report.succeeded {
                            if let Some(parent) = to.parent() {
                                if !affected.iter().any(|a| a == parent) {
                                    affected.push(parent.to_path_buf());
                                }
                            }
                            select_paths.insert(to.clone());
                        }
                        if !affected.is_empty() {
                            for group in &mut c.tabs {
                                for tab in group.panes_mut() {
                                    if let Some(dir) = tab.location.folder() {
                                        if affected.iter().any(|a| a == dir) {
                                            tab.pending_select_set = select_paths.clone();
                                        }
                                    }
                                }
                            }
                            c.refresh_folders(&affected);
                        }
                        if !report.failed.is_empty() {
                            let details = report
                                .failed
                                .iter()
                                .take(5)
                                .map(|f| format!("{} -> {}: {}", f.old_name, f.new_name, f.error))
                                .collect::<Vec<_>>()
                                .join("\n");
                            c.show_message(
                                "Couldn't undo some renames",
                                &format!(
                                    "Restored {}, failed {}.\n{details}",
                                    report.succeeded.len(),
                                    report.failed.len()
                                ),
                            );
                        }
                        c.sync_status();
                    });
                });
            }
            UndoEntry::Move { groups } => {
                for (orig_dir, moved_paths) in groups {
                    let mut affected = vec![orig_dir.clone()];
                    for p in &moved_paths {
                        if let Some(parent) = p.parent() {
                            if !affected.iter().any(|a| a == parent) {
                                affected.push(parent.to_path_buf());
                            }
                        }
                    }
                    let count = moved_paths.len();
                    self.run_file_op_inner(
                        FileOp::Move {
                            sources: moved_paths,
                            dest: orig_dir,
                        },
                        format!("Undoing move of {}", count_label(count)),
                        affected,
                        false,
                    );
                }
            }
        }
    }

    fn rename_item(&mut self, from: PathBuf, new_name: String) {
        let Some(dir) = from.parent().map(Path::to_path_buf) else {
            return;
        };
        let to = dir.join(&new_name);
        if to == from {
            return;
        }
        self.spawn_bg(move || {
            let result = shell::rename_no_replace(&from, &to);
            post(move |c| match result {
                Ok(()) => {
                    c.push_undo(UndoEntry::Rename {
                        from,
                        to: to.clone(),
                    });
                    c.select_after_refresh(&dir, to);
                    c.refresh_folders(&[dir]);
                }
                Err(err) => {
                    c.show_message("Couldn't rename the item", &io_message(&err, &new_name))
                }
            });
        });
    }

    fn select_after_refresh(&mut self, dir: &Path, target: PathBuf) {
        for group in &mut self.tabs {
            for tab in group.panes_mut() {
                if tab.location.folder() == Some(dir) {
                    tab.clear_entry_selections();
                    tab.pending_select = Some(target.clone());
                }
            }
        }
    }

    // =====================================================================
    // Dialogs
    // =====================================================================

    #[allow(clippy::too_many_arguments)]
    fn open_dialog(
        &mut self,
        kind: i32,
        title: &str,
        message: &str,
        ok_text: &str,
        danger: bool,
        input: &str,
        select_end: usize,
        pending: PendingDialog,
    ) {
        self.dialog = Some(pending);
        let ui = self.ui();
        ui.set_dialog_title(title.into());
        ui.set_dialog_message(message.into());
        ui.set_dialog_ok_text(ok_text.into());
        ui.set_dialog_danger(danger);
        ui.set_dialog_input(input.into());
        ui.set_dialog_kind(kind);
        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_dialog(select_end as i32);
            }
        });
    }

    pub(super) fn show_message(&mut self, title: &str, message: &str) {
        self.open_dialog(
            3,
            title,
            message,
            "OK",
            false,
            "",
            0,
            PendingDialog::Message,
        );
    }

    fn close_dialog(&mut self) {
        self.dialog = None;
        let ui = self.ui();
        ui.set_dialog_kind(0);
        ui.invoke_focus_main();
    }

    pub fn dialog_accepted(&mut self) {
        let input = self.ui().get_dialog_input().trim().to_string();
        let asks_for_name = matches!(
            self.dialog,
            Some(PendingDialog::NewFolder(_) | PendingDialog::NewFile(_))
        );
        if asks_for_name {
            if let Err(error) = validate_file_name(&input) {
                // Keep the dialog open and show what is wrong.
                self.ui().set_dialog_message(error.into());
                return;
            }
        }
        let Some(pending) = self.dialog.take() else {
            return self.close_dialog();
        };
        match pending {
            PendingDialog::NewFolder(dir) => {
                self.close_dialog();
                self.create_item(dir, input, true);
            }
            PendingDialog::NewFile(dir) => {
                self.close_dialog();
                self.create_item(dir, input, false);
            }
            PendingDialog::Delete { paths, permanent } => {
                self.close_dialog();
                let affected: Vec<PathBuf> = paths
                    .iter()
                    .filter_map(|p| p.parent().map(Path::to_path_buf))
                    .collect();
                let label = format!("Deleting {}", count_label(paths.len()));
                self.run_file_op(
                    FileOp::Delete {
                        paths,
                        recycle: !permanent,
                    },
                    label,
                    affected,
                );
            }
            PendingDialog::Message => self.close_dialog(),
        }
    }

    pub fn dialog_cancelled(&mut self) {
        self.close_dialog();
    }
}

/// Which dropped items to move and which to copy into `dest`.
#[derive(Debug, Default, PartialEq, Eq)]
struct DropPlan {
    moves: Vec<PathBuf>,
    copies: Vec<PathBuf>,
}

fn drive_of(path: &Path) -> Option<String> {
    match path.components().next()? {
        std::path::Component::Prefix(p) => Some(p.as_os_str().to_string_lossy().to_uppercase()),
        _ => None,
    }
}

fn build_undo_move_groups(sources: &[PathBuf], dest: &Path) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for src in sources {
        let (Some(orig_dir), Some(name)) = (src.parent(), src.file_name()) else {
            continue;
        };
        if orig_dir == dest {
            continue;
        }
        let moved_path = dest.join(name);
        if let Some((_, list)) = groups.iter_mut().find(|(dir, _)| dir.as_path() == orig_dir) {
            list.push(moved_path);
        } else {
            groups.push((orig_dir.to_path_buf(), vec![moved_path]));
        }
    }
    groups
}

fn plan_drop(paths: &[PathBuf], dest: &Path, modifiers: DropModifiers) -> DropPlan {
    let mut plan = DropPlan::default();
    for path in paths {
        // A folder can't be dropped onto itself or into its own subtree.
        if dest.starts_with(path) {
            continue;
        }
        let same_folder = path.parent() == Some(dest);
        let same_drive = drive_of(path).is_some() && drive_of(path) == drive_of(dest);
        let copy = if modifiers.ctrl {
            true
        } else if modifiers.shift {
            false
        } else {
            !same_drive
        };
        if copy {
            // Ctrl+drop into the same folder duplicates ("- Copy"), like Explorer.
            if !same_folder || modifiers.ctrl {
                plan.copies.push(path.clone());
            }
        } else if !same_folder {
            plan.moves.push(path.clone());
        }
    }
    plan
}

fn io_message(err: &std::io::Error, name: &str) -> String {
    match err.raw_os_error() {
        Some(80) | Some(183) => {
            format!("There is already an item named \"{name}\" in this location.")
        }
        Some(5) => "You don't have permission to make changes in this location.".into(),
        Some(32) => "The item is open in another program. Close it and try again.".into(),
        Some(2) | Some(3) => "The item no longer exists. It may have been moved or deleted.".into(),
        _ => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn drop_plan_follows_explorer_rules() {
        let none = DropModifiers::default();
        let ctrl = DropModifiers {
            ctrl: true,
            shift: false,
        };
        let shift = DropModifiers {
            ctrl: false,
            shift: true,
        };

        // Same drive: move. Other drive: copy.
        let plan = plan_drop(&[p(r"C:\a\x.txt"), p(r"D:\y.txt")], &p(r"C:\b"), none);
        assert_eq!(plan.moves, vec![p(r"C:\a\x.txt")]);
        assert_eq!(plan.copies, vec![p(r"D:\y.txt")]);

        // Ctrl forces copy, Shift forces move.
        assert_eq!(
            plan_drop(&[p(r"C:\a\x.txt")], &p(r"C:\b"), ctrl)
                .copies
                .len(),
            1
        );
        assert_eq!(
            plan_drop(&[p(r"D:\y.txt")], &p(r"C:\b"), shift).moves.len(),
            1
        );

        // Dropping back into the source folder does nothing (no "- Copy")...
        assert_eq!(
            plan_drop(&[p(r"C:\a\x.txt")], &p(r"C:\a"), none),
            DropPlan::default()
        );
        // ...unless Ctrl is held.
        assert_eq!(
            plan_drop(&[p(r"C:\a\x.txt")], &p(r"C:\a"), ctrl)
                .copies
                .len(),
            1
        );

        // A folder can't be dropped onto itself or into its subfolders.
        assert_eq!(
            plan_drop(&[p(r"C:\a")], &p(r"C:\a\sub"), none),
            DropPlan::default()
        );
        assert_eq!(
            plan_drop(&[p(r"C:\a")], &p(r"C:\a"), ctrl),
            DropPlan::default()
        );
    }

    #[test]
    fn undo_move_groups_by_parent() {
        let groups = build_undo_move_groups(
            &[
                p(r"C:\a\one.txt"),
                p(r"C:\b\two.txt"),
                p(r"C:\a\three.txt"),
                p(r"C:\dest\same.txt"),
            ],
            Path::new(r"C:\dest"),
        );
        assert_eq!(
            groups,
            vec![
                (
                    p(r"C:\a"),
                    vec![p(r"C:\dest\one.txt"), p(r"C:\dest\three.txt")]
                ),
                (p(r"C:\b"), vec![p(r"C:\dest\two.txt")]),
            ]
        );
    }
}
