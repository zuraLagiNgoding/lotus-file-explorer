//! Controller glue for the Command Palette and Settings overlays: lifecycle,
//! availability, filtered model sync, action execution, and focus handling.

use slint::{ModelRc, VecModel};

use crate::command_palette::{filtered_actions, Availability};
use crate::win;
use crate::PaletteItem;

use super::{defer, Controller};

impl Controller {
    pub(super) fn palette_availability(&self) -> Availability {
        let tab = self.tab();
        let selected = tab.selected_entries();
        Availability {
            in_folder: tab.location.folder().is_some(),
            has_selection: !selected.is_empty(),
            single_selection: selected.len() == 1,
            can_paste: win::clipboard::has_files() || self.clipboard.is_some(),
            has_drives: !self.drives.is_empty(),
            can_back: tab.can_back(),
            can_forward: tab.can_forward(),
            can_up: tab.location.parent().is_some(),
            multiple_tabs: self.tabs.len() > 1,
            is_split: self.tabs[self.active].is_split(),
            can_undo: !self.undo_stack.is_empty(),
        }
    }

    pub(super) fn sync_command_palette(&mut self) {
        let actions = filtered_actions(&self.command_palette.query, &self.palette_availability());
        self.command_palette.clamp_selection(actions.len());
        let items: Vec<PaletteItem> = actions
            .iter()
            .map(|action| PaletteItem {
                title: action.title.into(),
                description: action.description.into(),
                command: action.command.into(),
                category: action.category.label().into(),
                shortcut: crate::shortcuts::shortcut_label(action.command)
                    .unwrap_or_default()
                    .into(),
                enabled: action.enabled,
                reason: action.reason.into(),
            })
            .collect();
        let selected = self.command_palette.selected_index(actions.len());
        let ui = self.ui();
        ui.set_command_palette_items(ModelRc::new(VecModel::from(items)));
        ui.set_command_palette_selected(selected);
    }

    pub(super) fn open_command_palette(&mut self) {
        if self.dialog.is_some()
            || self.ui().get_inspector_expanded()
            || self.ui().get_settings_open()
            || self.path_prompt.open
            || self.batch_rename.open
            || self.storage_analyzer.open
        {
            return;
        }
        if self.command_palette.open {
            self.close_command_palette();
            return;
        }
        self.inline_rename_cancelled();
        self.path_prompt_debounce.stop();
        self.command_palette.open();
        let ui = self.ui();
        ui.set_command_palette_open(true);
        ui.set_command_palette_query("".into());
        self.sync_command_palette();
        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_command_palette();
            }
        });
    }

    pub(super) fn close_command_palette(&mut self) {
        if !self.command_palette.open {
            return;
        }
        self.command_palette.close();
        let ui = self.ui();
        ui.set_command_palette_open(false);
        ui.set_command_palette_query("".into());
        ui.set_command_palette_items(ModelRc::new(VecModel::from(Vec::<PaletteItem>::new())));
        ui.set_command_palette_selected(-1);
        ui.invoke_focus_main();
    }

    pub(super) fn command_palette_edited(&mut self, text: &str) {
        if !self.command_palette.open {
            return;
        }
        self.command_palette.set_query(text.to_string());
        self.sync_command_palette();
    }

    pub(super) fn command_palette_move(&mut self, delta: i32) {
        if !self.command_palette.open {
            return;
        }
        let actions = filtered_actions(&self.command_palette.query, &self.palette_availability());
        self.command_palette.move_selection(delta, actions.len());
        self.ui()
            .set_command_palette_selected(self.command_palette.selected_index(actions.len()));
    }

    pub(super) fn command_palette_submitted(&mut self) {
        if !self.command_palette.open {
            return;
        }
        let actions = filtered_actions(&self.command_palette.query, &self.palette_availability());
        let index = self.command_palette.selected_index(actions.len());
        if index >= 0 {
            self.run_command_palette_action(index as usize);
        }
    }

    pub(super) fn command_palette_row_clicked(&mut self, index: usize) {
        if !self.command_palette.open {
            return;
        }
        let actions = filtered_actions(&self.command_palette.query, &self.palette_availability());
        let Some(action) = actions.get(index) else {
            return;
        };
        if action.enabled {
            self.run_command_palette_action(index);
        } else {
            self.command_palette.selected = index;
            self.ui()
                .set_command_palette_selected(self.command_palette.selected_index(actions.len()));
        }
    }

    fn run_command_palette_action(&mut self, index: usize) {
        let actions = filtered_actions(&self.command_palette.query, &self.palette_availability());
        let Some(action) = actions.get(index) else {
            return;
        };
        if !action.enabled {
            return;
        }
        let command = action.command;
        self.close_command_palette();
        self.command(command);
    }

    pub(super) fn sync_settings(&mut self) {
        let ui = self.ui();
        ui.set_theme_mode(self.config.theme.ui_index());
        ui.set_show_hidden(self.config.show_hidden);
        ui.set_show_preview(self.config.show_preview);
    }

    pub(super) fn open_settings(&mut self) {
        if self.dialog.is_some()
            || self.ui().get_inspector_expanded()
            || self.path_prompt.open
            || self.command_palette.open
            || self.batch_rename.open
            || self.storage_analyzer.open
        {
            return;
        }
        self.inline_rename_cancelled();
        self.sync_settings();
        self.ui().set_settings_open(true);
        let weak = self.ui.clone();
        defer(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_focus_settings();
            }
        });
    }

    pub(super) fn close_settings(&mut self) {
        if !self.ui().get_settings_open() {
            return;
        }
        self.ui().set_settings_open(false);
        self.ui().invoke_focus_main();
    }
}
