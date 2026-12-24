//! Path prompt logic: lexical path resolution, completion parsing, state
//! machine, and background folder enumeration / target verification.
//! Pure Rust only (no Slint types).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::fs_scan::CancelToken;

pub const MAX_SCAN_CANDIDATES: usize = 5_000;
pub const MAX_UI_CANDIDATES: usize = 100;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const RELATIVE_REQUIRES_FOLDER: &str =
    "Relative paths require an open folder. Enter a full path like C:/...";

/// Candidate source: matching folders from disk or previously visited paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateKind {
    Folder,
    History,
    #[allow(dead_code)]
    Drive,
}

/// Matching strategy for folder suggestions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode {
    Prefix,
    Fuzzy,
}

/// Phase 2 hook: parsed action on Enter (Navigate in Phase 1; Commands in Phase 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptAction {
    Navigate(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub kind: CandidateKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletionRequest {
    /// Input is a bare drive letter like "E:" -> verify drive exists and complete to "E:/".
    DriveRoot { letter: char },
    /// Input ends with "." or ".." -> immediately complete by appending "/".
    DotSegment { completed: String },
    /// Enumerate direct subfolders of `search_dir` matching `segment_prefix`.
    Directory {
        search_dir: PathBuf,
        display_prefix: String,
        segment_prefix: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptStatus {
    Idle,
    NoMatches,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionSession {
    pub display_prefix: String,
    pub candidates: Vec<Candidate>,
    pub selected_index: Option<usize>,
    pub total_matches: usize,
}

pub struct PathPromptState {
    pub open: bool,
    pub input: String,
    pub generation: u64,
    pub cancel: CancelToken,
    pub completion: Option<CompletionSession>,
    pub status: PromptStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanOutcome {
    Cancelled,
    Matches {
        candidates: Vec<Candidate>,
        total_matches: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifiedTarget {
    Directory(PathBuf),
    File { parent: PathBuf, file: PathBuf },
}

impl PathPromptState {
    pub fn new() -> Self {
        Self {
            open: false,
            input: String::new(),
            generation: 0,
            cancel: CancelToken::default(),
            completion: None,
            status: PromptStatus::Idle,
        }
    }

    pub fn open(&mut self) {
        self.open = true;
        self.input.clear();
        self.completion = None;
        self.status = PromptStatus::Idle;
        self.generation = self.generation.wrapping_add(1);
        self.cancel.cancel();
        self.cancel = CancelToken::default();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.completion = None;
        self.status = PromptStatus::Idle;
        self.generation = self.generation.wrapping_add(1);
        self.cancel.cancel();
        self.cancel = CancelToken::default();
    }

    pub fn set_user_input(&mut self, text: String) {
        self.input = text;
        self.completion = None;
        self.status = PromptStatus::Idle;
        self.generation = self.generation.wrapping_add(1);
        self.cancel.cancel();
        self.cancel = CancelToken::default();
    }

    pub fn apply_ctrl_backspace(&mut self) -> String {
        let next = delete_last_segment(&self.input);
        self.set_user_input(next.clone());
        next
    }

    pub fn begin_async(&mut self) -> (u64, CancelToken) {
        self.cancel.cancel();
        self.cancel = CancelToken::default();
        self.generation = self.generation.wrapping_add(1);
        (self.generation, self.cancel.clone())
    }

    pub fn cycle_completion(&mut self, backward: bool) -> Option<String> {
        let session = self.completion.as_mut()?;
        let len = session.candidates.len().min(MAX_UI_CANDIDATES);
        if len == 0 {
            return None;
        }
        let next = match (session.selected_index, backward) {
            (None, false) => 0,
            (None, true) => len - 1,
            (Some(i), false) => (i + 1) % len,
            (Some(i), true) => (i + len - 1) % len,
        };
        session.selected_index = Some(next);
        let next_input = candidate_input(&session.display_prefix, &session.candidates[next]);
        self.input = next_input;
        Some(self.input.clone())
    }

    /// Shows matching folders while typing without rewriting the user's input.
    pub fn apply_suggestions(
        &mut self,
        display_prefix: String,
        candidates: Vec<Candidate>,
        total_matches: usize,
    ) {
        if candidates.is_empty() {
            self.completion = None;
            self.status = PromptStatus::NoMatches;
            return;
        }
        self.status = PromptStatus::Idle;
        self.completion = Some(CompletionSession {
            display_prefix,
            candidates,
            selected_index: None,
            total_matches,
        });
    }

    /// Extends the input to the candidates' common prefix when it adds
    /// characters beyond what is already typed.
    pub fn complete_longest_common_prefix(&mut self) -> Option<String> {
        let session = self.completion.as_ref()?;
        if session.candidates.len() <= 1 || session.candidates[0].kind == CandidateKind::History {
            return None;
        }
        let lcp = longest_common_prefix_ci(&session.candidates);
        if lcp.chars().count() <= last_segment(&self.input).chars().count() {
            return None;
        }
        self.input = format!("{}{}", session.display_prefix, lcp);
        Some(self.input.clone())
    }

    pub fn apply_completion_results(
        &mut self,
        display_prefix: String,
        candidates: Vec<Candidate>,
        total_matches: usize,
    ) -> Option<String> {
        if candidates.is_empty() {
            self.completion = None;
            self.status = PromptStatus::NoMatches;
            return None;
        }
        if candidates.len() == 1 {
            self.input = candidate_input(&display_prefix, &candidates[0]);
            self.completion = None;
            self.status = PromptStatus::Idle;
            return Some(self.input.clone());
        }
        let lcp = longest_common_prefix_ci(&candidates);
        let extends = lcp.chars().count() > last_segment(&self.input).chars().count();
        if extends {
            self.input = format!("{display_prefix}{lcp}");
        }
        self.status = PromptStatus::Idle;
        self.completion = Some(CompletionSession {
            display_prefix,
            candidates,
            selected_index: None,
            total_matches,
        });
        extends.then(|| self.input.clone())
    }

    pub fn select_candidate(&mut self, index: usize) -> Option<String> {
        let session = self.completion.as_ref()?;
        let candidate = session.candidates.get(index)?;
        self.input = candidate_input(&session.display_prefix, candidate);
        self.completion = None;
        self.status = PromptStatus::Idle;
        Some(self.input.clone())
    }

    /// Grey inline suffix for the top folder suggestion when it extends the
    /// current last path segment.
    pub fn ghost_text(&self) -> String {
        let Some(session) = &self.completion else {
            return String::new();
        };
        if session.selected_index.is_some() {
            return String::new();
        }
        let Some(first) = session.candidates.first() else {
            return String::new();
        };
        if first.kind != CandidateKind::Folder {
            return String::new();
        }
        let Some(rest) = strip_prefix_ci(&first.name, last_segment(&self.input)) else {
            return String::new();
        };
        format!("{rest}/")
    }
}

fn last_segment(input: &str) -> &str {
    input.rsplit(['/', '\\']).next().unwrap_or("")
}

fn candidate_input(display_prefix: &str, candidate: &Candidate) -> String {
    match candidate.kind {
        CandidateKind::History => candidate.name.clone(),
        CandidateKind::Folder | CandidateKind::Drive => {
            format!("{display_prefix}{}/", candidate.name)
        }
    }
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut rest = text.char_indices();
    for pc in prefix.chars() {
        let (_, tc) = rest.next()?;
        if !tc.to_lowercase().eq(pc.to_lowercase()) {
            return None;
        }
    }
    Some(&text[rest.next().map(|(idx, _)| idx).unwrap_or(text.len())..])
}

pub fn history_candidates(paths: &[PathBuf]) -> Vec<Candidate> {
    paths
        .iter()
        .map(|path| Candidate {
            name: path.to_string_lossy().replace('\\', "/"),
            kind: CandidateKind::History,
        })
        .collect()
}

fn has_drive_prefix(s: &str) -> bool {
    s.len() >= 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':'
}

fn lexical_clean(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("\\\\") {
        let mut parts = rest.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        let mut stack: Vec<&str> = Vec::new();
        for comp in parts {
            match comp {
                "" | "." => {}
                ".." => {
                    stack.pop();
                }
                other => stack.push(other),
            }
        }
        let mut out = format!("\\\\{server}");
        if !share.is_empty() {
            out.push('\\');
            out.push_str(share);
        }
        for comp in stack {
            out.push('\\');
            out.push_str(comp);
        }
        return out;
    }
    if has_drive_prefix(s) {
        let letter = s[..1].to_ascii_uppercase();
        let mut stack: Vec<&str> = Vec::new();
        for comp in s[2..].split('\\') {
            match comp {
                "" | "." => {}
                ".." => {
                    stack.pop();
                }
                other => stack.push(other),
            }
        }
        let mut out = format!("{letter}:\\");
        out.push_str(&stack.join("\\"));
        return out;
    }
    let rooted = s.starts_with('\\');
    let mut stack: Vec<&str> = Vec::new();
    for comp in s.split('\\') {
        match comp {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    let mut out = if rooted {
        "\\".to_string()
    } else {
        String::new()
    };
    out.push_str(&stack.join("\\"));
    out
}

pub fn resolve_path(raw: &str, base_dir: Option<&Path>) -> Result<PathBuf, String> {
    let replaced = raw.replace('/', "\\");
    let s = replaced.as_str();
    let cleaned = if has_drive_prefix(s) {
        let letter = s[..1].to_ascii_uppercase();
        let rest = &s[2..];
        let normalized = if rest.is_empty() {
            format!("{letter}:\\")
        } else if rest.starts_with('\\') {
            format!("{letter}:{rest}")
        } else {
            format!("{letter}:\\{rest}")
        };
        lexical_clean(&normalized)
    } else if s.starts_with("\\\\") {
        lexical_clean(s)
    } else if let Some(rest) = s.strip_prefix('\\') {
        let Some(base) = base_dir else {
            return Err(RELATIVE_REQUIRES_FOLDER.into());
        };
        let base_text = base.to_string_lossy().replace('/', "\\");
        if !has_drive_prefix(&base_text) {
            return Err(
                "Root-relative paths require an open folder on a drive. Enter a full path like C:/..."
                    .into(),
            );
        }
        let letter = base_text[..1].to_ascii_uppercase();
        lexical_clean(&format!("{letter}:\\{rest}"))
    } else {
        let Some(base) = base_dir else {
            return Err(RELATIVE_REQUIRES_FOLDER.into());
        };
        let base_text = base.to_string_lossy().replace('/', "\\");
        let base_trimmed = base_text.trim_end_matches('\\');
        let joined = if s.is_empty() {
            base_text.clone()
        } else {
            format!("{base_trimmed}\\{s}")
        };
        lexical_clean(&joined)
    };
    Ok(crate::location::normalize(Path::new(&cleaned)))
}

pub fn parse_completion_request(
    input: &str,
    base_dir: Option<&Path>,
) -> Result<CompletionRequest, String> {
    let trimmed_start = input.trim_start();
    let starts_absolute = has_drive_prefix(trimmed_start) || trimmed_start.starts_with('\\');
    let s = if starts_absolute {
        trimmed_start
    } else {
        input
    };

    if s.is_empty() {
        return match base_dir {
            Some(dir) => Ok(CompletionRequest::Directory {
                search_dir: dir.to_path_buf(),
                display_prefix: String::new(),
                segment_prefix: String::new(),
            }),
            None => Err(RELATIVE_REQUIRES_FOLDER.into()),
        };
    }

    if s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
        return Ok(CompletionRequest::DriveRoot {
            letter: s[..1].to_ascii_uppercase().chars().next().unwrap(),
        });
    }

    if let Some(idx) = s.rfind(['/', '\\']) {
        let parent_raw = &s[..idx];
        let seg_prefix = &s[idx + 1..];
        let mut display_prefix = parent_raw.replace('\\', "/");
        if has_drive_prefix(&display_prefix) {
            let upper = display_prefix[..1].to_ascii_uppercase();
            display_prefix.replace_range(..1, &upper);
        }
        if !display_prefix.ends_with('/') {
            display_prefix.push('/');
        }
        if seg_prefix == "." || seg_prefix == ".." {
            return Ok(CompletionRequest::DotSegment {
                completed: format!("{display_prefix}{seg_prefix}/"),
            });
        }
        let parent_for_resolve = if parent_raw.is_empty() {
            "\\"
        } else {
            parent_raw
        };
        let search_dir = resolve_path(parent_for_resolve, base_dir)?;
        return Ok(CompletionRequest::Directory {
            search_dir,
            display_prefix,
            segment_prefix: seg_prefix.to_string(),
        });
    }

    if has_drive_prefix(s) {
        let letter = s[..1].to_ascii_uppercase().chars().next().unwrap();
        let seg_prefix = &s[2..];
        let display_prefix = format!("{letter}:/");
        if seg_prefix == "." || seg_prefix == ".." {
            return Ok(CompletionRequest::DotSegment {
                completed: format!("{display_prefix}{seg_prefix}/"),
            });
        }
        return Ok(CompletionRequest::Directory {
            search_dir: PathBuf::from(format!("{letter}:\\")),
            display_prefix,
            segment_prefix: seg_prefix.to_string(),
        });
    }

    if s == "." || s == ".." {
        return Ok(CompletionRequest::DotSegment {
            completed: format!("{s}/"),
        });
    }
    let Some(dir) = base_dir else {
        return Err(RELATIVE_REQUIRES_FOLDER.into());
    };
    Ok(CompletionRequest::Directory {
        search_dir: dir.to_path_buf(),
        display_prefix: String::new(),
        segment_prefix: s.to_string(),
    })
}

pub fn parse_submit_action(
    input: &str,
    base_dir: Option<&Path>,
) -> Result<Option<PromptAction>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let unquoted = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    Ok(Some(PromptAction::Navigate(resolve_path(
        unquoted, base_dir,
    )?)))
}

pub fn delete_last_segment(input: &str) -> String {
    let trimmed = input.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => trimmed[..=idx].to_string(),
        None => String::new(),
    }
}

pub fn longest_common_prefix_ci(candidates: &[Candidate]) -> String {
    let Some(first) = candidates.first() else {
        return String::new();
    };
    let mut others: Vec<std::str::Chars<'_>> =
        candidates[1..].iter().map(|c| c.name.chars()).collect();
    let mut end = 0usize;
    'chars: for ch in first.name.chars() {
        let lower: Vec<char> = ch.to_lowercase().collect();
        for other in &mut others {
            match other.next() {
                Some(oc) if oc.to_lowercase().eq(lower.iter().copied()) => {}
                _ => break 'chars,
            }
        }
        end += ch.len_utf8();
    }
    first.name[..end].to_string()
}

pub fn drive_exists(letter: char) -> bool {
    let upper = letter.to_ascii_uppercase();
    let root = PathBuf::from(format!("{upper}:\\"));
    std::fs::metadata(root).is_ok()
}

fn is_fuzzy_boundary(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '-' | '_' | '.' | '(' | ')' | '[' | ']' | '+' | '&' | ','
    )
}

/// Case-insensitive fuzzy score: prefix > word-boundary substring > substring >
/// in-order subsequence. Returns `None` when the query does not match.
pub fn fuzzy_match_score(name: &str, query: &str) -> Option<i32> {
    let q = query.to_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let n = name.to_lowercase();
    if let Some(pos) = n.find(&q) {
        let before = n[..pos].chars().next_back();
        let base = if pos == 0 {
            10_000
        } else if before.is_some_and(is_fuzzy_boundary) {
            7_000
        } else {
            4_000
        };
        let pos_chars = n[..pos].chars().count() as i32;
        let len_chars = n.chars().count() as i32;
        return Some((base - pos_chars - len_chars).max(1));
    }

    let mut query_chars = q.chars().peekable();
    let mut score = 1_000i32;
    let mut prev_idx: Option<usize> = None;
    let mut prev_ch: Option<char> = None;
    for (idx, ch) in n.chars().enumerate() {
        if query_chars.peek().copied() != Some(ch) {
            prev_ch = Some(ch);
            continue;
        }
        query_chars.next();
        score += 25;
        if idx == 0 || prev_ch.is_some_and(is_fuzzy_boundary) {
            score += 20;
        }
        if let Some(prev) = prev_idx {
            if idx == prev + 1 {
                score += 30;
            } else {
                score -= (idx - prev - 1).min(30) as i32;
            }
        }
        prev_idx = Some(idx);
        prev_ch = Some(ch);
    }
    if query_chars.peek().is_none() {
        Some(score.max(1))
    } else {
        None
    }
}

fn name_matches_prefix(
    name_utf16: &[u16],
    prefix: &str,
    prefix_ascii: bool,
    prefix_lower: &str,
    prefix_bytes: &[u8],
) -> bool {
    if prefix.is_empty() {
        return true;
    }
    if prefix_ascii
        && name_utf16.len() >= prefix_bytes.len()
        && name_utf16[..prefix_bytes.len()]
            .iter()
            .all(|&unit| unit < 128)
    {
        return name_utf16[..prefix_bytes.len()]
            .iter()
            .zip(prefix_bytes)
            .all(|(&unit, &byte)| (unit as u8).eq_ignore_ascii_case(&byte));
    }
    let name = String::from_utf16_lossy(name_utf16);
    name.to_lowercase().starts_with(prefix_lower)
}

pub fn scan_matching_dirs(
    dir: &Path,
    prefix: &str,
    mode: MatchMode,
    cancel: &AtomicBool,
) -> Result<ScanOutcome, String> {
    let prefix_ascii = prefix.is_ascii();
    let prefix_lower = prefix.to_lowercase();
    let prefix_bytes = prefix.as_bytes();
    let mut matches: Vec<(i32, Candidate)> = Vec::new();
    let mut total_matches = 0usize;
    let mut steps = 0usize;
    let mut cancelled = cancel.load(Ordering::Relaxed);

    if !cancelled {
        let result = crate::win::fs::for_each_dir_entry(dir, |entry| {
            if steps & 255 == 0 && cancel.load(Ordering::Relaxed) {
                cancelled = true;
                return false;
            }
            steps += 1;
            if entry.attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return true;
            }
            match mode {
                MatchMode::Prefix => {
                    if !name_matches_prefix(
                        entry.name_utf16,
                        prefix,
                        prefix_ascii,
                        &prefix_lower,
                        prefix_bytes,
                    ) {
                        return true;
                    }
                    total_matches += 1;
                    if matches.len() < MAX_SCAN_CANDIDATES {
                        matches.push((
                            0,
                            Candidate {
                                name: String::from_utf16_lossy(entry.name_utf16),
                                kind: CandidateKind::Folder,
                            },
                        ));
                    }
                }
                MatchMode::Fuzzy => {
                    let name = String::from_utf16_lossy(entry.name_utf16);
                    let Some(score) = fuzzy_match_score(&name, prefix) else {
                        return true;
                    };
                    total_matches += 1;
                    if matches.len() < MAX_SCAN_CANDIDATES {
                        matches.push((
                            score,
                            Candidate {
                                name,
                                kind: CandidateKind::Folder,
                            },
                        ));
                    }
                }
            }
            true
        });
        result.map_err(|e| crate::fs_scan::describe_error(dir, &e))?;
    }

    if cancelled || cancel.load(Ordering::Relaxed) {
        return Ok(ScanOutcome::Cancelled);
    }
    matches.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| crate::format::natural_cmp(&a.name, &b.name))
    });
    let candidates = matches
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect();
    Ok(ScanOutcome::Matches {
        candidates,
        total_matches,
    })
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canon) => crate::location::normalize(&strip_verbatim_prefix(canon)),
        Err(_) => crate::location::normalize(path),
    }
}

pub fn verify_target_path(path: &Path) -> Result<VerifiedTarget, String> {
    let meta = std::fs::metadata(path).map_err(|e| crate::fs_scan::describe_error(path, &e))?;
    if meta.is_dir() {
        drop(std::fs::read_dir(path).map_err(|e| crate::fs_scan::describe_error(path, &e))?);
        return Ok(VerifiedTarget::Directory(canonical_or_normalized(path)));
    }
    if meta.is_file() {
        let file = canonical_or_normalized(path);
        let parent = file
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("\"{}\" has no parent folder.", file.display()))?;
        drop(std::fs::read_dir(&parent).map_err(|e| crate::fs_scan::describe_error(&parent, &e))?);
        return Ok(VerifiedTarget::File { parent, file });
    }
    Err(format!("\"{}\" is not a folder or file.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(name: &str) -> Candidate {
        Candidate {
            name: name.to_string(),
            kind: CandidateKind::Folder,
        }
    }

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lotus-path-prompt-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_completion_requests() {
        assert_eq!(
            parse_completion_request("e:", None),
            Ok(CompletionRequest::DriveRoot { letter: 'E' })
        );
        assert_eq!(
            parse_completion_request("E:File", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\"),
                display_prefix: "E:/".into(),
                segment_prefix: "File".into(),
            })
        );
        assert_eq!(
            parse_completion_request("E:/File Azis/", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\File Azis"),
                display_prefix: "E:/File Azis/".into(),
                segment_prefix: String::new(),
            })
        );
        assert_eq!(
            parse_completion_request("E:/File Azis/Cod", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\File Azis"),
                display_prefix: "E:/File Azis/".into(),
                segment_prefix: "Cod".into(),
            })
        );
        assert_eq!(
            parse_completion_request(r"E:\File\Cod", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\File"),
                display_prefix: "E:/File/".into(),
                segment_prefix: "Cod".into(),
            })
        );
        assert_eq!(
            parse_completion_request("E:/File ", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\"),
                display_prefix: "E:/".into(),
                segment_prefix: "File ".into(),
            })
        );
        assert_eq!(
            parse_completion_request("e:/File Azis/Cod", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\File Azis"),
                display_prefix: "E:/File Azis/".into(),
                segment_prefix: "Cod".into(),
            })
        );
        assert_eq!(
            parse_completion_request("  E:/File", None),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\"),
                display_prefix: "E:/".into(),
                segment_prefix: "File".into(),
            })
        );
        let base = Path::new(r"E:\File Azis\Coding");
        assert_eq!(
            parse_completion_request("../Cod", Some(base)),
            Ok(CompletionRequest::Directory {
                search_dir: PathBuf::from(r"E:\File Azis"),
                display_prefix: "../".into(),
                segment_prefix: "Cod".into(),
            })
        );
        assert_eq!(
            parse_completion_request("", Some(base)),
            Ok(CompletionRequest::Directory {
                search_dir: base.to_path_buf(),
                display_prefix: String::new(),
                segment_prefix: String::new(),
            })
        );
        assert!(parse_completion_request("File", None).is_err());
        assert!(parse_completion_request("", None).is_err());
        assert_eq!(
            parse_completion_request("..", Some(base)),
            Ok(CompletionRequest::DotSegment {
                completed: "../".into()
            })
        );
        assert_eq!(
            parse_completion_request(".", Some(base)),
            Ok(CompletionRequest::DotSegment {
                completed: "./".into()
            })
        );
        assert_eq!(
            parse_completion_request("foo/..", Some(base)),
            Ok(CompletionRequest::DotSegment {
                completed: "foo/../".into()
            })
        );
        assert_eq!(
            parse_completion_request("E:/File/.", None),
            Ok(CompletionRequest::DotSegment {
                completed: "E:/File/./".into()
            })
        );
    }

    #[test]
    fn resolves_paths_lexically() {
        assert_eq!(resolve_path("E:", None).unwrap(), PathBuf::from(r"E:\"));
        assert_eq!(resolve_path("e:", None).unwrap(), PathBuf::from(r"E:\"));
        assert_eq!(
            resolve_path("E:/File Azis/Coding/..", None).unwrap(),
            PathBuf::from(r"E:\File Azis")
        );
        assert_eq!(resolve_path("E:/..", None).unwrap(), PathBuf::from(r"E:\"));
        assert_eq!(
            resolve_path("../Sibling", Some(Path::new(r"E:\A\B"))).unwrap(),
            PathBuf::from(r"E:\A\Sibling")
        );
        assert_eq!(
            resolve_path("E:File", None).unwrap(),
            PathBuf::from(r"E:\File")
        );
        assert_eq!(
            resolve_path(r"\\server\share\a\..\b", None).unwrap(),
            PathBuf::from(r"\\server\share\b")
        );
        assert_eq!(
            resolve_path(r"\\server\share\..\..", None).unwrap(),
            PathBuf::from(r"\\server\share")
        );
        assert_eq!(
            resolve_path(r"\Sibling", Some(Path::new(r"E:\A\B"))).unwrap(),
            PathBuf::from(r"E:\Sibling")
        );
        assert!(resolve_path("Sibling", None).is_err());
    }

    #[test]
    fn parses_submit_actions() {
        assert_eq!(parse_submit_action("   ", None), Ok(None));
        assert_eq!(
            parse_submit_action("  \"E:/File Azis/Coding\"  ", None),
            Ok(Some(PromptAction::Navigate(PathBuf::from(
                r"E:\File Azis\Coding"
            ))))
        );
        assert_eq!(
            parse_submit_action("E:File", None),
            Ok(Some(PromptAction::Navigate(PathBuf::from(r"E:\File"))))
        );
        assert!(parse_submit_action("relative", None).is_err());
    }

    #[test]
    fn deletes_last_path_segment() {
        assert_eq!(delete_last_segment("E:/File Azis/Coding/"), "E:/File Azis/");
        assert_eq!(delete_last_segment("E:/File Azis/Cod"), "E:/File Azis/");
        assert_eq!(delete_last_segment("E:/File Azis/"), "E:/");
        assert_eq!(delete_last_segment("E:/"), "");
        assert_eq!(delete_last_segment("E:"), "");
        assert_eq!(delete_last_segment(r"a\b\c"), r"a\b\");
        assert_eq!(delete_last_segment("foo"), "");
        assert_eq!(delete_last_segment(""), "");
    }

    #[test]
    fn finds_longest_common_prefix_case_insensitively() {
        let mixed = [cand("File Azis"), cand("file backup")];
        assert_eq!(longest_common_prefix_ci(&mixed), "File ");
        let none = [cand("Alpha"), cand("Beta")];
        assert_eq!(longest_common_prefix_ci(&none), "");
        let unicode = [cand("Über Ordner"), cand("über data")];
        assert_eq!(longest_common_prefix_ci(&unicode), "Über ");
        assert_eq!(longest_common_prefix_ci(&[]), "");
    }

    #[test]
    fn state_handles_completion_results() {
        let mut state = PathPromptState::new();
        state.open();
        state.set_user_input("zzz".into());
        assert_eq!(
            state.apply_completion_results("E:/".into(), Vec::new(), 0),
            None
        );
        assert_eq!(state.input, "zzz");
        assert_eq!(state.status, PromptStatus::NoMatches);
        assert!(state.completion.is_none());

        state.set_user_input("E:/File".into());
        assert_eq!(
            state.apply_completion_results("E:/".into(), vec![cand("File Azis")], 1),
            Some("E:/File Azis/".into())
        );
        assert_eq!(state.input, "E:/File Azis/");
        assert_eq!(state.status, PromptStatus::Idle);
        assert!(state.completion.is_none());

        state.set_user_input("E:/File".into());
        let candidates = vec![cand("File Azis"), cand("file backup"), cand("File2")];
        assert_eq!(
            state.apply_completion_results("E:/".into(), candidates.clone(), 7),
            None
        );
        assert_eq!(state.input, "E:/File");
        let session = state.completion.as_ref().unwrap();
        assert_eq!(session.selected_index, None);
        assert_eq!(session.total_matches, 7);
        assert_eq!(session.candidates, candidates);
    }

    #[test]
    fn auto_suggestions_keep_input_and_cycle_displayed_matches() {
        let candidates = vec![cand("File Azis"), cand("file backup"), cand("File2")];
        let mut state = PathPromptState::new();
        state.open();
        state.set_user_input("E:/File".into());
        state.apply_suggestions("E:/".into(), candidates.clone(), 3);
        assert_eq!(state.input, "E:/File");
        assert_eq!(state.status, PromptStatus::Idle);
        let session = state.completion.as_ref().unwrap();
        assert_eq!(session.selected_index, None);
        assert_eq!(session.candidates, candidates);

        assert_eq!(state.complete_longest_common_prefix(), None);
        assert_eq!(state.input, "E:/File");
        assert_eq!(state.cycle_completion(false), Some("E:/File Azis/".into()));
        assert_eq!(
            state.cycle_completion(false),
            Some("E:/file backup/".into())
        );
        assert_eq!(state.cycle_completion(true), Some("E:/File Azis/".into()));

        state.set_user_input("E:/zzz".into());
        state.apply_suggestions("E:/".into(), Vec::new(), 0);
        assert_eq!(state.input, "E:/zzz");
        assert_eq!(state.status, PromptStatus::NoMatches);
        assert!(state.completion.is_none());

        let many: Vec<Candidate> = (0..MAX_UI_CANDIDATES + 5)
            .map(|i| cand(&format!("Dir{i:03}")))
            .collect();
        state.set_user_input("E:/Dir".into());
        state.apply_suggestions("E:/".into(), many, MAX_UI_CANDIDATES + 5);
        assert_eq!(state.complete_longest_common_prefix(), None);
        for _ in 0..MAX_UI_CANDIDATES {
            state.cycle_completion(false);
        }
        assert_eq!(
            state.completion.as_ref().unwrap().selected_index,
            Some(MAX_UI_CANDIDATES - 1)
        );
        assert_eq!(state.cycle_completion(false), Some("E:/Dir000/".into()));
    }

    #[test]
    fn state_cycles_candidates_forward_and_backward() {
        let candidates = vec![cand("File Azis"), cand("file backup"), cand("File2")];
        let mut state = PathPromptState::new();
        state.open();
        state.set_user_input("E:/File".into());
        state.apply_completion_results("E:/".into(), candidates.clone(), 3);
        assert_eq!(state.cycle_completion(false), Some("E:/File Azis/".into()));
        assert_eq!(
            state.cycle_completion(false),
            Some("E:/file backup/".into())
        );
        assert_eq!(state.cycle_completion(false), Some("E:/File2/".into()));
        assert_eq!(state.cycle_completion(false), Some("E:/File Azis/".into()));
        assert_eq!(state.cycle_completion(true), Some("E:/File2/".into()));

        let mut backward = PathPromptState::new();
        backward.open();
        backward.set_user_input("E:/File".into());
        backward.apply_completion_results("E:/".into(), candidates, 3);
        assert_eq!(backward.cycle_completion(true), Some("E:/File2/".into()));
        assert_eq!(
            backward.cycle_completion(true),
            Some("E:/file backup/".into())
        );
        assert_eq!(
            backward.cycle_completion(true),
            Some("E:/File Azis/".into())
        );
    }

    #[test]
    fn state_selects_candidate_and_clears_session_on_edit() {
        let candidates = vec![cand("File Azis"), cand("file backup")];
        let mut state = PathPromptState::new();
        state.open();
        state.set_user_input("E:/File".into());
        state.apply_completion_results("E:/".into(), candidates, 2);
        assert_eq!(state.select_candidate(1), Some("E:/file backup/".into()));
        assert_eq!(state.input, "E:/file backup/");
        assert!(state.completion.is_none());
        assert_eq!(state.status, PromptStatus::Idle);
        assert_eq!(state.select_candidate(0), None);

        state.set_user_input("E:/File".into());
        let candidates = vec![cand("File Azis"), cand("file backup")];
        state.apply_completion_results("E:/".into(), candidates, 2);
        let gen = state.generation;
        state.set_user_input("E:/Other".into());
        assert_eq!(state.input, "E:/Other");
        assert!(state.completion.is_none());
        assert_eq!(state.status, PromptStatus::Idle);
        assert!(state.generation > gen);
        assert_eq!(state.apply_ctrl_backspace(), "E:/");
        assert_eq!(state.input, "E:/");
    }

    #[test]
    fn begin_async_cancels_previous_token() {
        let mut state = PathPromptState::new();
        state.open();
        let (gen1, cancel1) = state.begin_async();
        assert_eq!(gen1, state.generation);
        let (gen2, cancel2) = state.begin_async();
        assert_eq!(gen2, gen1 + 1);
        assert!(cancel1.is_cancelled());
        assert!(!cancel2.is_cancelled());
        state.close();
        assert!(cancel2.is_cancelled());
    }

    #[test]
    fn fuzzy_scores_prefer_prefix_and_word_starts() {
        assert!(fuzzy_match_score("File Azis", "file") > fuzzy_match_score("backup file", "file"));
        assert!(fuzzy_match_score("File backup", "file") > fuzzy_match_score("myfile", "file"));
        assert!(fuzzy_match_score("File backup", "fb").is_some());
        assert!(fuzzy_match_score("my_file_backup", "fb").is_some());
        assert!(fuzzy_match_score("Other", "fb").is_none());
        assert!(fuzzy_match_score("Über Ordner", "über").is_some());
        assert!(fuzzy_match_score("Anything", "").is_some());
    }

    #[test]
    fn history_candidates_use_forward_slashes_and_accept_directly() {
        let history = history_candidates(&[
            PathBuf::from(r"C:\Windows"),
            PathBuf::from(r"E:\File Azis\Coding"),
        ]);
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].kind, CandidateKind::History);
        assert_eq!(history[0].name, "C:/Windows");
        assert_eq!(history[1].name, "E:/File Azis/Coding");

        let mut state = PathPromptState::new();
        state.open();
        state.apply_suggestions(String::new(), history, 2);
        assert!(state.ghost_text().is_empty());
        assert_eq!(state.complete_longest_common_prefix(), None);
        assert_eq!(
            state.select_candidate(1),
            Some("E:/File Azis/Coding".into())
        );
        assert_eq!(state.status, PromptStatus::Idle);
    }

    #[test]
    fn ghost_text_shows_untyped_suffix_for_top_folder() {
        let candidates = vec![cand("File Azis"), cand("file backup")];
        let mut state = PathPromptState::new();
        state.open();
        state.set_user_input("E:/fil".into());
        state.apply_suggestions("E:/".into(), candidates.clone(), 2);
        assert_eq!(state.ghost_text(), "e Azis/");
        assert_eq!(state.input, "E:/fil");

        assert_eq!(state.select_candidate(0), Some("E:/File Azis/".into()));
        assert_eq!(state.ghost_text(), "");

        state.set_user_input("E:/fil".into());
        state.apply_suggestions("E:/".into(), candidates, 2);
        state.cycle_completion(false);
        assert_eq!(state.ghost_text(), "");

        state.set_user_input("E:/zis".into());
        state.apply_suggestions("E:/".into(), vec![cand("File Azis")], 1);
        assert_eq!(state.ghost_text(), "");

        state.set_user_input("E:/File".into());
        state.apply_suggestions("E:/".into(), vec![cand("Other")], 1);
        assert_eq!(state.ghost_text(), "");
    }

    #[test]
    fn scans_fuzzy_matching_directories() {
        let root = temp_test_dir("fuzzy");
        for name in ["File Azis", "file backup", "Other", "my_file_backup"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let outcome = scan_matching_dirs(&root, "fb", MatchMode::Fuzzy, &cancel).unwrap();
        let ScanOutcome::Matches {
            candidates,
            total_matches,
        } = outcome
        else {
            panic!("expected matches, got cancellation");
        };
        assert_eq!(total_matches, 2);
        let names: Vec<&str> = candidates.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"file backup"));
        assert!(names.contains(&"my_file_backup"));
        assert!(!names.contains(&"File Azis"));
        assert!(!names.contains(&"Other"));
        assert_eq!(names[0], "file backup");
    }

    #[test]
    fn scans_prefix_matching_directories() {
        let root = temp_test_dir("scan");
        for name in ["File Azis", "file backup", "file2", "file10", "Other"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::create_dir_all(root.join("Über Ordner")).unwrap();
        std::fs::write(root.join("file_not_dir.txt"), b"x").unwrap();

        let cancel = AtomicBool::new(false);
        let outcome = scan_matching_dirs(&root, "file", MatchMode::Prefix, &cancel).unwrap();
        let ScanOutcome::Matches {
            candidates,
            total_matches,
        } = outcome
        else {
            panic!("expected matches, got cancellation");
        };
        assert_eq!(total_matches, 4);
        assert!(candidates.iter().all(|c| c.kind == CandidateKind::Folder));
        let names: Vec<String> = candidates.iter().map(|c| c.name.clone()).collect();
        let mut expected = vec![
            "File Azis".to_string(),
            "file backup".to_string(),
            "file2".to_string(),
            "file10".to_string(),
        ];
        expected.sort_by(|a, b| crate::format::natural_cmp(a, b));
        assert_eq!(names, expected);
        assert!(names.iter().any(|n| n == "File Azis"));
        assert!(!names.iter().any(|n| n.contains("not_dir")));

        let upper = scan_matching_dirs(&root, "FILE", MatchMode::Prefix, &cancel).unwrap();
        match upper {
            ScanOutcome::Matches {
                candidates,
                total_matches,
            } => {
                assert_eq!(total_matches, 4);
                assert!(candidates.iter().any(|c| c.name == "File Azis"));
            }
            ScanOutcome::Cancelled => panic!("unexpected cancellation"),
        }

        let unicode = scan_matching_dirs(&root, "über", MatchMode::Prefix, &cancel).unwrap();
        match unicode {
            ScanOutcome::Matches {
                candidates,
                total_matches,
            } => {
                assert_eq!(total_matches, 1);
                assert_eq!(candidates[0].name, "Über Ordner");
            }
            ScanOutcome::Cancelled => panic!("unexpected cancellation"),
        }

        let all_dirs = scan_matching_dirs(&root, "", MatchMode::Fuzzy, &cancel).unwrap();
        match all_dirs {
            ScanOutcome::Matches {
                candidates,
                total_matches,
            } => {
                assert_eq!(total_matches, 6);
                assert!(candidates.iter().any(|c| c.name == "File Azis"));
                assert!(!candidates.iter().any(|c| c.name == "file_not_dir.txt"));
            }
            ScanOutcome::Cancelled => panic!("unexpected cancellation"),
        }

        let cancelled = AtomicBool::new(true);
        assert_eq!(
            scan_matching_dirs(&root, "file", MatchMode::Prefix, &cancelled).unwrap(),
            ScanOutcome::Cancelled
        );
        let missing = scan_matching_dirs(
            &root.join("does-not-exist"),
            "file",
            MatchMode::Prefix,
            &cancel,
        )
        .unwrap_err();
        assert!(missing.contains("not available"), "{missing}");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn verifies_directory_and_file_targets_with_disk_casing() {
        let root = temp_test_dir("verify");
        let dir = root.join("Case Folder");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Case File.txt");
        std::fs::write(&file, b"hello").unwrap();

        let dir_query = root.join("case folder");
        let verified_dir = verify_target_path(&dir_query).unwrap();
        match verified_dir {
            VerifiedTarget::Directory(path) => {
                assert_eq!(path.file_name().unwrap().to_string_lossy(), "Case Folder");
                assert!(root.join("Case Folder").is_dir());
                assert_eq!(crate::location::normalize(&path), path);
            }
            other => panic!("expected directory, got {other:?}"),
        }

        let file_query = root.join("case folder").join("case file.txt");
        let verified_file = verify_target_path(&file_query).unwrap();
        match verified_file {
            VerifiedTarget::File { parent, file } => {
                assert_eq!(parent.file_name().unwrap().to_string_lossy(), "Case Folder");
                assert_eq!(file.file_name().unwrap().to_string_lossy(), "Case File.txt");
                assert_eq!(Some(parent.as_path()), file.parent());
            }
            other => panic!("expected file, got {other:?}"),
        }

        assert!(verify_target_path(&root.join("No Such Folder")).is_err());
        assert!(verify_target_path(&dir.join("No Such File.txt")).is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }
}
