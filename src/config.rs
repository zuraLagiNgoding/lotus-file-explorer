//! User settings persisted as JSON in `%APPDATA%\Lotus\config.json`.
//! A missing or unreadable file falls back to defaults (never fatal).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn next(self) -> Self {
        match self {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        }
    }

    pub fn ui_index(self) -> i32 {
        match self {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    Details,
    Grid,
}

impl ViewMode {
    pub fn ui_index(self) -> i32 {
        match self {
            ViewMode::Details => 0,
            ViewMode::Grid => 1,
        }
    }
}

pub const MAX_RECENT_FILES: usize = 12;
pub const MAX_PROMPT_HISTORY: usize = 20;

fn default_true() -> bool {
    true
}

fn default_col_date() -> i32 {
    148
}

fn default_col_type() -> i32 {
    142
}

fn default_col_size() -> i32 {
    88
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: ThemeMode,
    pub show_hidden: bool,
    #[serde(default = "default_true")]
    pub show_preview: bool,
    /// View used for newly opened tabs.
    pub default_view: ViewMode,
    /// Folders pinned to the sidebar by the user.
    pub pinned: Vec<PathBuf>,
    /// Open tab location keys persisted across sessions.
    pub session_tabs: Vec<String>,
    /// Active tab index in `session_tabs`.
    pub active_tab: usize,
    /// Recently opened files (most recent first, capped at `MAX_RECENT_FILES`).
    pub recent_files: Vec<PathBuf>,
    /// Paths opened through the Path Prompt (most recent first, capped at
    /// `MAX_PROMPT_HISTORY`).
    pub prompt_history: Vec<PathBuf>,
    /// Details view column widths in logical pixels.
    #[serde(default = "default_col_date")]
    pub col_date_width: i32,
    #[serde(default = "default_col_type")]
    pub col_type_width: i32,
    #[serde(default = "default_col_size")]
    pub col_size_width: i32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: ThemeMode::default(),
            show_hidden: false,
            show_preview: true,
            default_view: ViewMode::default(),
            pinned: Vec::new(),
            session_tabs: Vec::new(),
            active_tab: 0,
            recent_files: Vec::new(),
            prompt_history: Vec::new(),
            col_date_width: default_col_date(),
            col_type_width: default_col_type(),
            col_size_width: default_col_size(),
        }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("Lotus").join("config.json"))
    }

    pub fn load() -> Config {
        let Some(path) = Self::path() else {
            return Config::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
                eprintln!("lotus: ignoring invalid config {}: {err}", path.display());
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }

    /// Writes atomically (temp file + rename) so a crash never leaves a
    /// truncated config behind.
    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
            std::fs::rename(&tmp, &path)
        })();
        if let Err(err) = result {
            eprintln!("lotus: could not save config to {}: {err}", path.display());
        }
    }

    /// Records a file as recently opened (most recent first, deduplicated,
    /// capped at [`MAX_RECENT_FILES`]).
    pub fn record_recent(&mut self, path: PathBuf) {
        self.recent_files.retain(|p| *p != path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    pub fn remove_recent(&mut self, path: &std::path::Path) {
        self.recent_files.retain(|p| p != path);
    }

    /// Records a path opened through the Path Prompt (most recent first,
    /// deduplicated case-insensitively, capped at [`MAX_PROMPT_HISTORY`]).
    pub fn record_prompt_history(&mut self, path: PathBuf) {
        let key = path.to_string_lossy().to_lowercase();
        self.prompt_history
            .retain(|p| p.to_string_lossy().to_lowercase() != key);
        self.prompt_history.insert(0, path);
        self.prompt_history.truncate(MAX_PROMPT_HISTORY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_defaults() {
        let mut cfg = Config {
            theme: ThemeMode::Dark,
            show_hidden: true,
            default_view: ViewMode::Grid,
            pinned: vec![PathBuf::from(r"C:\Projects")],
            session_tabs: vec!["home".into(), r"C:\Projects".into()],
            active_tab: 1,
            ..Config::default()
        };
        cfg.record_recent(PathBuf::from(r"C:\Projects\a.txt"));
        cfg.record_recent(PathBuf::from(r"C:\Projects\b.txt"));
        cfg.record_recent(PathBuf::from(r"C:\Projects\a.txt"));
        assert_eq!(
            cfg.recent_files,
            vec![
                PathBuf::from(r"C:\Projects\a.txt"),
                PathBuf::from(r"C:\Projects\b.txt")
            ]
        );
        cfg.record_prompt_history(PathBuf::from(r"C:\Projects"));
        cfg.record_prompt_history(PathBuf::from(r"C:\Windows"));
        cfg.record_prompt_history(PathBuf::from(r"c:\projects"));
        assert_eq!(
            cfg.prompt_history,
            vec![PathBuf::from(r"c:\projects"), PathBuf::from(r"C:\Windows")]
        );
        for i in 0..MAX_PROMPT_HISTORY + 5 {
            cfg.record_prompt_history(PathBuf::from(format!(r"C:\Path{i}")));
        }
        assert_eq!(cfg.prompt_history.len(), MAX_PROMPT_HISTORY);
        assert_eq!(cfg.prompt_history[0], PathBuf::from(r"C:\Path24"));
        assert_eq!(cfg.prompt_history.last(), Some(&PathBuf::from(r"C:\Path5")));

        let text = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(back.theme, ThemeMode::Dark);
        assert_eq!(back.default_view, ViewMode::Grid);
        assert_eq!(back.pinned, cfg.pinned);
        assert_eq!(back.session_tabs, cfg.session_tabs);
        assert_eq!(back.active_tab, 1);
        assert_eq!(back.recent_files, cfg.recent_files);
        assert_eq!(back.prompt_history, cfg.prompt_history);

        // Unknown / missing fields fall back to defaults.
        let partial: Config =
            serde_json::from_str(r#"{"show_hidden": true, "future": 1}"#).unwrap();
        assert!(partial.show_hidden);
        assert!(partial.show_preview);
        assert_eq!(partial.theme, ThemeMode::System);
        assert_eq!(partial.col_date_width, 148);
    }
}
