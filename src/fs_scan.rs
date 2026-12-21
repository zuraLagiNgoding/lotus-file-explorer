//! Directory listing. Runs on background threads; produces plain `FsEntry`
//! values (no UI types) that the UI thread turns into rows.

use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::win;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

const MAX_SEARCH_RESULTS: usize = 2_000;
const MAX_SEARCH_DEPTH: usize = 24;
const SEARCH_BATCH_SIZE: usize = 64;
const SEARCH_FLUSH_INTERVAL: Duration = Duration::from_millis(80);

fn search_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().clamp(4, 8))
        .unwrap_or(4)
}

#[derive(Clone, Debug)]
pub struct FsEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Lowercase extension without the dot ("" for folders / no extension).
    pub ext: String,
    pub type_name: Arc<str>,
    /// Index into the system image list (-1 = unknown).
    pub icon: i32,
    pub hidden: bool,
    /// Icon depends on the file itself (exe, shortcut, customized folder),
    /// not only on its extension.
    pub needs_path_icon: bool,
    /// UI state (only touched on the UI thread).
    pub selected: bool,
}

/// Extension (or "<dir>") -> (icon index, type name).
type TypeCache = Mutex<HashMap<String, (i32, Arc<str>)>>;

const TYPE_CACHE_CAPACITY: usize = 512;

fn type_cache() -> &'static TypeCache {
    static CACHE: OnceLock<TypeCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Icon index and type name for an extension; queried once per extension.
pub fn type_info(ext: &str, is_dir: bool) -> (i32, Arc<str>) {
    let key = if is_dir {
        "<dir>".to_string()
    } else {
        ext.to_string()
    };
    if let Some(hit) = type_cache().lock().unwrap().get(&key) {
        return hit.clone();
    }
    let probe = if is_dir {
        "folder".to_string()
    } else if ext.is_empty() {
        "file".to_string()
    } else {
        format!("file.{ext}")
    };
    let (icon, mut name) = win::icons::type_info(&probe, is_dir);
    if name.is_empty() {
        name = if is_dir {
            "File folder".into()
        } else if ext.is_empty() {
            "File".into()
        } else {
            format!("{} File", ext.to_uppercase())
        };
    }
    let value = (icon, Arc::<str>::from(name));
    // Failed lookups are not cached so they can be retried.
    if icon >= 0 {
        let mut cache = type_cache().lock().unwrap();
        if cache.len() >= TYPE_CACHE_CAPACITY {
            cache.clear();
        }
        cache.insert(key, value.clone());
    }
    value
}

fn needs_path_icon(ext: &str, is_dir: bool, attrs: u32) -> bool {
    if is_dir {
        // Folders customized via desktop.ini are marked read-only or system.
        return attrs & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM) != 0;
    }
    matches!(
        ext,
        "exe" | "lnk" | "ico" | "url" | "scr" | "cpl" | "msc" | "appref-ms" | "cur" | "ani"
    )
}

/// User-facing message for a directory that cannot be listed.
pub fn describe_error(path: &Path, err: &std::io::Error) -> String {
    match err.kind() {
        ErrorKind::PermissionDenied => {
            format!(
                "You don't have permission to access \"{}\".",
                path.display()
            )
        }
        ErrorKind::NotFound => format!(
            "\"{}\" is not available. It may have been moved, renamed, or deleted.",
            path.display()
        ),
        _ if err.raw_os_error() == Some(267) => format!("\"{}\" is not a folder.", path.display()),
        _ if err.raw_os_error() == Some(21) => "The device is not ready.".to_string(),
        _ => format!("\"{}\" can't be opened: {err}", path.display()),
    }
}

/// Lists a directory. Returns `Ok(None)` if cancelled.
/// Needs COM on the calling thread (type names / icons).
pub fn scan_dir(dir: &Path, cancel: &AtomicBool) -> Result<Option<Vec<FsEntry>>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| describe_error(dir, &e))?;
    let mut entries = Vec::new();
    for item in read {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let Ok(item) = item else { continue };
        // On Windows this metadata comes from the directory enumeration itself
        // (no extra system call per file).
        let Ok(meta) = item.metadata() else { continue };
        let attrs = meta.file_attributes();
        let name = item.file_name().to_string_lossy().into_owned();
        entries.push(build_entry(item.path(), name, &meta, attrs));
    }
    Ok(Some(entries))
}

fn build_entry(path: PathBuf, name: String, meta: &std::fs::Metadata, attrs: u32) -> FsEntry {
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let size = if is_dir { 0 } else { meta.len() };
    let modified = meta.modified().ok();
    build_entry_raw(path, name, attrs, size, modified)
}

fn build_entry_raw(
    path: PathBuf,
    name: String,
    attrs: u32,
    size: u64,
    modified: Option<SystemTime>,
) -> FsEntry {
    let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
    let ext = if is_dir {
        String::new()
    } else {
        Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let (icon, type_name) = type_info(&ext, is_dir);
    FsEntry {
        path,
        size: if is_dir { 0 } else { size },
        modified,
        hidden: attrs & FILE_ATTRIBUTE_HIDDEN != 0,
        needs_path_icon: needs_path_icon(&ext, is_dir, attrs),
        name,
        is_dir,
        ext,
        type_name,
        icon,
        selected: false,
    }
}

/// Splits a search query into lowercase terms.
pub fn parse_search_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect()
}

/// Returns `true` when `name` contains every term in `terms` (case-insensitive).
/// Uses an allocation-free byte scan for ASCII filenames.
pub fn matches_search_terms(name: &str, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    if name.is_ascii() && terms.iter().all(|t| t.is_ascii()) {
        let hay = name.as_bytes();
        return terms.iter().all(|term| {
            let needle = term.as_bytes();
            needle.is_empty()
                || (needle.len() <= hay.len()
                    && hay
                        .windows(needle.len())
                        .any(|w| w.eq_ignore_ascii_case(needle)))
        });
    }
    let lower = name.to_lowercase();
    terms.iter().all(|term| lower.contains(term.as_str()))
}

/// Matches lowercase `terms` against a raw UTF-16 filename without allocating
/// for ASCII names.
pub fn matches_search_terms_utf16(name: &[u16], terms: &[String], ascii_terms: bool) -> bool {
    if terms.is_empty() {
        return true;
    }
    if ascii_terms && name.iter().all(|&c| c < 128) {
        return terms.iter().all(|term| {
            let needle = term.as_bytes();
            needle.is_empty()
                || (needle.len() <= name.len()
                    && name.windows(needle.len()).any(|w| {
                        w.iter()
                            .zip(needle.iter())
                            .all(|(&a, &b)| (a as u8).to_ascii_lowercase() == b)
                    }))
        });
    }
    let s = String::from_utf16_lossy(name);
    matches_search_terms(&s, terms)
}

fn is_skipped_system_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("$WinREAgent")
        || name.eq_ignore_ascii_case("Config.Msi")
        || name.eq_ignore_ascii_case("Recovery")
}

struct SearchQueue {
    dirs: VecDeque<(PathBuf, usize, bool)>,
    active_workers: usize,
    results_buf: Vec<FsEntry>,
    done: bool,
    last_flush: Instant,
    flushed_any: bool,
}

/// Recursively searches `roots` in parallel (BFS order so shallow matches arrive
/// first) and streams batches of matching `FsEntry` items to `on_batch`.
/// Each root is `(path, include_direct_children)`.
pub fn search_dirs_deep(
    roots: Vec<(PathBuf, bool)>,
    query: &str,
    show_hidden: bool,
    cancel: &AtomicBool,
    on_batch: impl FnMut(Vec<FsEntry>) + Send,
) {
    let terms = parse_search_terms(query);
    if terms.is_empty() || roots.is_empty() || cancel.load(Ordering::Relaxed) {
        return;
    }
    let ascii_terms = terms.iter().all(|t| t.is_ascii());

    let mut initial_dirs = VecDeque::new();
    for (root, include_root) in roots {
        initial_dirs.push_back((root, 0usize, include_root));
    }

    let queue = Mutex::new(SearchQueue {
        dirs: initial_dirs,
        active_workers: 0,
        results_buf: Vec::new(),
        done: false,
        last_flush: Instant::now(),
        flushed_any: false,
    });
    let cv = Condvar::new();
    let total_found = AtomicUsize::new(0);
    let on_batch = Mutex::new(on_batch);
    let workers = search_workers();

    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let _com = win::ComGuard::new();
                loop {
                    let (dir, depth, include_children) = {
                        let mut q = queue.lock().unwrap();
                        loop {
                            if cancel.load(Ordering::Relaxed)
                                || total_found.load(Ordering::Relaxed) >= MAX_SEARCH_RESULTS
                            {
                                q.dirs.clear();
                            }
                            if let Some(job) = q.dirs.pop_front() {
                                q.active_workers += 1;
                                break job;
                            }
                            if q.active_workers == 0 || q.done {
                                q.done = true;
                                cv.notify_all();
                                return;
                            }
                            q = cv.wait(q).unwrap();
                        }
                    };

                    let mut local_subdirs = Vec::new();
                    let mut local_matches = Vec::new();
                    let mut steps = 0usize;

                    let _ = win::fs::for_each_dir_entry(&dir, |entry| {
                        if (steps & 63) == 0
                            && (cancel.load(Ordering::Relaxed)
                                || total_found.load(Ordering::Relaxed) >= MAX_SEARCH_RESULTS)
                        {
                            return false;
                        }
                        steps += 1;
                        let hidden = entry.attrs & FILE_ATTRIBUTE_HIDDEN != 0;
                        if hidden && !show_hidden {
                            return true;
                        }
                        let is_dir = entry.attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
                        let recurse_dir = is_dir
                            && !win::fs::is_symlink_or_mount_point(entry.attrs, entry.reparse_tag)
                            && depth < MAX_SEARCH_DEPTH;
                        let matched = include_children
                            && matches_search_terms_utf16(entry.name_utf16, &terms, ascii_terms);

                        if !recurse_dir && !matched {
                            return true;
                        }

                        let name = String::from_utf16_lossy(entry.name_utf16);
                        if recurse_dir && !is_skipped_system_dir(&name) {
                            local_subdirs.push((dir.join(&name), depth + 1, true));
                        }
                        if matched {
                            let prev = total_found.fetch_add(1, Ordering::Relaxed);
                            if prev >= MAX_SEARCH_RESULTS {
                                return false;
                            }
                            local_matches.push(build_entry_raw(
                                dir.join(&name),
                                name,
                                entry.attrs,
                                entry.size,
                                entry.modified,
                            ));
                        }
                        true
                    });

                    let batch_to_send = {
                        let mut q = queue.lock().unwrap();
                        q.active_workers -= 1;
                        let stopped = cancel.load(Ordering::Relaxed)
                            || total_found.load(Ordering::Relaxed) >= MAX_SEARCH_RESULTS;
                        if !stopped && !local_subdirs.is_empty() {
                            q.dirs.extend(local_subdirs);
                        } else if stopped {
                            q.dirs.clear();
                        }
                        if !cancel.load(Ordering::Relaxed) && !local_matches.is_empty() {
                            q.results_buf.extend(local_matches);
                        }
                        let finish = q.dirs.is_empty() && q.active_workers == 0;
                        if finish {
                            q.done = true;
                        }
                        let should_flush = !q.results_buf.is_empty()
                            && (!q.flushed_any
                                || q.results_buf.len() >= SEARCH_BATCH_SIZE
                                || q.last_flush.elapsed() >= SEARCH_FLUSH_INTERVAL
                                || finish);
                        let batch = if should_flush {
                            q.flushed_any = true;
                            q.last_flush = Instant::now();
                            Some(std::mem::take(&mut q.results_buf))
                        } else {
                            None
                        };
                        cv.notify_all();
                        batch
                    };

                    if let Some(batch) = batch_to_send {
                        if !cancel.load(Ordering::Relaxed) {
                            (on_batch.lock().unwrap())(batch);
                        }
                    }
                }
            });
        }
    });
}

/// Cancellation token shared between the UI and a background job.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    pub fn flag(&self) -> &AtomicBool {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_real_directory() {
        let _com = win::ComGuard::new();
        let dir = std::env::temp_dir().join(format!("lotus-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();

        let cancel = AtomicBool::new(false);
        let mut entries = scan_dir(&dir, &cancel).unwrap().unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "a.txt");
        assert_eq!(entries[0].size, 5);
        assert_eq!(entries[0].ext, "txt");
        assert!(!entries[0].is_dir);
        assert!(entries[1].is_dir);
        assert!(!entries[0].type_name.is_empty());

        cancel.store(true, Ordering::Relaxed);
        assert!(scan_dir(&dir, &cancel).unwrap().is_none());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_directory_is_an_error() {
        let cancel = AtomicBool::new(false);
        let err = scan_dir(Path::new(r"C:\definitely\not\here\lotus"), &cancel).unwrap_err();
        assert!(err.contains("not available"), "{err}");
    }

    #[test]
    fn search_terms_match_case_insensitively() {
        let terms = parse_search_terms("  Rep  2024 ");
        assert_eq!(terms, vec!["rep", "2024"]);
        assert!(matches_search_terms("Report-2024.PDF", &terms));
        assert!(!matches_search_terms("Report-2023.pdf", &terms));
        assert!(matches_search_terms("anything", &[]));
        let unicode = parse_search_terms("ÜBER");
        assert!(matches_search_terms("über-notes.txt", &unicode));
    }

    fn collect_search(roots: Vec<(PathBuf, bool)>, query: &str, hidden: bool) -> Vec<String> {
        let cancel = AtomicBool::new(false);
        let found = Mutex::new(Vec::new());
        search_dirs_deep(roots, query, hidden, &cancel, |batch| {
            found
                .lock()
                .unwrap()
                .extend(batch.into_iter().map(|e| e.name));
        });
        let mut names = found.into_inner().unwrap();
        names.sort();
        names
    }

    #[test]
    fn deep_search_finds_nested_matches() {
        let _com = win::ComGuard::new();
        let dir = std::env::temp_dir().join(format!("lotus-search-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a").join("b").join("c")).unwrap();
        std::fs::create_dir_all(dir.join("secret")).unwrap();
        std::fs::write(dir.join("top-match.txt"), b"").unwrap();
        std::fs::write(dir.join("a").join("b").join("c").join("deep-MATCH.md"), b"").unwrap();
        std::fs::write(dir.join("a").join("other.txt"), b"").unwrap();
        std::fs::write(dir.join("secret").join("hidden-match.txt"), b"").unwrap();
        let status = std::process::Command::new("attrib")
            .arg("+h")
            .arg(dir.join("secret"))
            .status()
            .unwrap();
        assert!(status.success());

        // Direct children excluded (the tab already lists them), hidden skipped.
        let names = collect_search(vec![(dir.clone(), false)], "match", false);
        assert_eq!(names, vec!["deep-MATCH.md"]);

        // Direct children included and hidden folders searched.
        let names = collect_search(vec![(dir.clone(), true)], "match", true);
        assert_eq!(
            names,
            vec!["deep-MATCH.md", "hidden-match.txt", "top-match.txt"]
        );

        // Cancelled before start: nothing is reported.
        let cancel = AtomicBool::new(true);
        let mut called = false;
        search_dirs_deep(vec![(dir.clone(), true)], "match", true, &cancel, |_| {
            called = true
        });
        assert!(!called);

        let _ = std::process::Command::new("attrib")
            .arg("-h")
            .arg(dir.join("secret"))
            .status();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn utf16_search_terms_match_ascii_and_unicode() {
        let terms = parse_search_terms("  Rep  2024 ");
        let ascii: Vec<u16> = "Report-2024.PDF".encode_utf16().collect();
        let miss: Vec<u16> = "Report-2023.PDF".encode_utf16().collect();
        assert!(matches_search_terms_utf16(&ascii, &terms, true));
        assert!(!matches_search_terms_utf16(&miss, &terms, true));

        let unicode_terms = parse_search_terms("ÜBER");
        let unicode_name: Vec<u16> = "über-notes.txt".encode_utf16().collect();
        assert!(matches_search_terms_utf16(
            &unicode_name,
            &unicode_terms,
            false
        ));
    }

    #[test]
    fn reparse_filter_allows_cloud_placeholders() {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
        const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
        const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;

        assert!(win::fs::is_symlink_or_mount_point(
            FILE_ATTRIBUTE_REPARSE_POINT,
            IO_REPARSE_TAG_SYMLINK
        ));
        assert!(win::fs::is_symlink_or_mount_point(
            FILE_ATTRIBUTE_REPARSE_POINT,
            IO_REPARSE_TAG_MOUNT_POINT
        ));
        assert!(!win::fs::is_symlink_or_mount_point(
            FILE_ATTRIBUTE_REPARSE_POINT,
            IO_REPARSE_TAG_CLOUD
        ));
        assert!(!win::fs::is_symlink_or_mount_point(
            0x10,
            IO_REPARSE_TAG_SYMLINK
        ));
    }

    #[test]
    fn deep_search_streams_small_results_immediately() {
        let _com = win::ComGuard::new();
        let dir = std::env::temp_dir().join(format!("lotus-stream-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("match-1.txt"), b"").unwrap();
        std::fs::write(dir.join("sub").join("match-2.txt"), b"").unwrap();

        let cancel = AtomicBool::new(false);
        let batches = Mutex::new(Vec::new());
        search_dirs_deep(
            vec![(dir.clone(), true)],
            "match",
            false,
            &cancel,
            |batch| {
                batches.lock().unwrap().push(batch.len());
            },
        );
        let batches = batches.into_inner().unwrap();
        let total: usize = batches.iter().sum();
        assert_eq!(total, 2);
        assert!(!batches.is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
