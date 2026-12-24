//! Controller glue for the Path Prompt: lifecycle, async completion scans,
//! target verification, navigation, and Rust -> Slint state sync.

use std::path::PathBuf;
use std::time::Duration;

use slint::{ModelRc, SharedString, VecModel};

use crate::location::Location;
use crate::path_prompt::{
    drive_exists, history_candidates, parse_completion_request, parse_submit_action,
    scan_matching_dirs, verify_target_path, CandidateKind, CompletionRequest, MatchMode,
    PromptAction, PromptStatus, ScanOutcome, VerifiedTarget, MAX_UI_CANDIDATES,
};

use super::{defer, post, with, Controller};

const AUTO_COMPLETE_DEBOUNCE_MS: u64 = 120;

impl Controller {
    pub(super) fn open_path_prompt(&mut self) {
        if self.dialog.is_some()
            || self.ui().get_inspector_expanded()
            || self.command_palette.open
            || self.ui().get_settings_open()
            || self.batch_rename.open
            || self.storage_analyzer.open
        {
            return;
        }
        if self.path_prompt.open {
            self.close_path_prompt();
            return;
        }
        self.path_prompt_debounce.stop();
        self.inline_rename_cancelled();
        self.path_prompt.open();
        let history = history_candidates(&self.config.prompt_history);
        if !history.is_empty() {
            let total = history.len();
            self.path_prompt
                .apply_suggestions(String::new(), history, total);
        }
        let base_hint = match self.tab().location.folder() {
            Some(dir) => format!("From: {}", dir.display()),
            None => "Enter a full path (e.g. C:/)".to_string(),
        };
        let ui = self.ui();
        ui.set_path_prompt_base_hint(base_hint.into());
        self.sync_path_prompt(false);
        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_path_prompt(0);
            }
        });
    }

    pub(super) fn close_path_prompt(&mut self) {
        self.path_prompt_debounce.stop();
        self.path_prompt.close();
        self.sync_path_prompt(false);
        self.ui().invoke_focus_main();
    }

    pub(super) fn path_prompt_edited(&mut self, text: &str) {
        if !self.path_prompt.open {
            return;
        }
        self.path_prompt.set_user_input(text.to_string());
        let ui = self.ui();
        ui.set_path_prompt_candidates(ModelRc::new(VecModel::from(Vec::<SharedString>::new())));
        ui.set_path_prompt_candidate_kinds(ModelRc::new(VecModel::from(Vec::<i32>::new())));
        ui.set_path_prompt_selected(-1);
        ui.set_path_prompt_total_candidates(0);
        ui.set_path_prompt_no_matches(false);
        ui.set_path_prompt_error("".into());
        ui.set_path_prompt_ghost("".into());
        if self.path_prompt.input.is_empty() {
            self.show_path_prompt_history();
        } else {
            self.schedule_path_prompt_auto_complete();
        }
    }

    fn show_path_prompt_history(&mut self) {
        let candidates = history_candidates(&self.config.prompt_history);
        if candidates.is_empty() {
            self.clear_path_prompt_suggestions();
            return;
        }
        let total = candidates.len();
        self.path_prompt
            .apply_suggestions(String::new(), candidates, total);
        self.sync_path_prompt(false);
    }

    fn schedule_path_prompt_auto_complete(&mut self) {
        let gen = self.path_prompt.generation;
        self.path_prompt_debounce.stop();
        self.path_prompt_debounce.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(AUTO_COMPLETE_DEBOUNCE_MS),
            move || with(move |c| c.path_prompt_auto_complete(gen)),
        );
    }

    pub(super) fn path_prompt_ctrl_backspace(&mut self) {
        if !self.path_prompt.open {
            return;
        }
        self.path_prompt.apply_ctrl_backspace();
        self.sync_path_prompt(true);
        if self.path_prompt.input.is_empty() {
            self.show_path_prompt_history();
        } else {
            self.schedule_path_prompt_auto_complete();
        }
    }

    fn path_prompt_auto_complete(&mut self, gen: u64) {
        if !self.path_prompt.open || self.path_prompt.generation != gen {
            return;
        }
        if self.path_prompt.input.is_empty() {
            self.show_path_prompt_history();
            return;
        }
        let base_dir = self.tab().location.folder().map(|dir| dir.to_path_buf());
        let request = match parse_completion_request(&self.path_prompt.input, base_dir.as_deref()) {
            Ok(request) => request,
            Err(_) => {
                self.clear_path_prompt_suggestions();
                return;
            }
        };
        match request {
            CompletionRequest::DotSegment { .. } => self.clear_path_prompt_suggestions(),
            CompletionRequest::DriveRoot { letter } => self.spawn_auto_drive_scan(letter),
            CompletionRequest::Directory {
                search_dir,
                display_prefix,
                segment_prefix,
            } => self.spawn_auto_directory_scan(search_dir, display_prefix, segment_prefix),
        }
    }

    fn clear_path_prompt_suggestions(&mut self) {
        self.path_prompt.completion = None;
        self.path_prompt.status = PromptStatus::Idle;
        self.sync_path_prompt(false);
    }

    fn path_prompt_input_is_complete_dir(text: &str) -> bool {
        text.ends_with('/') || text.ends_with('\\')
    }

    /// After Tab completes a folder path, replace the old segment's candidates
    /// with the folders inside the completed directory.
    fn refresh_path_prompt_after_complete(&mut self) {
        if !self.path_prompt.open
            || !Self::path_prompt_input_is_complete_dir(&self.path_prompt.input)
        {
            return;
        }
        self.path_prompt_debounce.stop();
        self.path_prompt.completion = None;
        self.path_prompt.status = PromptStatus::Idle;
        self.sync_path_prompt(false);
        let gen = self.path_prompt.generation;
        self.path_prompt_auto_complete(gen);
    }

    fn spawn_auto_drive_scan(&mut self, letter: char) {
        let display_prefix = format!("{letter}:/");
        let root = PathBuf::from(format!("{letter}:\\"));
        let (gen, cancel) = self.path_prompt.begin_async();
        self.spawn_bg(move || {
            let outcome = if drive_exists(letter) {
                Some(scan_matching_dirs(
                    &root,
                    "",
                    MatchMode::Prefix,
                    cancel.flag(),
                ))
            } else {
                None
            };
            post(move |c| {
                if !c.path_prompt.open || c.path_prompt.generation != gen {
                    return;
                }
                match outcome {
                    Some(Ok(ScanOutcome::Matches {
                        candidates,
                        total_matches,
                    })) => {
                        c.path_prompt
                            .apply_suggestions(display_prefix, candidates, total_matches);
                        c.sync_path_prompt(false);
                    }
                    Some(Ok(ScanOutcome::Cancelled)) => {}
                    Some(Err(_)) | None => c.clear_path_prompt_suggestions(),
                }
            });
        });
    }

    fn spawn_auto_directory_scan(
        &mut self,
        search_dir: PathBuf,
        display_prefix: String,
        segment_prefix: String,
    ) {
        let (gen, cancel) = self.path_prompt.begin_async();
        self.spawn_bg(move || {
            let outcome = scan_matching_dirs(
                &search_dir,
                &segment_prefix,
                MatchMode::Fuzzy,
                cancel.flag(),
            );
            post(move |c| {
                if !c.path_prompt.open || c.path_prompt.generation != gen {
                    return;
                }
                match outcome {
                    Ok(ScanOutcome::Cancelled) => {}
                    Ok(ScanOutcome::Matches {
                        candidates,
                        total_matches,
                    }) => {
                        c.path_prompt
                            .apply_suggestions(display_prefix, candidates, total_matches);
                        c.sync_path_prompt(false);
                    }
                    Err(_) => c.clear_path_prompt_suggestions(),
                }
            });
        });
    }

    pub(super) fn path_prompt_move(&mut self, delta: i32) {
        if !self.path_prompt.open || delta == 0 || self.path_prompt.completion.is_none() {
            return;
        }
        self.path_prompt_debounce.stop();
        if self.path_prompt.cycle_completion(delta < 0).is_some() {
            self.sync_path_prompt(true);
        }
    }

    pub(super) fn path_prompt_tab(&mut self, shift: bool) {
        if !self.path_prompt.open {
            return;
        }
        self.path_prompt_debounce.stop();
        if self.path_prompt.completion.is_some() {
            let extend_to_prefix = !shift
                && self.path_prompt.completion.as_ref().is_some_and(|session| {
                    session.selected_index.is_none()
                        && session.candidates.len() > 1
                        && session.candidates[0].kind == CandidateKind::Folder
                });
            if extend_to_prefix {
                if let Some(text) = self.path_prompt.complete_longest_common_prefix() {
                    let complete_dir = Self::path_prompt_input_is_complete_dir(&text);
                    self.sync_path_prompt(true);
                    if complete_dir {
                        self.refresh_path_prompt_after_complete();
                    }
                    return;
                }
            }
            if let Some(text) = self.path_prompt.cycle_completion(shift) {
                let complete_dir = Self::path_prompt_input_is_complete_dir(&text);
                self.sync_path_prompt(true);
                if complete_dir {
                    self.refresh_path_prompt_after_complete();
                }
            }
            return;
        }
        match parse_completion_request(&self.path_prompt.input, self.tab().location.folder()) {
            Err(msg) => {
                self.path_prompt.completion = None;
                self.path_prompt.status = PromptStatus::Error(msg);
                self.sync_path_prompt(false);
            }
            Ok(CompletionRequest::DotSegment { completed }) => {
                let complete_dir = Self::path_prompt_input_is_complete_dir(&completed);
                self.path_prompt.set_user_input(completed);
                self.sync_path_prompt(true);
                if complete_dir {
                    self.refresh_path_prompt_after_complete();
                }
            }
            Ok(CompletionRequest::DriveRoot { letter }) => {
                let (gen, _cancel) = self.path_prompt.begin_async();
                self.spawn_bg(move || {
                    let exists = drive_exists(letter);
                    post(move |c| {
                        if !c.path_prompt.open || c.path_prompt.generation != gen {
                            return;
                        }
                        if exists {
                            let completed = format!("{letter}:/");
                            let complete_dir = Self::path_prompt_input_is_complete_dir(&completed);
                            c.path_prompt.set_user_input(completed);
                            c.sync_path_prompt(true);
                            if complete_dir {
                                c.refresh_path_prompt_after_complete();
                            }
                        } else {
                            c.path_prompt.completion = None;
                            c.path_prompt.status =
                                PromptStatus::Error(format!("Drive {letter}: does not exist."));
                            c.sync_path_prompt(false);
                        }
                    });
                });
            }
            Ok(CompletionRequest::Directory {
                search_dir,
                display_prefix,
                segment_prefix,
            }) => {
                let (gen, cancel) = self.path_prompt.begin_async();
                self.spawn_bg(move || {
                    let outcome = scan_matching_dirs(
                        &search_dir,
                        &segment_prefix,
                        MatchMode::Fuzzy,
                        cancel.flag(),
                    );
                    post(move |c| {
                        if !c.path_prompt.open || c.path_prompt.generation != gen {
                            return;
                        }
                        match outcome {
                            Ok(ScanOutcome::Cancelled) => {}
                            Ok(ScanOutcome::Matches {
                                candidates,
                                total_matches,
                            }) => {
                                let completed = c.path_prompt.apply_completion_results(
                                    display_prefix,
                                    candidates,
                                    total_matches,
                                );
                                let changed = completed.is_some();
                                let complete_dir = completed
                                    .as_deref()
                                    .is_some_and(Self::path_prompt_input_is_complete_dir);
                                c.sync_path_prompt(changed);
                                if complete_dir {
                                    c.refresh_path_prompt_after_complete();
                                }
                            }
                            Err(msg) => {
                                c.path_prompt.completion = None;
                                c.path_prompt.status = PromptStatus::Error(msg);
                                c.sync_path_prompt(false);
                            }
                        }
                    });
                });
            }
        }
    }

    pub(super) fn path_prompt_accept_ghost(&mut self) {
        if !self.path_prompt.open || self.path_prompt.ghost_text().is_empty() {
            return;
        }
        self.path_prompt_debounce.stop();
        if let Some(text) = self.path_prompt.select_candidate(0) {
            let complete_dir = Self::path_prompt_input_is_complete_dir(&text);
            self.sync_path_prompt(true);
            if complete_dir {
                self.refresh_path_prompt_after_complete();
            }
        }
    }

    pub(super) fn path_prompt_candidate_clicked(&mut self, index: usize) {
        self.path_prompt_debounce.stop();
        if let Some(text) = self.path_prompt.select_candidate(index) {
            let complete_dir = Self::path_prompt_input_is_complete_dir(&text);
            self.sync_path_prompt(true);
            if complete_dir {
                self.refresh_path_prompt_after_complete();
            }
        }
    }

    pub(super) fn path_prompt_submitted(&mut self) {
        if !self.path_prompt.open {
            return;
        }
        self.path_prompt_debounce.stop();
        match parse_submit_action(&self.path_prompt.input, self.tab().location.folder()) {
            Ok(None) => self.close_path_prompt(),
            Err(msg) => {
                self.path_prompt.completion = None;
                self.path_prompt.status = PromptStatus::Error(msg);
                self.sync_path_prompt(false);
            }
            Ok(Some(PromptAction::Navigate(target))) => {
                let (gen, _cancel) = self.path_prompt.begin_async();
                self.spawn_bg(move || {
                    let res = verify_target_path(&target);
                    post(move |c| c.path_prompt_submit_ready(gen, res));
                });
            }
        }
    }

    fn path_prompt_submit_ready(&mut self, gen: u64, res: Result<VerifiedTarget, String>) {
        if !self.path_prompt.open || self.path_prompt.generation != gen {
            return;
        }
        match res {
            Ok(VerifiedTarget::Directory(dir)) => {
                self.config.record_prompt_history(dir.clone());
                self.config.save();
                self.close_path_prompt();
                self.navigate(Location::Folder(dir));
            }
            Ok(VerifiedTarget::File { parent, file }) => {
                self.config.record_prompt_history(file.clone());
                self.config.save();
                self.close_path_prompt();
                if self.tab().location == Location::Folder(parent.clone()) {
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
            Err(msg) => {
                self.path_prompt.completion = None;
                self.path_prompt.status = PromptStatus::Error(msg);
                self.sync_path_prompt(false);
                self.ui()
                    .invoke_focus_path_prompt(self.path_prompt.input.len() as i32);
            }
        }
    }

    fn sync_path_prompt(&self, cursor_to_end: bool) {
        let ui = self.ui();
        let state = &self.path_prompt;
        ui.set_path_prompt_open(state.open);

        let ui_text = ui.get_path_prompt_text();
        if ui_text.as_str() != state.input {
            ui.set_path_prompt_text(state.input.as_str().into());
        }

        let names: Vec<SharedString> = state
            .completion
            .as_ref()
            .map(|session| {
                session
                    .candidates
                    .iter()
                    .take(MAX_UI_CANDIDATES)
                    .map(|c| SharedString::from(c.name.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        ui.set_path_prompt_candidates(ModelRc::new(VecModel::from(names)));
        let kinds: Vec<i32> = state
            .completion
            .as_ref()
            .map(|session| {
                session
                    .candidates
                    .iter()
                    .take(MAX_UI_CANDIDATES)
                    .map(|c| match c.kind {
                        CandidateKind::History => 1,
                        CandidateKind::Folder | CandidateKind::Drive => 0,
                    })
                    .collect()
            })
            .unwrap_or_default();
        ui.set_path_prompt_candidate_kinds(ModelRc::new(VecModel::from(kinds)));
        ui.set_path_prompt_ghost(state.ghost_text().into());
        ui.set_path_prompt_selected(
            state
                .completion
                .as_ref()
                .and_then(|session| session.selected_index)
                .map(|i| i as i32)
                .unwrap_or(-1),
        );
        ui.set_path_prompt_total_candidates(
            state
                .completion
                .as_ref()
                .map(|session| session.total_matches as i32)
                .unwrap_or(0),
        );
        ui.set_path_prompt_no_matches(state.status == PromptStatus::NoMatches);
        let error = match &state.status {
            PromptStatus::Error(msg) => msg.as_str(),
            _ => "",
        };
        ui.set_path_prompt_error(error.into());

        if cursor_to_end && state.open {
            ui.invoke_focus_path_prompt(state.input.len() as i32);
        }
    }
}
