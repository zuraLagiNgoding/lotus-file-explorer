//! Read-only Git status integration: fast `.git` marker detection, background
//! `git status --porcelain=v1 -z -b` queries (with `CREATE_NO_WINDOW`), pure
//! NUL-delimited parser, and directory status bubbling. No Slint types.

use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

/// Prevents a console window from flashing when running `git` on Windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Simplified per-item Git status shown in the file browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitFileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
}

impl GitFileStatus {
    /// Numeric code matching `FileItem.git-status` in Slint (`0` = none).
    pub fn ui_code(self) -> i32 {
        match self {
            GitFileStatus::Modified => 1,
            GitFileStatus::Added => 2,
            GitFileStatus::Deleted => 3,
            GitFileStatus::Renamed => 4,
            GitFileStatus::Untracked => 5,
            GitFileStatus::Conflict => 6,
        }
    }

    /// Higher value wins when bubbling child statuses up to parent folders.
    pub fn priority(self) -> u8 {
        match self {
            GitFileStatus::Untracked => 1,
            GitFileStatus::Renamed => 2,
            GitFileStatus::Deleted => 3,
            GitFileStatus::Added => 4,
            GitFileStatus::Modified => 5,
            GitFileStatus::Conflict => 6,
        }
    }
}

/// Repository-level summary displayed in the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitRepoSummary {
    pub repo_name: String,
    pub repo_root: PathBuf,
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub changed_files: usize,
}

impl GitRepoSummary {
    pub fn display_label(&self) -> String {
        let mut parts = Vec::with_capacity(4);
        if !self.repo_name.is_empty() {
            parts.push(self.repo_name.clone());
        }
        if !self.branch.is_empty() {
            parts.push(self.branch.clone());
        }
        if self.ahead > 0 || self.behind > 0 {
            let mut sync = Vec::new();
            if self.ahead > 0 {
                sync.push(format!("+{}", self.ahead));
            }
            if self.behind > 0 {
                sync.push(format!("-{}", self.behind));
            }
            parts.push(sync.join(" "));
        }
        if self.changed_files == 1 {
            parts.push("1 change".to_string());
        } else if self.changed_files > 1 {
            parts.push(format!("{} changes", self.changed_files));
        }
        parts.join(" • ")
    }
}

/// Snapshot of repository summary plus lowercased normalized path -> status map
/// (includes bubbled ancestor directories up to `repo_root`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitStatusSnapshot {
    pub summary: GitRepoSummary,
    statuses: HashMap<String, GitFileStatus>,
}

impl GitStatusSnapshot {
    pub fn status_for(&self, path: &Path) -> Option<GitFileStatus> {
        self.statuses.get(&path_lookup_key(path)).copied()
    }
}

/// Result of a Git status check for a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GitQueryResult {
    #[default]
    NotRepo,
    Ready(Arc<GitStatusSnapshot>),
    Unavailable(String),
}

/// Normalized, case-insensitive lookup key for Windows paths.
pub fn path_lookup_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let normalized = raw.replace('/', "\\");
    let stripped = normalized.trim_end_matches('\\');
    if stripped.len() == 2 && stripped.as_bytes().get(1) == Some(&b':') {
        format!("{}\\", stripped.to_lowercase())
    } else {
        stripped.to_lowercase()
    }
}

/// Walks upward from `dir` looking for the nearest `.git` directory (normal repo)
/// or `.git` file (linked worktree / submodule). Returns `None` for non-Git
/// folders so no `git` process is ever launched for them.
pub fn find_repo_marker(dir: &Path) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// Queries Git status for `dir`. Safe to call on a background thread only.
pub fn query_git_status(dir: &Path) -> GitQueryResult {
    let Some(repo_root) = find_repo_marker(dir) else {
        return GitQueryResult::NotRepo;
    };

    let output = Command::new("git")
        .args([
            "--no-optional-locks",
            "-C",
            &dir.to_string_lossy(),
            "status",
            "--porcelain=v1",
            "-z",
            "-b",
            "--untracked-files=normal",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let output = match output {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return GitQueryResult::Unavailable("Git not installed".to_string());
        }
        Err(err) => {
            return GitQueryResult::Unavailable(format!("Git unavailable: {err}"));
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("Unable to read Git status");
        let concise = if first_line.len() > 72 {
            format!("{}…", &first_line[..72])
        } else {
            first_line.to_string()
        };
        return GitQueryResult::Unavailable(concise);
    }

    let snapshot = parse_porcelain_v1_z(&repo_root, &output.stdout);
    GitQueryResult::Ready(Arc::new(snapshot))
}

fn parse_branch_header(header: &str) -> (String, u32, u32) {
    let body = header.strip_prefix("## ").unwrap_or(header).trim();

    if body.starts_with("HEAD (no branch)") {
        return ("detached HEAD".to_string(), 0, 0);
    }
    if let Some(branch) = body.strip_prefix("No commits yet on ") {
        return (branch.trim().to_string(), 0, 0);
    }
    if let Some(branch) = body.strip_prefix("Initial commit on ") {
        return (branch.trim().to_string(), 0, 0);
    }

    let (branch_part, rest) = match body.find("...") {
        Some(idx) => (&body[..idx], Some(&body[idx + 3..])),
        None => (body, None),
    };
    let branch = branch_part.trim().to_string();

    let mut ahead = 0u32;
    let mut behind = 0u32;
    if let Some(tracking) = rest {
        if let Some(start) = tracking.rfind('[') {
            if let Some(end) = tracking[start..].find(']') {
                let bracket = &tracking[start + 1..start + end];
                for part in bracket.split(',') {
                    let part = part.trim();
                    if let Some(n) = part.strip_prefix("ahead ") {
                        ahead = n.trim().parse().unwrap_or(0);
                    } else if let Some(n) = part.strip_prefix("behind ") {
                        behind = n.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
    }

    (branch, ahead, behind)
}

fn classify_xy(x: char, y: char) -> Option<GitFileStatus> {
    match (x, y) {
        ('?', '?') => Some(GitFileStatus::Untracked),
        ('!', '!') => None,
        // Unmerged / conflict states.
        ('U', _) | (_, 'U') | ('D', 'D') | ('A', 'A') => Some(GitFileStatus::Conflict),
        ('R', _) | (_, 'R') => Some(GitFileStatus::Renamed),
        ('D', _) | (_, 'D') => Some(GitFileStatus::Deleted),
        ('A', _) | (_, 'A') => Some(GitFileStatus::Added),
        ('M', _) | (_, 'M') | ('T', _) | (_, 'T') | ('C', _) | (_, 'C') => {
            Some(GitFileStatus::Modified)
        }
        _ => None,
    }
}

fn insert_with_bubble(
    statuses: &mut HashMap<String, GitFileStatus>,
    repo_root_key: &str,
    full_path: &Path,
    status: GitFileStatus,
) {
    let key = path_lookup_key(full_path);
    statuses
        .entry(key)
        .and_modify(|existing| {
            if status.priority() > existing.priority() {
                *existing = status;
            }
        })
        .or_insert(status);

    let mut parent = full_path.parent();
    while let Some(dir) = parent {
        let dir_key = path_lookup_key(dir);
        if dir_key == repo_root_key {
            break;
        }
        statuses
            .entry(dir_key)
            .and_modify(|existing| {
                if status.priority() > existing.priority() {
                    *existing = status;
                }
            })
            .or_insert(status);
        parent = dir.parent();
    }
}

/// Parses `git status --porcelain=v1 -z -b` output into a [`GitStatusSnapshot`].
pub fn parse_porcelain_v1_z(repo_root: &Path, bytes: &[u8]) -> GitStatusSnapshot {
    let repo_name = repo_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo_root.to_string_lossy().into_owned());
    let repo_root_key = path_lookup_key(repo_root);

    let mut branch = String::new();
    let mut ahead = 0u32;
    let mut behind = 0u32;
    let mut changed_files = 0usize;
    let mut statuses: HashMap<String, GitFileStatus> = HashMap::new();

    let records: Vec<&[u8]> = bytes.split(|&b| b == 0).filter(|r| !r.is_empty()).collect();
    let mut i = 0usize;
    while i < records.len() {
        let rec = String::from_utf8_lossy(records[i]);
        i += 1;

        if rec.starts_with("## ") {
            let (b, a, bh) = parse_branch_header(&rec);
            branch = b;
            ahead = a;
            behind = bh;
            continue;
        }

        if rec.len() < 4 || rec.as_bytes()[2] != b' ' {
            continue;
        }
        let mut chars = rec.chars();
        let Some(x) = chars.next() else { continue };
        let Some(y) = chars.next() else { continue };
        let rel_path = &rec[3..];

        // Renames and copies carry an extra NUL-terminated original path record.
        if x == 'R' || y == 'R' || x == 'C' || y == 'C' {
            i = i.saturating_add(1);
        }

        let Some(status) = classify_xy(x, y) else {
            continue;
        };
        let full_path = repo_root.join(rel_path.replace('/', "\\"));
        changed_files += 1;
        insert_with_bubble(&mut statuses, &repo_root_key, &full_path, status);
    }

    GitStatusSnapshot {
        summary: GitRepoSummary {
            repo_name,
            repo_root: repo_root.to_path_buf(),
            branch,
            ahead,
            behind,
            changed_files,
        },
        statuses,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lotus-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_normal_worktree_and_nested_repo_markers() {
        let root = temp_dir("markers");
        let non_git = root.join("plain");
        std::fs::create_dir_all(&non_git).unwrap();
        assert_eq!(find_repo_marker(&non_git), None);

        let outer = root.join("outer");
        let outer_sub = outer.join("src");
        std::fs::create_dir_all(outer.join(".git")).unwrap();
        std::fs::create_dir_all(&outer_sub).unwrap();
        assert_eq!(find_repo_marker(&outer), Some(outer.clone()));
        assert_eq!(find_repo_marker(&outer_sub), Some(outer.clone()));

        // Nested repo with a `.git` file (worktree/submodule style).
        let nested = outer.join("vendor").join("sub");
        let nested_deep = nested.join("lib");
        std::fs::create_dir_all(&nested_deep).unwrap();
        std::fs::write(nested.join(".git"), "gitdir: ../.git/modules/sub\n").unwrap();
        assert_eq!(find_repo_marker(&nested_deep), Some(nested));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parses_branch_headers_statuses_renames_and_folder_bubbling() {
        let root = PathBuf::from(r"C:\Repos\lotus");
        let mut raw = Vec::new();
        for rec in [
            "## main...origin/main [ahead 2, behind 1]",
            " M src/main.rs",
            "A  src/new file.rs",
            "D  old.txt",
            "R  renamed.rs",
            "original.rs",
            "?? untracked/café.txt",
            "UU src/conflict/a.rs",
        ] {
            raw.extend_from_slice(rec.as_bytes());
            raw.push(0);
        }

        let snap = parse_porcelain_v1_z(&root, &raw);
        assert_eq!(snap.summary.repo_name, "lotus");
        assert_eq!(snap.summary.branch, "main");
        assert_eq!(snap.summary.ahead, 2);
        assert_eq!(snap.summary.behind, 1);
        assert_eq!(snap.summary.changed_files, 6);
        assert_eq!(
            snap.summary.display_label(),
            "lotus • main • +2 -1 • 6 changes"
        );

        assert_eq!(
            snap.status_for(&root.join(r"src\main.rs")),
            Some(GitFileStatus::Modified)
        );
        assert_eq!(
            snap.status_for(&root.join(r"src\new file.rs")),
            Some(GitFileStatus::Added)
        );
        assert_eq!(
            snap.status_for(&root.join("old.txt")),
            Some(GitFileStatus::Deleted)
        );
        assert_eq!(
            snap.status_for(&root.join("renamed.rs")),
            Some(GitFileStatus::Renamed)
        );
        assert_eq!(
            snap.status_for(&root.join(r"untracked\café.txt")),
            Some(GitFileStatus::Untracked)
        );
        // Folder bubbling picks highest priority: Conflict > Modified > Added > Untracked.
        assert_eq!(
            snap.status_for(&root.join(r"src\conflict")),
            Some(GitFileStatus::Conflict)
        );
        assert_eq!(
            snap.status_for(&root.join("src")),
            Some(GitFileStatus::Conflict)
        );
        assert_eq!(
            snap.status_for(&root.join("untracked")),
            Some(GitFileStatus::Untracked)
        );

        // Unborn and detached HEAD headers.
        let unborn = parse_porcelain_v1_z(&root, b"## No commits yet on develop\0");
        assert_eq!(unborn.summary.branch, "develop");
        assert_eq!(unborn.summary.display_label(), "lotus • develop");

        let detached = parse_porcelain_v1_z(&root, b"## HEAD (no branch)\0");
        assert_eq!(detached.summary.branch, "detached HEAD");
    }

    #[test]
    fn live_git_status_integration() {
        let git_available = Command::new("git")
            .arg("--version")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|o| o.status.success());
        if !git_available {
            return;
        }

        let dir = temp_dir("live");
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };

        // Before init: NotRepo.
        assert_eq!(query_git_status(&dir), GitQueryResult::NotRepo);

        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Lotus Test"]);

        std::fs::write(dir.join("tracked.txt"), "hello").unwrap();
        std::fs::write(dir.join("untracked.txt"), "new").unwrap();
        run(&["add", "tracked.txt"]);
        run(&["commit", "-m", "initial"]);

        std::fs::write(dir.join("tracked.txt"), "modified").unwrap();
        std::fs::write(dir.join("staged.txt"), "added").unwrap();
        run(&["add", "staged.txt"]);

        let GitQueryResult::Ready(snap) = query_git_status(&dir) else {
            panic!("expected Ready git status");
        };
        assert_eq!(snap.summary.branch, "main");
        assert_eq!(
            snap.status_for(&dir.join("tracked.txt")),
            Some(GitFileStatus::Modified)
        );
        assert_eq!(
            snap.status_for(&dir.join("staged.txt")),
            Some(GitFileStatus::Added)
        );
        assert_eq!(
            snap.status_for(&dir.join("untracked.txt")),
            Some(GitFileStatus::Untracked)
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
