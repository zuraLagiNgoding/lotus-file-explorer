//! Command Palette logic: centralized action registry, search scoring,
//! availability rules, and selection state. No Slint types.

/// Category groups shown in the Command Palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Navigation,
    Files,
    View,
    Tools,
    Settings,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Navigation => "Navigation",
            Category::Files => "Files",
            Category::View => "View",
            Category::Tools => "Tools",
            Category::Settings => "Settings",
        }
    }

    pub fn order(self) -> usize {
        match self {
            Category::Navigation => 0,
            Category::Files => 1,
            Category::View => 2,
            Category::Tools => 3,
            Category::Settings => 4,
        }
    }
}

/// One palette command entry. `command` is the exact `Controller::command`
/// name used by menus and shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    pub command: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub category: Category,
    /// Extra search keywords (not displayed).
    pub keywords: &'static str,
}

pub const ACTIONS: &[Action] = &[
    // Navigation
    Action {
        command: "open-path-prompt",
        title: "Go to Path",
        description: "Open the fuzzy path launcher.",
        category: Category::Navigation,
        keywords: "jump cd prompt navigate folder",
    },
    Action {
        command: "edit-address",
        title: "Edit Address Bar",
        description: "Focus the path address bar.",
        category: Category::Navigation,
        keywords: "location url path focus",
    },
    Action {
        command: "focus-search",
        title: "Search Files",
        description: "Focus the search box for this location.",
        category: Category::Navigation,
        keywords: "find filter query",
    },
    Action {
        command: "back",
        title: "Back",
        description: "Navigate to the previous location.",
        category: Category::Navigation,
        keywords: "history previous",
    },
    Action {
        command: "forward",
        title: "Forward",
        description: "Navigate forward in history.",
        category: Category::Navigation,
        keywords: "history next",
    },
    Action {
        command: "up",
        title: "Go Up",
        description: "Navigate to the parent folder.",
        category: Category::Navigation,
        keywords: "parent directory level",
    },
    Action {
        command: "refresh",
        title: "Refresh",
        description: "Reload the current folder.",
        category: Category::Navigation,
        keywords: "reload update",
    },
    Action {
        command: "new-tab",
        title: "New Tab",
        description: "Open a new tab at Home.",
        category: Category::Navigation,
        keywords: "tab create add",
    },
    Action {
        command: "close-tab",
        title: "Close Tab",
        description: "Close the current tab.",
        category: Category::Navigation,
        keywords: "tab remove exit",
    },
    Action {
        command: "next-tab",
        title: "Next Tab",
        description: "Switch to the next tab.",
        category: Category::Navigation,
        keywords: "tab cycle switch",
    },
    Action {
        command: "prev-tab",
        title: "Previous Tab",
        description: "Switch to the previous tab.",
        category: Category::Navigation,
        keywords: "tab cycle switch back",
    },
    // Files
    Action {
        command: "open",
        title: "Open Selection",
        description: "Open the selected file or folder.",
        category: Category::Files,
        keywords: "launch enter execute",
    },
    Action {
        command: "new-folder",
        title: "New Folder",
        description: "Create a folder in the current location.",
        category: Category::Files,
        keywords: "directory create",
    },
    Action {
        command: "new-file",
        title: "New File",
        description: "Create a text document in the current location.",
        category: Category::Files,
        keywords: "document text create",
    },
    Action {
        command: "rename",
        title: "Rename",
        description: "Rename the selected item.",
        category: Category::Files,
        keywords: "name edit",
    },
    Action {
        command: "batch-rename",
        title: "Batch Rename",
        description: "Rename selected items with live preview.",
        category: Category::Files,
        keywords: "bulk multi rename pattern prefix suffix number case",
    },
    Action {
        command: "copy",
        title: "Copy",
        description: "Copy the selected items to the clipboard.",
        category: Category::Files,
        keywords: "clipboard duplicate",
    },
    Action {
        command: "cut",
        title: "Cut",
        description: "Move the selected items on paste.",
        category: Category::Files,
        keywords: "clipboard move",
    },
    Action {
        command: "paste",
        title: "Paste",
        description: "Paste the clipboard contents into the current folder.",
        category: Category::Files,
        keywords: "clipboard insert",
    },
    Action {
        command: "undo",
        title: "Undo",
        description: "Undo the last Lotus rename or move.",
        category: Category::Files,
        keywords: "revert restore history",
    },
    Action {
        command: "delete",
        title: "Delete",
        description: "Move the selected items to the Recycle Bin.",
        category: Category::Files,
        keywords: "remove recycle bin trash",
    },
    Action {
        command: "delete-permanent",
        title: "Delete Permanently",
        description: "Permanently delete the selected items after confirmation.",
        category: Category::Files,
        keywords: "remove erase shift delete",
    },
    Action {
        command: "select-all",
        title: "Select All",
        description: "Select every item in the current folder.",
        category: Category::Files,
        keywords: "highlight everything",
    },
    Action {
        command: "clear-selection",
        title: "Clear Selection",
        description: "Deselect all selected items.",
        category: Category::Files,
        keywords: "deselect none escape",
    },
    Action {
        command: "copy-path",
        title: "Copy Path",
        description: "Copy the selected item paths, or the current folder path.",
        category: Category::Files,
        keywords: "path clipboard location",
    },
    Action {
        command: "properties",
        title: "Properties",
        description: "Open the native Windows Properties dialog.",
        category: Category::Files,
        keywords: "details info metadata",
    },
    Action {
        command: "shell-menu",
        title: "Show Context Menu",
        description: "Open the native Windows context menu.",
        category: Category::Files,
        keywords: "right click shell menu",
    },
    // View
    Action {
        command: "toggle-view",
        title: "Change View",
        description: "Switch between Details and Grid view.",
        category: Category::View,
        keywords: "details grid layout",
    },
    Action {
        command: "toggle-hidden",
        title: "Toggle Hidden Files",
        description: "Show or hide hidden files and folders.",
        category: Category::View,
        keywords: "dotfiles visibility",
    },
    Action {
        command: "toggle-preview",
        title: "Toggle Inspector Panel",
        description: "Show or hide the right preview and metadata panel.",
        category: Category::View,
        keywords: "preview sidebar details info",
    },
    Action {
        command: "preview-space",
        title: "Quick Preview",
        description: "Open or close the expanded preview modal.",
        category: Category::View,
        keywords: "space inspector quicklook expand",
    },
    Action {
        command: "split-vertical",
        title: "Split Pane Vertically",
        description: "Open a side-by-side pane in the current tab.",
        category: Category::View,
        keywords: "pane columns dual",
    },
    Action {
        command: "split-horizontal",
        title: "Split Pane Horizontally",
        description: "Open a stacked pane in the current tab.",
        category: Category::View,
        keywords: "pane rows stacked",
    },
    Action {
        command: "split-focus-other",
        title: "Focus Next Split Pane",
        description: "Move keyboard focus to the next pane.",
        category: Category::View,
        keywords: "pane switch cycle",
    },
    // Tools
    Action {
        command: "open-terminal",
        title: "Open in Terminal",
        description: "Open a terminal in the current folder.",
        category: Category::Tools,
        keywords: "command prompt powershell shell console",
    },
    Action {
        command: "analyze-drive",
        title: "Analyze Drive",
        description: "Visualize disk usage for the current drive.",
        category: Category::Tools,
        keywords: "storage disk usage space treemap",
    },
    // Settings
    Action {
        command: "open-settings",
        title: "Open Settings",
        description: "Open Lotus settings.",
        category: Category::Settings,
        keywords: "preferences options configuration",
    },
];

/// Dynamic state used to decide whether an action can run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Availability {
    pub in_folder: bool,
    pub has_selection: bool,
    pub single_selection: bool,
    pub can_paste: bool,
    pub has_drives: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub can_up: bool,
    pub multiple_tabs: bool,
    pub is_split: bool,
    pub can_undo: bool,
}

/// Returns why `action` cannot run in `availability`, or `None` when enabled.
pub fn unavailable_reason(action: &Action, availability: &Availability) -> Option<&'static str> {
    match action.command {
        "back" => (!availability.can_back).then_some("No previous location in history."),
        "forward" => (!availability.can_forward).then_some("No forward location in history."),
        "up" => (!availability.can_up).then_some("Already at the top level."),
        "next-tab" | "prev-tab" => {
            (!availability.multiple_tabs).then_some("Open more than one tab first.")
        }
        "split-focus-other" => (!availability.is_split).then_some("Split the current tab first."),
        "new-folder" | "new-file" | "copy-path" | "open-terminal" | "toggle-view"
        | "select-all" | "shell-menu" => (!availability.in_folder).then_some("Open a folder first."),
        "rename" | "preview-space" => {
            if !availability.in_folder {
                Some("Open a folder first.")
            } else if !availability.single_selection {
                Some("Select exactly one item first.")
            } else {
                None
            }
        }
        "open" | "copy" | "cut" | "delete" | "delete-permanent" | "batch-rename" => {
            if !availability.in_folder {
                Some("Open a folder first.")
            } else if !availability.has_selection {
                Some("Select one or more items first.")
            } else {
                None
            }
        }
        "clear-selection" => {
            if !availability.has_selection {
                Some("No items are selected.")
            } else {
                None
            }
        }
        "properties" => {
            (!availability.in_folder && !availability.has_selection).then_some("Open a folder first.")
        }
        "paste" => {
            if !availability.in_folder {
                Some("Open a folder first.")
            } else if !availability.can_paste {
                Some("The clipboard has no files to paste.")
            } else {
                None
            }
        }
        "undo" => (!availability.can_undo).then_some("Nothing to undo."),
        "analyze-drive" => (!availability.in_folder && !availability.has_drives)
            .then_some("No drives available to analyze."),
        _ => None,
    }
}

/// One filtered palette row delivered to the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilteredAction {
    pub command: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub category: Category,
    pub enabled: bool,
    pub reason: &'static str,
}

/// Scores a case-insensitive match of `query` against an action.
/// Higher is better; `None` means no match.
fn match_score(query: &str, action: &Action) -> Option<i32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let title = action.title.to_lowercase();
    let description = action.description.to_lowercase();
    let category = action.category.label().to_lowercase();
    let keywords = action.keywords.to_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let haystack = format!("{title} {description} {category} {keywords}");
    if !tokens.iter().all(|token| haystack.contains(token)) {
        return None;
    }

    let mut score = 0;
    if title == query {
        score += 200;
    } else if title.starts_with(&query) {
        score += 150;
    } else if title
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(&query))
    {
        score += 120;
    } else if title.contains(&query) {
        score += 90;
    } else if tokens.iter().all(|token| title.contains(token)) {
        score += 65;
    } else if is_subsequence(&title, &query) {
        score += 35;
    }
    if tokens.iter().all(|token| title.contains(token)) {
        score += 20;
    }
    if description.contains(&query)
        || category.contains(&query)
        || keywords.contains(&query)
        || tokens
            .iter()
            .all(|token| description.contains(token) || keywords.contains(token))
    {
        score += 30;
    }
    Some(score)
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|c| chars.any(|h| h == c))
}

/// Filters `ACTIONS` for `query`, resolves availability, and orders the
/// results by category then match score.
pub fn filtered_actions(query: &str, availability: &Availability) -> Vec<FilteredAction> {
    let query = query.trim();
    let mut scored: Vec<(usize, i32, Action)> = ACTIONS
        .iter()
        .enumerate()
        .filter_map(|(index, action)| {
            match_score(query, action).map(|score| (index, score, *action))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.2.category
            .order()
            .cmp(&b.2.category.order())
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    scored
        .into_iter()
        .map(|(_, _, action)| {
            let reason = unavailable_reason(&action, availability);
            FilteredAction {
                command: action.command,
                title: action.title,
                description: action.description,
                category: action.category,
                enabled: reason.is_none(),
                reason: reason.unwrap_or(""),
            }
        })
        .collect()
}

/// Command Palette open/query/selection state.
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
}

impl CommandPaletteState {
    pub fn new() -> Self {
        Self {
            open: false,
            query: String::new(),
            selected: 0,
        }
    }

    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
    }

    pub fn move_selection(&mut self, delta: i32, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as i32 + delta).rem_euclid(len as i32);
        self.selected = next as usize;
    }

    pub fn clamp_selection(&mut self, len: usize) {
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }

    pub fn selected_index(&self, len: usize) -> i32 {
        if len == 0 {
            -1
        } else {
            self.selected.min(len - 1) as i32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled_all() -> Availability {
        Availability {
            in_folder: true,
            has_selection: true,
            single_selection: true,
            can_paste: true,
            has_drives: true,
            can_back: true,
            can_forward: true,
            can_up: true,
            multiple_tabs: true,
            is_split: true,
            can_undo: true,
        }
    }

    #[test]
    fn registry_commands_are_unique() {
        let mut commands = std::collections::HashSet::new();
        for action in ACTIONS {
            assert!(
                commands.insert(action.command),
                "duplicate {}",
                action.command
            );
            assert!(!action.title.is_empty());
            assert!(!action.description.is_empty());
            assert!(!action.keywords.is_empty());
        }
    }

    #[test]
    fn all_non_cursor_shortcuts_are_listed_in_palette() {
        let palette_commands: std::collections::HashSet<&str> =
            ACTIONS.iter().map(|action| action.command).collect();
        for shortcut in crate::shortcuts::SHORTCUTS {
            if shortcut.command == "open-command-palette"
                || shortcut.command.starts_with("move-")
                || shortcut.command.starts_with("extend-")
            {
                continue;
            }
            assert!(
                palette_commands.contains(shortcut.command),
                "shortcut command '{}' ({}) missing from Command Palette",
                shortcut.command,
                shortcut.key
            );
        }
    }

    #[test]
    fn palette_actions_reference_dispatchable_commands() {
        let avail = enabled_all();
        let items = filtered_actions("", &avail);
        for action in ACTIONS {
            assert!(items.iter().any(|item| item.command == action.command));
        }
    }

    #[test]
    fn search_matches_title_keywords_and_multiple_tokens() {
        let avail = enabled_all();
        let terminal = filtered_actions("terminal", &avail);
        assert_eq!(terminal.first().map(|a| a.command), Some("open-terminal"));

        let hidden = filtered_actions("hidden", &avail);
        assert_eq!(hidden.first().map(|a| a.command), Some("toggle-hidden"));

        let new_folder = filtered_actions("NEW folder", &avail);
        assert_eq!(new_folder.first().map(|a| a.command), Some("new-folder"));

        let path = filtered_actions("copy path", &avail);
        assert_eq!(path.first().map(|a| a.command), Some("copy-path"));

        assert!(filtered_actions("definitely-not-a-command", &avail).is_empty());
    }

    #[test]
    fn results_stay_grouped_by_category_order() {
        let avail = enabled_all();
        let items = filtered_actions("", &avail);
        let orders: Vec<usize> = items.iter().map(|a| a.category.order()).collect();
        let mut sorted = orders.clone();
        sorted.sort_unstable();
        assert_eq!(orders, sorted);
        assert_eq!(items.len(), ACTIONS.len());
    }

    #[test]
    fn availability_explains_disabled_actions() {
        let empty = Availability::default();
        let items = filtered_actions("", &empty);
        let by_command = |command: &str| {
            items
                .iter()
                .find(|a| a.command == command)
                .expect("action present")
        };
        assert!(!by_command("new-folder").enabled);
        assert_eq!(by_command("new-folder").reason, "Open a folder first.");
        assert!(!by_command("batch-rename").enabled);
        assert_eq!(by_command("batch-rename").reason, "Open a folder first.");
        assert!(!by_command("back").enabled);
        assert!(!by_command("undo").enabled);
        assert!(!by_command("next-tab").enabled);
        assert!(!by_command("split-focus-other").enabled);
        let in_folder_only = Availability {
            in_folder: true,
            ..Availability::default()
        };
        let paste_only = filtered_actions("paste", &in_folder_only);
        let paste = paste_only
            .iter()
            .find(|a| a.command == "paste")
            .expect("paste present");
        assert!(!paste.enabled);
        assert_eq!(paste.reason, "The clipboard has no files to paste.");
        let batch_only = filtered_actions("batch rename", &in_folder_only);
        let batch = batch_only
            .iter()
            .find(|a| a.command == "batch-rename")
            .expect("batch-rename present");
        assert!(!batch.enabled);
        assert_eq!(batch.reason, "Select one or more items first.");
        assert!(by_command("refresh").enabled);
        assert!(by_command("open-settings").enabled);
        assert!(!by_command("analyze-drive").enabled);
        assert_eq!(
            by_command("analyze-drive").reason,
            "No drives available to analyze."
        );
    }

    #[test]
    fn selection_clamps_and_wraps() {
        let mut state = CommandPaletteState::new();
        state.open();
        assert_eq!(state.selected_index(0), -1);
        state.move_selection(-1, 3);
        assert_eq!(state.selected, 2);
        state.move_selection(1, 3);
        assert_eq!(state.selected, 0);
        state.selected = 9;
        state.clamp_selection(3);
        assert_eq!(state.selected, 2);
        state.set_query("paste".into());
        assert_eq!(state.selected, 0);
        assert_eq!(state.query, "paste");
    }
}
