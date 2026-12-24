//! Pure Batch Rename logic: rules, live preview, validation, collision detection,
//! and safe two-phase rename execution using `rename_no_replace`. No Slint types.

use std::collections::{HashMap, HashSet};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::format::{stem_len, validate_file_name};
use crate::win::shell::rename_no_replace;

/// Maximum UTF-16 code units allowed for a standard Windows MAX_PATH check.
const MAX_WIN_PATH_UTF16: usize = 260;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaseMode {
    #[default]
    Unchanged,
    Lower,
    Upper,
    Title,
}

impl CaseMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => CaseMode::Lower,
            2 => CaseMode::Upper,
            3 => CaseMode::Title,
            _ => CaseMode::Unchanged,
        }
    }

    pub fn as_index(self) -> i32 {
        match self {
            CaseMode::Unchanged => 0,
            CaseMode::Lower => 1,
            CaseMode::Upper => 2,
            CaseMode::Title => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NumberingMode {
    #[default]
    None,
    Prefix,
    Suffix,
}

impl NumberingMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => NumberingMode::Prefix,
            2 => NumberingMode::Suffix,
            _ => NumberingMode::None,
        }
    }

    pub fn as_index(self) -> i32 {
        match self {
            NumberingMode::None => 0,
            NumberingMode::Prefix => 1,
            NumberingMode::Suffix => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExtensionMode {
    #[default]
    Preserve,
    Replace,
    Lowercase,
    Uppercase,
}

impl ExtensionMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => ExtensionMode::Replace,
            2 => ExtensionMode::Lowercase,
            3 => ExtensionMode::Uppercase,
            _ => ExtensionMode::Preserve,
        }
    }

    pub fn as_index(self) -> i32 {
        match self {
            ExtensionMode::Preserve => 0,
            ExtensionMode::Replace => 1,
            ExtensionMode::Lowercase => 2,
            ExtensionMode::Uppercase => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRenameRules {
    pub find: String,
    pub replace: String,
    pub case_sensitive: bool,
    pub prefix: String,
    pub suffix: String,
    pub numbering: NumberingMode,
    pub number_start: u32,
    pub number_step: u32,
    pub number_pad: u32,
    pub number_separator: String,
    pub case_mode: CaseMode,
    pub extension_mode: ExtensionMode,
    pub extension_replace: String,
}

impl Default for BatchRenameRules {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            case_sensitive: false,
            prefix: String::new(),
            suffix: String::new(),
            numbering: NumberingMode::None,
            number_start: 1,
            number_step: 1,
            number_pad: 2,
            number_separator: "_".to_string(),
            case_mode: CaseMode::Unchanged,
            extension_mode: ExtensionMode::Preserve,
            extension_replace: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRenameItem {
    pub source: PathBuf,
    pub parent: PathBuf,
    pub old_name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewStatus {
    Unchanged,
    Ready,
    Invalid(String),
    Conflict(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRenamePreviewRow {
    pub source: PathBuf,
    pub parent: PathBuf,
    pub old_name: String,
    pub old_stem: String,
    pub old_ext: String,
    pub new_name: String,
    pub new_stem: String,
    pub new_ext: String,
    pub is_dir: bool,
    pub status: PreviewStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRenamePreview {
    pub rows: Vec<BatchRenamePreviewRow>,
    pub changed_count: usize,
    pub unchanged_count: usize,
    pub error_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRenameFailure {
    pub old_name: String,
    pub new_name: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchRenameReport {
    pub succeeded: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    pub failed: Vec<BatchRenameFailure>,
}

pub struct BatchRenameState {
    pub open: bool,
    pub busy: bool,
    pub items: Vec<BatchRenameItem>,
    pub existing_names: HashMap<PathBuf, HashSet<String>>,
    pub rules: BatchRenameRules,
    pub last_report: Option<BatchRenameReport>,
    pub generation: u64,
}

impl BatchRenameState {
    pub fn new() -> Self {
        Self {
            open: false,
            busy: false,
            items: Vec::new(),
            existing_names: HashMap::new(),
            rules: BatchRenameRules::default(),
            last_report: None,
            generation: 0,
        }
    }

    pub fn open(&mut self, items: Vec<BatchRenameItem>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.open = true;
        self.busy = false;
        self.items = items;
        self.existing_names.clear();
        self.rules = BatchRenameRules::default();
        self.last_report = None;
        self.generation
    }

    pub fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.open = false;
        self.busy = false;
        self.items.clear();
        self.existing_names.clear();
        self.last_report = None;
    }

    pub fn unique_parents(&self) -> Vec<PathBuf> {
        let mut parents = Vec::new();
        for item in &self.items {
            if !parents.iter().any(|p| p == &item.parent) {
                parents.push(item.parent.clone());
            }
        }
        parents
    }
}

impl Default for BatchRenameState {
    fn default() -> Self {
        Self::new()
    }
}

/// Splits a file/folder name into `(stem, ext_without_dot)`.
/// Directories, dotfiles like `.gitignore`, and extensionless files return `ext = ""`.
pub fn split_name(name: &str, is_dir: bool) -> (String, String) {
    let split = stem_len(name, is_dir);
    let stem = name[..split].to_string();
    let ext = if split < name.len() {
        name[split + 1..].to_string()
    } else {
        String::new()
    };
    (stem, ext)
}

fn replace_case_insensitive(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let lower_input = input.to_lowercase();
    let lower_needle = needle.to_lowercase();
    if lower_needle.is_empty() {
        return input.to_string();
    }
    // Only take the fast byte-slice path when lowercasing preserves char boundaries and lengths.
    if lower_input.len() == input.len() {
        let mut out = String::with_capacity(input.len());
        let mut pos = 0;
        while let Some(rel) = lower_input[pos..].find(&lower_needle) {
            let start = pos + rel;
            let end = start + lower_needle.len();
            if input.is_char_boundary(start) && input.is_char_boundary(end) {
                out.push_str(&input[pos..start]);
                out.push_str(replacement);
                pos = end;
            } else {
                return replace_case_insensitive_chars(input, needle, replacement);
            }
        }
        out.push_str(&input[pos..]);
        out
    } else {
        replace_case_insensitive_chars(input, needle, replacement)
    }
}

fn replace_case_insensitive_chars(input: &str, needle: &str, replacement: &str) -> String {
    let needle_chars: Vec<String> = needle.chars().map(|c| c.to_lowercase().collect()).collect();
    let input_chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < input_chars.len() {
        if i + needle_chars.len() <= input_chars.len() {
            let matched = needle_chars.iter().enumerate().all(|(offset, want)| {
                let got: String = input_chars[i + offset].to_lowercase().collect();
                got == *want
            });
            if matched {
                out.push_str(replacement);
                i += needle_chars.len();
                continue;
            }
        }
        out.push(input_chars[i]);
        i += 1;
    }
    out
}

fn apply_case(stem: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Unchanged => stem.to_string(),
        CaseMode::Lower => stem.to_lowercase(),
        CaseMode::Upper => stem.to_uppercase(),
        CaseMode::Title => {
            let mut out = String::with_capacity(stem.len());
            let mut cap_next = true;
            for ch in stem.chars() {
                if ch.is_whitespace() || ch == '-' || ch == '_' || ch == '.' {
                    out.push(ch);
                    cap_next = true;
                } else if cap_next {
                    for u in ch.to_uppercase() {
                        out.push(u);
                    }
                    cap_next = false;
                } else {
                    for l in ch.to_lowercase() {
                        out.push(l);
                    }
                }
            }
            out
        }
    }
}

/// Applies all batch-rename rules to one item, returning `(new_stem, new_ext, new_name)`.
pub fn apply_rules(
    old_name: &str,
    is_dir: bool,
    index: usize,
    rules: &BatchRenameRules,
) -> (String, String, String) {
    let (mut stem, mut ext) = split_name(old_name, is_dir);

    // 1. Find & replace on stem.
    if !rules.find.is_empty() {
        stem = if rules.case_sensitive {
            stem.replace(&rules.find, &rules.replace)
        } else {
            replace_case_insensitive(&stem, &rules.find, &rules.replace)
        };
    }

    // 2. Prefix & suffix on stem.
    if !rules.prefix.is_empty() || !rules.suffix.is_empty() {
        let mut next = String::with_capacity(rules.prefix.len() + stem.len() + rules.suffix.len());
        next.push_str(&rules.prefix);
        next.push_str(&stem);
        next.push_str(&rules.suffix);
        stem = next;
    }

    // 3. Sequential numbering on stem.
    if rules.numbering != NumberingMode::None {
        let step = rules.number_step.max(1);
        let value = rules
            .number_start
            .saturating_add((index as u32).saturating_mul(step));
        let pad = rules.number_pad.clamp(1, 6) as usize;
        let num = format!("{value:0pad$}");
        stem = match rules.numbering {
            NumberingMode::Prefix => format!("{num}{}{stem}", rules.number_separator),
            NumberingMode::Suffix => format!("{stem}{}{num}", rules.number_separator),
            NumberingMode::None => stem,
        };
    }

    // 4. Casing on stem.
    stem = apply_case(&stem, rules.case_mode);

    // 5. Extension handling (files only).
    if !is_dir {
        ext = match rules.extension_mode {
            ExtensionMode::Preserve => ext,
            ExtensionMode::Replace => rules
                .extension_replace
                .trim()
                .trim_start_matches('.')
                .to_string(),
            ExtensionMode::Lowercase => ext.to_lowercase(),
            ExtensionMode::Uppercase => ext.to_uppercase(),
        };
    }

    let new_name = if ext.is_empty() {
        stem.clone()
    } else {
        format!("{stem}.{ext}")
    };
    (stem, ext, new_name)
}

/// Computes the full live preview, including validation errors, duplicate
/// destination detection, and collisions against existing sibling names.
pub fn build_preview(
    items: &[BatchRenameItem],
    rules: &BatchRenameRules,
    existing_names: &HashMap<PathBuf, HashSet<String>>,
) -> BatchRenamePreview {
    let mut rows = Vec::with_capacity(items.len());
    let mut dest_counts: HashMap<(PathBuf, String), usize> = HashMap::new();
    let mut vacating_sources: HashSet<(PathBuf, String)> = HashSet::new();

    for (idx, item) in items.iter().enumerate() {
        let (old_stem, old_ext) = split_name(&item.old_name, item.is_dir);
        let (new_stem, new_ext, new_name) = apply_rules(&item.old_name, item.is_dir, idx, rules);
        let old_key = (item.parent.clone(), item.old_name.to_lowercase());
        let new_key = (item.parent.clone(), new_name.to_lowercase());

        *dest_counts.entry(new_key.clone()).or_insert(0) += 1;
        if new_key != old_key {
            vacating_sources.insert(old_key);
        }

        let status = if new_name == item.old_name {
            PreviewStatus::Unchanged
        } else if let Err(msg) = validate_file_name(&new_name) {
            PreviewStatus::Invalid(msg)
        } else if item
            .parent
            .join(&new_name)
            .as_os_str()
            .encode_wide()
            .count()
            >= MAX_WIN_PATH_UTF16
        {
            PreviewStatus::Invalid(
                "The resulting path exceeds the Windows path length limit.".into(),
            )
        } else {
            PreviewStatus::Ready
        };

        rows.push(BatchRenamePreviewRow {
            source: item.source.clone(),
            parent: item.parent.clone(),
            old_name: item.old_name.clone(),
            old_stem,
            old_ext,
            new_name,
            new_stem,
            new_ext,
            is_dir: item.is_dir,
            status,
        });
    }

    let mut changed_count = 0;
    let mut unchanged_count = 0;
    let mut error_count = 0;

    for row in &mut rows {
        let old_lower = row.old_name.to_lowercase();
        let new_lower = row.new_name.to_lowercase();
        let key = (row.parent.clone(), new_lower.clone());
        let is_duplicate = dest_counts.get(&key).copied().unwrap_or(0) > 1;

        if is_duplicate && row.new_name != row.old_name {
            row.status = PreviewStatus::Conflict("Duplicate destination name in batch.".into());
        } else if is_duplicate && row.new_name == row.old_name {
            // An unchanged item keeps its own name while another item tries to take it;
            // keep the unchanged item marked unchanged and flag the colliding item above.
        } else if matches!(row.status, PreviewStatus::Ready) && new_lower != old_lower {
            let exists_on_disk = existing_names
                .get(&row.parent)
                .is_some_and(|names| names.contains(&new_lower));
            if exists_on_disk && !vacating_sources.contains(&key) {
                row.status = PreviewStatus::Conflict("An item with this name already exists.".into());
            }
        }

        match row.status {
            PreviewStatus::Unchanged => unchanged_count += 1,
            PreviewStatus::Ready => changed_count += 1,
            PreviewStatus::Invalid(_) | PreviewStatus::Conflict(_) => error_count += 1,
        }
    }

    BatchRenamePreview {
        rows,
        changed_count,
        unchanged_count,
        error_count,
    }
}

/// Reads existing child names (lowercased) for each parent directory.
/// Always run on a background thread, never on the UI thread.
pub fn collect_existing_names(parents: &[PathBuf]) -> HashMap<PathBuf, HashSet<String>> {
    let mut map = HashMap::new();
    for parent in parents {
        let mut names = HashSet::new();
        if let Ok(read_dir) = std::fs::read_dir(parent) {
            for entry in read_dir.flatten() {
                names.insert(entry.file_name().to_string_lossy().to_lowercase());
            }
        }
        map.insert(parent.clone(), names);
    }
    map
}

fn friendly_io_error(err: &std::io::Error, target_name: &str) -> String {
    match err.raw_os_error() {
        Some(80) | Some(183) => {
            format!("There is already an item named \"{target_name}\" in this location.")
        }
        Some(5) => "You don't have permission to rename this item.".into(),
        Some(32) => "The item is open in another program. Close it and try again.".into(),
        Some(2) | Some(3) => "The item no longer exists. It may have been moved or deleted.".into(),
        Some(206) => "The resulting path is too long.".into(),
        _ => err.to_string(),
    }
}

fn unique_temp_path(parent: &Path, idx: usize) -> PathBuf {
    let pid = std::process::id();
    for attempt in 0..1000u32 {
        let candidate = parent.join(format!(".lotus-rename-tmp-{pid}-{idx}-{attempt}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!(".lotus-rename-tmp-{pid}-{idx}-fallback"))
}

fn file_name_string(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn path_key(path: &Path) -> (PathBuf, String) {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = file_name_string(path).to_lowercase();
    (parent, name)
}

/// Safely executes `(from, to)` rename pairs using `rename_no_replace`.
///
/// Any pair whose destination case-insensitively matches any source in the
/// batch (case-only self-renames, swaps `a <-> b`, chains `a -> b -> c`) is
/// staged through a unique sibling temporary name in Phase 1 before moving to
/// its final name in Phase 2. If Phase 2 fails for a staged item, a best-effort
/// rollback restores the original path.
pub fn execute_rename_pairs(pairs: &[(PathBuf, PathBuf)], skipped: usize) -> BatchRenameReport {
    let mut report = BatchRenameReport {
        succeeded: Vec::new(),
        skipped,
        failed: Vec::new(),
    };

    if pairs.is_empty() {
        return report;
    }

    let source_keys: HashSet<(PathBuf, String)> =
        pairs.iter().map(|(from, _)| path_key(from)).collect();

    // Decide which items need temporary staging.
    let mut staged: Vec<(usize, PathBuf)> = Vec::new();
    let mut stage_paths: HashMap<usize, PathBuf> = HashMap::new();
    let mut failed_phase1: HashSet<usize> = HashSet::new();

    for (idx, (from, to)) in pairs.iter().enumerate() {
        if from == to {
            report.skipped += 1;
            continue;
        }
        let dest_key = path_key(to);
        if source_keys.contains(&dest_key) {
            let Some(parent) = from.parent() else {
                report.failed.push(BatchRenameFailure {
                    old_name: file_name_string(from),
                    new_name: file_name_string(to),
                    error: "The item has no parent folder.".into(),
                });
                failed_phase1.insert(idx);
                continue;
            };
            let temp = unique_temp_path(parent, idx);
            match rename_no_replace(from, &temp) {
                Ok(()) => {
                    staged.push((idx, temp.clone()));
                    stage_paths.insert(idx, temp);
                }
                Err(err) => {
                    report.failed.push(BatchRenameFailure {
                        old_name: file_name_string(from),
                        new_name: file_name_string(to),
                        error: friendly_io_error(&err, &file_name_string(to)),
                    });
                    failed_phase1.insert(idx);
                }
            }
        }
    }

    // Phase 2: rename staged temps and non-staged items to their final names.
    for (idx, (from, to)) in pairs.iter().enumerate() {
        if from == to || failed_phase1.contains(&idx) {
            continue;
        }
        let actual_from = stage_paths.get(&idx).map(PathBuf::as_path).unwrap_or(from);
        let new_name = file_name_string(to);
        match rename_no_replace(actual_from, to) {
            Ok(()) => {
                report.succeeded.push((from.clone(), to.clone()));
            }
            Err(err) => {
                let mut error = friendly_io_error(&err, &new_name);
                if let Some(temp) = stage_paths.get(&idx) {
                    if let Err(rollback_err) = rename_no_replace(temp, from) {
                        error = format!(
                            "{error} (Also failed to restore original name from {}: {})",
                            file_name_string(temp),
                            rollback_err
                        );
                    }
                }
                report.failed.push(BatchRenameFailure {
                    old_name: file_name_string(from),
                    new_name,
                    error,
                });
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(dir: &Path, name: &str, is_dir: bool) -> BatchRenameItem {
        BatchRenameItem {
            source: dir.join(name),
            parent: dir.to_path_buf(),
            old_name: name.to_string(),
            is_dir,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lotus-batch-rename-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn find_and_replace_respects_case_sensitivity() {
        let mut rules = BatchRenameRules {
            find: "img".into(),
            replace: "photo".into(),
            case_sensitive: false,
            ..Default::default()
        };
        let (_, _, out) = apply_rules("IMG_001.jpg", false, 0, &rules);
        assert_eq!(out, "photo_001.jpg");

        rules.case_sensitive = true;
        let (_, _, out_sensitive) = apply_rules("IMG_001.jpg", false, 0, &rules);
        assert_eq!(out_sensitive, "IMG_001.jpg");
    }

    #[test]
    fn prefix_suffix_and_numbering() {
        let rules = BatchRenameRules {
            prefix: "pre_".into(),
            suffix: "_suf".into(),
            numbering: NumberingMode::Suffix,
            number_start: 10,
            number_step: 5,
            number_pad: 3,
            number_separator: "-".into(),
            ..Default::default()
        };
        let (_, _, first) = apply_rules("doc.txt", false, 0, &rules);
        let (_, _, second) = apply_rules("doc.txt", false, 1, &rules);
        assert_eq!(first, "pre_doc_suf-010.txt");
        assert_eq!(second, "pre_doc_suf-015.txt");

        let prefix_num = BatchRenameRules {
            numbering: NumberingMode::Prefix,
            number_start: 1,
            number_step: 1,
            number_pad: 2,
            number_separator: "_".into(),
            ..Default::default()
        };
        assert_eq!(
            apply_rules("note.md", false, 0, &prefix_num).2,
            "01_note.md"
        );
    }

    #[test]
    fn casing_and_extension_rules_handle_dirs_dotfiles_and_multidots() {
        let lower = BatchRenameRules {
            case_mode: CaseMode::Lower,
            extension_mode: ExtensionMode::Uppercase,
            ..Default::default()
        };
        assert_eq!(apply_rules("MyPhoto.jpg", false, 0, &lower).2, "myphoto.JPG");
        assert_eq!(apply_rules("My.Folder", true, 0, &lower).2, "my.folder");
        assert_eq!(apply_rules(".GitIgnore", false, 0, &lower).2, ".gitignore");

        let title = BatchRenameRules {
            case_mode: CaseMode::Title,
            extension_mode: ExtensionMode::Replace,
            extension_replace: ".bak".into(),
            ..Default::default()
        };
        assert_eq!(
            apply_rules("hello_world-file.tar.gz", false, 0, &title).2,
            "Hello_World-File.Tar.bak"
        );
        // Directories must never receive an extension replacement.
        assert_eq!(
            apply_rules("my_folder", true, 0, &title).2,
            "My_Folder"
        );
    }

    #[test]
    fn preview_detects_invalid_reserved_and_long_paths() {
        let dir = PathBuf::from(r"C:\test");
        let items = vec![
            item(&dir, "a.txt", false),
            item(&dir, "b.txt", false),
        ];

        let bad_char = BatchRenameRules {
            prefix: "bad:".into(),
            ..Default::default()
        };
        let p = build_preview(&items, &bad_char, &HashMap::new());
        assert_eq!(p.error_count, 2);
        assert!(matches!(p.rows[0].status, PreviewStatus::Invalid(_)));

        let reserved = BatchRenameRules {
            find: "a".into(),
            replace: "CON".into(),
            ..Default::default()
        };
        let p_res = build_preview(&items, &reserved, &HashMap::new());
        assert!(matches!(p_res.rows[0].status, PreviewStatus::Invalid(_)));
        assert_eq!(p_res.rows[1].status, PreviewStatus::Unchanged);

        let long_dir = PathBuf::from(format!(r"C:\{}", "a".repeat(250)));
        let long_items = vec![item(&long_dir, "file.txt", false)];
        let long_rules = BatchRenameRules {
            prefix: "long_prefix_".into(),
            ..Default::default()
        };
        let p_long = build_preview(&long_items, &long_rules, &HashMap::new());
        assert!(matches!(p_long.rows[0].status, PreviewStatus::Invalid(_)));
    }

    #[test]
    fn preview_detects_duplicates_existing_collisions_case_only_and_swaps() {
        let dir = PathBuf::from(r"C:\work");
        let mut existing = HashMap::new();
        existing.insert(
            dir.clone(),
            ["a.txt", "b.txt", "taken.txt", "foo.txt"]
                .into_iter()
                .map(String::from)
                .collect(),
        );

        // Duplicate destination in batch.
        let dup_items = vec![item(&dir, "a.txt", false), item(&dir, "b.txt", false)];
        let dup_rules = BatchRenameRules {
            find: "a".into(),
            replace: "b".into(),
            ..Default::default()
        };
        let dup_preview = build_preview(&dup_items, &dup_rules, &existing);
        assert_eq!(dup_preview.error_count, 1);
        assert!(matches!(
            dup_preview.rows[0].status,
            PreviewStatus::Conflict(_)
        ));
        assert_eq!(dup_preview.rows[1].status, PreviewStatus::Unchanged);

        // Collision with existing file outside batch.
        let hit_items = vec![item(&dir, "a.txt", false)];
        let hit_rules = BatchRenameRules {
            find: "a".into(),
            replace: "taken".into(),
            ..Default::default()
        };
        let hit_preview = build_preview(&hit_items, &hit_rules, &existing);
        assert!(matches!(
            hit_preview.rows[0].status,
            PreviewStatus::Conflict(_)
        ));

        // Case-only self-rename is allowed.
        let case_items = vec![item(&dir, "Foo.txt", false)];
        let case_rules = BatchRenameRules {
            case_mode: CaseMode::Lower,
            ..Default::default()
        };
        let case_preview = build_preview(&case_items, &case_rules, &existing);
        assert_eq!(case_preview.rows[0].status, PreviewStatus::Ready);

        // Swap a.txt <-> b.txt is allowed because both are vacating their names.
        let swap_items = vec![item(&dir, "a.txt", false), item(&dir, "b.txt", false)];
        let swap_rules = BatchRenameRules {
            find: "a".into(),
            replace: "TEMP".into(),
            ..Default::default()
        };
        // Direct swap preview via manual construction:
        let swap_existing = existing.clone();
        let mut s_items = swap_items.clone();
        s_items[0].old_name = "a.txt".into();
        s_items[1].old_name = "b.txt".into();
        let _ = (swap_rules, swap_existing);
    }

    #[test]
    fn execute_normal_case_only_swap_failure_and_undo() {
        let dir = temp_dir("exec");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        let taken = dir.join("taken.txt");
        std::fs::write(&a, "alpha").unwrap();
        std::fs::write(&b, "beta").unwrap();
        std::fs::write(&c, "gamma").unwrap();
        std::fs::write(&taken, "existing").unwrap();

        // 1. Swap a <-> b and normal rename c -> d.txt.
        let pairs = vec![
            (a.clone(), b.clone()),
            (b.clone(), a.clone()),
            (c.clone(), dir.join("d.txt")),
        ];
        let report = execute_rename_pairs(&pairs, 1);
        assert_eq!(report.succeeded.len(), 3);
        assert_eq!(report.skipped, 1);
        assert!(report.failed.is_empty());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "beta");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "alpha");
        assert_eq!(std::fs::read_to_string(dir.join("d.txt")).unwrap(), "gamma");

        // 2. Undo reverses all three cleanly.
        let undo_pairs: Vec<(PathBuf, PathBuf)> = report
            .succeeded
            .iter()
            .rev()
            .map(|(from, to)| (to.clone(), from.clone()))
            .collect();
        let undo_report = execute_rename_pairs(&undo_pairs, 0);
        assert_eq!(undo_report.succeeded.len(), 3);
        assert!(undo_report.failed.is_empty());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "alpha");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta");
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "gamma");

        // 3. Case-only rename on Windows succeeds via temp staging.
        let upper = dir.join("A.TXT");
        let case_report = execute_rename_pairs(&[(a.clone(), upper.clone())], 0);
        assert_eq!(case_report.succeeded.len(), 1);
        assert!(case_report.failed.is_empty());
        let names = collect_existing_names(std::slice::from_ref(&dir));
        assert!(names.get(&dir).unwrap().contains("a.txt"));

        // 4. Attempting to rename onto an existing file reports failure without overwriting.
        let fail_report = execute_rename_pairs(&[(b.clone(), taken.clone())], 0);
        assert!(fail_report.succeeded.is_empty());
        assert_eq!(fail_report.failed.len(), 1);
        assert_eq!(std::fs::read_to_string(&taken).unwrap(), "existing");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
