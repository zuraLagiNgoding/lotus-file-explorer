//! Centralized keyboard shortcut registry.
//!
//! `SHORTCUTS` is the single source of truth for shortcut labels shown in
//! menus and the Command Palette. Keyboard dispatch and focused-control
//! guards stay in `ui/app.slint` because Slint delivers key events there
//! before Rust sees them; entries here mirror those handlers.

/// One shortcut binding: a display label and the command it invokes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: &'static str,
    pub command: &'static str,
}

/// All known key bindings. Multiple entries may share one command.
pub const SHORTCUTS: &[Shortcut] = &[
    Shortcut {
        key: "Ctrl+Space",
        command: "open-path-prompt",
    },
    Shortcut {
        key: "Ctrl+Shift+P",
        command: "open-command-palette",
    },
    Shortcut {
        key: "Ctrl+T",
        command: "new-tab",
    },
    Shortcut {
        key: "Ctrl+N",
        command: "new-tab",
    },
    Shortcut {
        key: "Ctrl+W",
        command: "close-tab",
    },
    Shortcut {
        key: "Ctrl+Tab",
        command: "next-tab",
    },
    Shortcut {
        key: "Ctrl+Shift+Tab",
        command: "prev-tab",
    },
    Shortcut {
        key: "Ctrl+L",
        command: "edit-address",
    },
    Shortcut {
        key: "Alt+D",
        command: "edit-address",
    },
    Shortcut {
        key: "F4",
        command: "edit-address",
    },
    Shortcut {
        key: "Ctrl+F",
        command: "focus-search",
    },
    Shortcut {
        key: "Ctrl+E",
        command: "focus-search",
    },
    Shortcut {
        key: "Ctrl+A",
        command: "select-all",
    },
    Shortcut {
        key: "Ctrl+C",
        command: "copy",
    },
    Shortcut {
        key: "Ctrl+X",
        command: "cut",
    },
    Shortcut {
        key: "Ctrl+V",
        command: "paste",
    },
    Shortcut {
        key: "Ctrl+Z",
        command: "undo",
    },
    Shortcut {
        key: "Ctrl+Shift+N",
        command: "new-folder",
    },
    Shortcut {
        key: "Ctrl+P",
        command: "toggle-preview",
    },
    Shortcut {
        key: "Ctrl+R",
        command: "refresh",
    },
    Shortcut {
        key: "F5",
        command: "refresh",
    },
    Shortcut {
        key: "Ctrl+Shift++",
        command: "split-vertical",
    },
    Shortcut {
        key: "Ctrl+Shift+-",
        command: "split-horizontal",
    },
    Shortcut {
        key: "F6",
        command: "split-focus-other",
    },
    Shortcut {
        key: "Shift+F10",
        command: "shell-menu",
    },
    Shortcut {
        key: "Menu",
        command: "shell-menu",
    },
    Shortcut {
        key: "Alt+Left",
        command: "back",
    },
    Shortcut {
        key: "Alt+Right",
        command: "forward",
    },
    Shortcut {
        key: "Alt+Up",
        command: "up",
    },
    Shortcut {
        key: "Backspace",
        command: "up",
    },
    Shortcut {
        key: "Alt+Enter",
        command: "properties",
    },
    Shortcut {
        key: "F2",
        command: "rename",
    },
    Shortcut {
        key: "Delete",
        command: "delete",
    },
    Shortcut {
        key: "Shift+Delete",
        command: "delete-permanent",
    },
    Shortcut {
        key: "Enter",
        command: "open",
    },
    Shortcut {
        key: "Escape",
        command: "clear-selection",
    },
    Shortcut {
        key: "Space",
        command: "preview-space",
    },
    Shortcut {
        key: "Up",
        command: "move-up",
    },
    Shortcut {
        key: "Shift+Up",
        command: "extend-up",
    },
    Shortcut {
        key: "Down",
        command: "move-down",
    },
    Shortcut {
        key: "Shift+Down",
        command: "extend-down",
    },
    Shortcut {
        key: "Left",
        command: "move-left",
    },
    Shortcut {
        key: "Shift+Left",
        command: "extend-left",
    },
    Shortcut {
        key: "Right",
        command: "move-right",
    },
    Shortcut {
        key: "Shift+Right",
        command: "extend-right",
    },
    Shortcut {
        key: "Home",
        command: "move-first",
    },
    Shortcut {
        key: "Shift+Home",
        command: "extend-first",
    },
    Shortcut {
        key: "End",
        command: "move-last",
    },
    Shortcut {
        key: "Shift+End",
        command: "extend-last",
    },
    Shortcut {
        key: "PageUp",
        command: "move-page-up",
    },
    Shortcut {
        key: "Shift+PageUp",
        command: "extend-page-up",
    },
    Shortcut {
        key: "PageDown",
        command: "move-page-down",
    },
    Shortcut {
        key: "Shift+PageDown",
        command: "extend-page-down",
    },
];

/// Normalizes a shortcut label for conflict detection: modifier order and
/// letter case do not matter, and `+`/`=` and `-`/`_` are equivalent key
/// spellings in the Slint key handler.
pub fn normalize_key(key: &str) -> Option<String> {
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    let (modifiers, main_key) = if key == "+" {
        ("", "+")
    } else if let Some(prefix) = key.strip_suffix("++") {
        if prefix.is_empty() {
            return None;
        }
        (prefix, "+")
    } else if let Some((modifiers, main_key)) = key.rsplit_once('+') {
        (modifiers, main_key)
    } else {
        ("", key)
    };
    let main_key = main_key.trim();
    if main_key.is_empty() {
        return None;
    }

    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    if !modifiers.trim().is_empty() {
        for modifier in modifiers.split('+') {
            let modifier = modifier.trim().to_ascii_lowercase();
            let slot = match modifier.as_str() {
                "ctrl" | "control" => &mut ctrl,
                "alt" => &mut alt,
                "shift" => &mut shift,
                "meta" | "win" | "super" => &mut meta,
                _ => return None,
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
    }

    let lower_key = main_key.to_ascii_lowercase();
    let main_key = match lower_key.as_str() {
        "+" | "=" => "=",
        "_" => "-",
        "enter" => "return",
        "esc" => "escape",
        "del" => "delete",
        other => other,
    };

    let mut normalized = String::new();
    for (enabled, name) in [
        (ctrl, "ctrl"),
        (alt, "alt"),
        (shift, "shift"),
        (meta, "meta"),
    ] {
        if enabled {
            normalized.push_str(name);
            normalized.push('+');
        }
    }
    normalized.push_str(main_key);
    Some(normalized)
}

/// Detects invalid and conflicting registrations. A conflict is a duplicate
/// normalized key chord, even when two labels use different modifier order or
/// letter case.
pub fn find_conflicts(shortcuts: &[Shortcut]) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen: std::collections::HashMap<String, &'static str> =
        std::collections::HashMap::new();
    for shortcut in shortcuts {
        if shortcut.command.trim().is_empty() {
            errors.push(format!("shortcut {} has no command", shortcut.key));
            continue;
        }
        let Some(normalized) = normalize_key(shortcut.key) else {
            errors.push(format!(
                "invalid shortcut {} for {}",
                shortcut.key, shortcut.command
            ));
            continue;
        };
        if let Some(existing) = seen.insert(normalized, shortcut.command) {
            errors.push(format!(
                "conflicting shortcut {} ({} and {})",
                shortcut.key, existing, shortcut.command
            ));
        }
    }
    errors
}

/// Returns `Ok(())` when the registry has no invalid or conflicting bindings.
pub fn validate(shortcuts: &[Shortcut]) -> Result<(), String> {
    let errors = find_conflicts(shortcuts);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Returns all shortcut labels for `command`, joined with " / ".
pub fn shortcut_label(command: &str) -> Option<String> {
    let keys: Vec<&str> = SHORTCUTS
        .iter()
        .filter(|shortcut| shortcut.command == command)
        .map(|shortcut| shortcut.key)
        .collect();
    if keys.is_empty() {
        None
    } else {
        Some(keys.join(" / "))
    }
}

/// Groups the registry into one `(command, joined label)` row per command,
/// in first-registration order, for the UI shortcut model.
pub fn grouped_shortcuts() -> Vec<(&'static str, String)> {
    let mut grouped: Vec<(&'static str, String)> = Vec::new();
    for shortcut in SHORTCUTS {
        if grouped
            .iter()
            .any(|(command, _)| *command == shortcut.command)
        {
            continue;
        }
        grouped.push((
            shortcut.command,
            shortcut_label(shortcut.command).unwrap_or_default(),
        ));
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_no_conflicts_or_invalid_bindings() {
        assert_eq!(validate(SHORTCUTS), Ok(()));
    }

    #[test]
    fn normalization_is_case_and_modifier_order_insensitive() {
        assert_eq!(normalize_key("Shift+Ctrl+P"), normalize_key("ctrl+shift+p"));
        assert_eq!(normalize_key("Ctrl+Shift++"), normalize_key("shift+ctrl+="));
        assert_eq!(normalize_key("Ctrl+Shift+-"), normalize_key("Shift+Ctrl+_"));
        assert_eq!(normalize_key("Alt+Enter"), normalize_key("alt+Return"));
        assert_eq!(normalize_key("Ctrl+Ctrl+P"), None);
        assert_eq!(normalize_key("Ctrl+Unknown+P"), None);
        assert_eq!(normalize_key(""), None);
    }

    #[test]
    fn conflict_detection_reports_normalized_duplicates() {
        let duplicates = [
            Shortcut {
                key: "Ctrl+Shift+P",
                command: "open-command-palette",
            },
            Shortcut {
                key: "Shift+Ctrl+p",
                command: "copy",
            },
        ];
        let errors = find_conflicts(&duplicates);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("conflicting shortcut"));
    }

    #[test]
    fn grouped_shortcuts_has_one_joined_label_per_command() {
        let grouped = grouped_shortcuts();
        let new_tab: Vec<_> = grouped
            .iter()
            .filter(|(command, _)| *command == "new-tab")
            .collect();
        assert_eq!(new_tab.len(), 1);
        assert_eq!(new_tab[0].1, "Ctrl+T / Ctrl+N");
        assert_eq!(
            grouped
                .iter()
                .find(|(command, _)| *command == "refresh")
                .map(|(_, label)| label.as_str()),
            Some("Ctrl+R / F5")
        );
        let unique_commands = grouped.len();
        let all_commands: std::collections::HashSet<_> =
            SHORTCUTS.iter().map(|shortcut| shortcut.command).collect();
        assert_eq!(unique_commands, all_commands.len());
    }

    #[test]
    fn shortcut_label_groups_keys_by_command() {
        assert_eq!(
            shortcut_label("new-tab").as_deref(),
            Some("Ctrl+T / Ctrl+N")
        );
        assert_eq!(shortcut_label("refresh").as_deref(), Some("Ctrl+R / F5"));
        assert_eq!(shortcut_label("open").as_deref(), Some("Enter"));
        assert_eq!(shortcut_label("properties").as_deref(), Some("Alt+Enter"));
        assert_eq!(shortcut_label("up").as_deref(), Some("Alt+Up / Backspace"));
        assert_eq!(
            shortcut_label("edit-address").as_deref(),
            Some("Ctrl+L / Alt+D / F4")
        );
        assert_eq!(
            shortcut_label("split-vertical").as_deref(),
            Some("Ctrl+Shift++")
        );
        assert_eq!(
            shortcut_label("split-horizontal").as_deref(),
            Some("Ctrl+Shift+-")
        );
        assert!(shortcut_label("copy-path").is_none());
    }
}
