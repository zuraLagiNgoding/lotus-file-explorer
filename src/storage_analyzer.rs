//! Read-only Storage Analyzer engine: bounded-concurrency directory traversal,
//! safe reparse-point skipping, cancellation, progress reporting, bottom-up
//! size aggregation, and squarified treemap layout. No Slint types.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::format::format_size;
use crate::fs_scan::CancelToken;
use crate::win::fs;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Maximum tree nodes retained in memory for bounded RAM on large drives.
const MAX_NODES: usize = 250_000;
/// Maximum individual file children kept per directory (largest files are kept;
/// all other files still contribute to folder logical size and file count).
const MAX_FILES_PER_DIR: usize = 500;
/// Maximum sample skipped locations stored for reporting.
const MAX_SKIPPED_SAMPLES: usize = 50;
/// Worker threads for directory enumeration.
const WORKER_COUNT: usize = 4;
/// Minimum interval between progress callbacks.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);
/// Maximum individual tiles displayed in the treemap before grouping into "Other".
const MAX_TREEMAP_TILES: usize = 48;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnalyzerSort {
    #[default]
    SizeDesc,
    NameAsc,
    ItemsDesc,
}

impl AnalyzerSort {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => AnalyzerSort::NameAsc,
            2 => AnalyzerSort::ItemsDesc,
            _ => AnalyzerSort::SizeDesc,
        }
    }

    pub fn as_index(self) -> i32 {
        match self {
            AnalyzerSort::SizeDesc => 0,
            AnalyzerSort::NameAsc => 1,
            AnalyzerSort::ItemsDesc => 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScanNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub logical_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub children: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct SkippedLocation {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub total_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub skipped_count: u64,
    pub duration_ms: u64,
    pub cancelled: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ScanProgress {
    pub scanned_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub skipped_count: u64,
    pub elapsed_ms: u64,
    pub current_path: String,
}

#[derive(Clone, Debug)]
pub struct ScanResult {
    pub nodes: Vec<ScanNode>,
    pub stats: ScanStats,
    pub skipped_samples: Vec<SkippedLocation>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapRect {
    pub node_id: i32,
    pub name: String,
    pub size_text: String,
    pub is_dir: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color_idx: i32,
}

pub struct StorageAnalyzerState {
    pub open: bool,
    pub scanning: bool,
    pub generation: u64,
    pub cancel: CancelToken,
    pub drive_root: PathBuf,
    pub result: Option<Arc<ScanResult>>,
    pub current_node: usize,
    pub selected_node: Option<usize>,
    pub sort: AnalyzerSort,
    pub progress: ScanProgress,
}

impl StorageAnalyzerState {
    pub fn new() -> Self {
        Self {
            open: false,
            scanning: false,
            generation: 0,
            cancel: CancelToken::default(),
            drive_root: PathBuf::new(),
            result: None,
            current_node: 0,
            selected_node: None,
            sort: AnalyzerSort::SizeDesc,
            progress: ScanProgress::default(),
        }
    }

    pub fn begin_scan(&mut self, drive_root: PathBuf) -> (u64, CancelToken) {
        self.cancel.cancel();
        self.cancel = CancelToken::default();
        self.generation = self.generation.wrapping_add(1);
        self.open = true;
        self.scanning = true;
        self.drive_root = drive_root;
        self.result = None;
        self.current_node = 0;
        self.selected_node = None;
        self.progress = ScanProgress::default();
        (self.generation, self.cancel.clone())
    }

    pub fn cancel_scan(&mut self) {
        self.cancel.cancel();
        self.scanning = false;
    }

    pub fn close(&mut self) {
        self.cancel.cancel();
        self.generation = self.generation.wrapping_add(1);
        self.open = false;
        self.scanning = false;
        self.result = None;
        self.current_node = 0;
        self.selected_node = None;
        self.progress = ScanProgress::default();
    }
}

impl Default for StorageAnalyzerState {
    fn default() -> Self {
        Self::new()
    }
}

struct WorkState {
    queue: Vec<(usize, PathBuf)>,
    active_workers: usize,
    nodes: Vec<ScanNode>,
    scanned_size: u64,
    file_count: u64,
    dir_count: u64,
    skipped_count: u64,
    skipped_samples: Vec<SkippedLocation>,
    truncated: bool,
    last_progress: Instant,
}

fn friendly_scan_error(err: &std::io::Error) -> String {
    match err.raw_os_error() {
        Some(5) => "Access denied".to_string(),
        Some(2) | Some(3) => "Path not found".to_string(),
        Some(21) => "Device not ready".to_string(),
        Some(32) => "Sharing violation".to_string(),
        _ => err.to_string(),
    }
}

fn display_name_for_root(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().trim_end_matches('\\').to_string())
}

/// Scans `root` read-only using bounded worker threads and `FindFirstFileExW`.
/// Never follows directory reparse points / symlinks / mount points.
pub fn scan_path<F>(root: &Path, cancel: &AtomicBool, on_progress: F) -> ScanResult
where
    F: Fn(ScanProgress) + Send + Sync + 'static,
{
    let start = Instant::now();
    let root_node = ScanNode {
        id: 0,
        parent: None,
        name: display_name_for_root(root),
        path: root.to_path_buf(),
        is_dir: true,
        logical_size: 0,
        file_count: 0,
        dir_count: 0,
        children: Vec::new(),
    };

    let shared = Arc::new((
        Mutex::new(WorkState {
            queue: vec![(0, root.to_path_buf())],
            active_workers: 0,
            nodes: vec![root_node],
            scanned_size: 0,
            file_count: 0,
            dir_count: 0,
            skipped_count: 0,
            skipped_samples: Vec::new(),
            truncated: false,
            last_progress: start,
        }),
        Condvar::new(),
    ));
    let progress_cb = Arc::new(on_progress);

    std::thread::scope(|scope| {
        for _ in 0..WORKER_COUNT {
            let shared = shared.clone();
            let progress_cb = progress_cb.clone();
            scope.spawn(move || loop {
                if cancel.load(Ordering::Relaxed) {
                    let (_, cv) = &*shared;
                    cv.notify_all();
                    break;
                }

                let (dir_id, dir_path) = {
                    let (lock, cv) = &*shared;
                    let mut state = lock.lock().unwrap();
                    loop {
                        if cancel.load(Ordering::Relaxed) {
                            cv.notify_all();
                            return;
                        }
                        if let Some(item) = state.queue.pop() {
                            state.active_workers += 1;
                            break item;
                        }
                        if state.active_workers == 0 {
                            cv.notify_all();
                            return;
                        }
                        state = cv.wait(state).unwrap();
                    }
                };

                let mut subdirs: Vec<(String, PathBuf)> = Vec::new();
                let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
                let mut local_size: u64 = 0;
                let mut local_files: u64 = 0;
                let mut skipped_local: Vec<SkippedLocation> = Vec::new();

                let scan_res = fs::for_each_dir_entry(&dir_path, |entry| {
                    if cancel.load(Ordering::Relaxed) {
                        return false;
                    }
                    let is_dir = (entry.attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                    let is_reparse = (entry.attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                    let name = String::from_utf16_lossy(entry.name_utf16);
                    let child_path = dir_path.join(&name);

                    if is_dir {
                        // Never follow directory symlinks, junctions, or reparse points
                        // to avoid cycles and escaping the selected drive.
                        if is_reparse {
                            skipped_local.push(SkippedLocation {
                                path: child_path,
                                reason: "Skipped reparse point / link".to_string(),
                            });
                        } else {
                            subdirs.push((name, child_path));
                        }
                    } else {
                        local_size = local_size.saturating_add(entry.size);
                        local_files = local_files.saturating_add(1);
                        files.push((name, child_path, entry.size));
                    }
                    true
                });

                if let Err(err) = scan_res {
                    skipped_local.push(SkippedLocation {
                        path: dir_path.clone(),
                        reason: friendly_scan_error(&err),
                    });
                }

                // Keep only the largest files per directory in the tree to bound memory.
                if files.len() > MAX_FILES_PER_DIR {
                    files.sort_unstable_by(|a, b| b.2.cmp(&a.2));
                    files.truncate(MAX_FILES_PER_DIR);
                }

                let progress_to_emit = {
                    let (lock, cv) = &*shared;
                    let mut state = lock.lock().unwrap();
                    state.active_workers = state.active_workers.saturating_sub(1);
                    state.scanned_size = state.scanned_size.saturating_add(local_size);
                    state.file_count = state.file_count.saturating_add(local_files);

                    if !skipped_local.is_empty() {
                        state.skipped_count =
                            state.skipped_count.saturating_add(skipped_local.len() as u64);
                        for sample in skipped_local {
                            if state.skipped_samples.len() < MAX_SKIPPED_SAMPLES {
                                state.skipped_samples.push(sample);
                            } else {
                                break;
                            }
                        }
                    }

                    // Store direct file totals on this directory; child subdirs add theirs in aggregation.
                    state.nodes[dir_id].logical_size =
                        state.nodes[dir_id].logical_size.saturating_add(local_size);
                    state.nodes[dir_id].file_count =
                        state.nodes[dir_id].file_count.saturating_add(local_files);

                    let mut new_children: Vec<usize> = Vec::new();
                    for (name, path) in subdirs {
                        if state.nodes.len() >= MAX_NODES {
                            state.truncated = true;
                            continue;
                        }
                        let id = state.nodes.len();
                        state.dir_count = state.dir_count.saturating_add(1);
                        state.nodes.push(ScanNode {
                            id,
                            parent: Some(dir_id),
                            name,
                            path: path.clone(),
                            is_dir: true,
                            logical_size: 0,
                            file_count: 0,
                            dir_count: 0,
                            children: Vec::new(),
                        });
                        new_children.push(id);
                        state.queue.push((id, path));
                    }

                    for (name, path, size) in files {
                        if state.nodes.len() >= MAX_NODES {
                            state.truncated = true;
                            break;
                        }
                        let id = state.nodes.len();
                        state.nodes.push(ScanNode {
                            id,
                            parent: Some(dir_id),
                            name,
                            path,
                            is_dir: false,
                            logical_size: size,
                            file_count: 1,
                            dir_count: 0,
                            children: Vec::new(),
                        });
                        new_children.push(id);
                    }

                    state.nodes[dir_id].children.extend(new_children);
                    cv.notify_all();

                    if state.last_progress.elapsed() >= PROGRESS_INTERVAL {
                        state.last_progress = Instant::now();
                        Some(ScanProgress {
                            scanned_size: state.scanned_size,
                            file_count: state.file_count,
                            dir_count: state.dir_count,
                            skipped_count: state.skipped_count,
                            elapsed_ms: start.elapsed().as_millis() as u64,
                            current_path: dir_path.to_string_lossy().into_owned(),
                        })
                    } else {
                        None
                    }
                };

                if let Some(progress) = progress_to_emit {
                    progress_cb(progress);
                }
            });
        }
    });

    let cancelled = cancel.load(Ordering::Relaxed);
    let (lock, _) = &*shared;
    let mut state = lock.lock().unwrap();

    // Bottom-up aggregation: child node ids are always strictly greater than parent ids.
    for id in (1..state.nodes.len()).rev() {
        let is_dir = state.nodes[id].is_dir;
        if !is_dir {
            continue;
        }
        let Some(parent_id) = state.nodes[id].parent else {
            continue;
        };
        let sz = state.nodes[id].logical_size;
        let fc = state.nodes[id].file_count;
        let dc = state.nodes[id].dir_count.saturating_add(1);
        state.nodes[parent_id].logical_size =
            state.nodes[parent_id].logical_size.saturating_add(sz);
        state.nodes[parent_id].file_count = state.nodes[parent_id].file_count.saturating_add(fc);
        state.nodes[parent_id].dir_count = state.nodes[parent_id].dir_count.saturating_add(dc);
    }

    // Sort each directory's children by logical size descending.
    let sizes: Vec<u64> = state.nodes.iter().map(|n| n.logical_size).collect();
    for node in &mut state.nodes {
        if node.is_dir && node.children.len() > 1 {
            node.children
                .sort_unstable_by(|&a, &b| sizes[b].cmp(&sizes[a]));
        }
    }

    let root_size = state.nodes[0].logical_size;
    let root_files = state.nodes[0].file_count;
    let root_dirs = state.nodes[0].dir_count;
    let skipped_count = state.skipped_count;
    let truncated = state.truncated;
    let skipped_samples = std::mem::take(&mut state.skipped_samples);
    let nodes = std::mem::take(&mut state.nodes);

    ScanResult {
        nodes,
        stats: ScanStats {
            total_size: root_size,
            file_count: root_files,
            dir_count: root_dirs,
            skipped_count,
            duration_ms: start.elapsed().as_millis() as u64,
            cancelled,
            truncated,
        },
        skipped_samples,
    }
}

/// Computes normalized `[0..1]` squarified treemap rectangles for the children
/// of `node_id`. Shows up to `MAX_TREEMAP_TILES` largest non-zero items and
/// groups any remaining tail into an `"Other"` tile (`node_id = -1`).
pub fn compute_treemap(result: &ScanResult, node_id: usize) -> Vec<TreemapRect> {
    let Some(parent) = result.nodes.get(node_id) else {
        return Vec::new();
    };
    if parent.children.is_empty() {
        return Vec::new();
    }

    let mut non_zero: Vec<(i32, String, u64, bool)> = parent
        .children
        .iter()
        .filter_map(|&cid| {
            let n = result.nodes.get(cid)?;
            (n.logical_size > 0).then(|| (n.id as i32, n.name.clone(), n.logical_size, n.is_dir))
        })
        .collect();

    if non_zero.is_empty() {
        return Vec::new();
    }
    non_zero.sort_unstable_by(|a, b| b.2.cmp(&a.2));

    let mut items = non_zero;
    if items.len() > MAX_TREEMAP_TILES {
        let tail = items.split_off(MAX_TREEMAP_TILES);
        let other_size: u64 = tail.iter().map(|i| i.2).sum();
        if other_size > 0 {
            items.push((-1, format!("Other ({} items)", tail.len()), other_size, false));
        }
    }

    let total: f64 = items.iter().map(|i| i.2 as f64).sum();
    if total <= 0.0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(items.len());
    squarify(
        &items
            .iter()
            .enumerate()
            .map(|(idx, it)| (idx, it, it.2 as f64 / total))
            .collect::<Vec<_>>(),
        0.0f64,
        0.0f64,
        1.0f64,
        1.0f64,
        &mut out,
    );
    out
}

fn squarify(
    mut remaining: &[(usize, &impl TreemapEntry, f64)],
    mut x: f64,
    mut y: f64,
    mut w: f64,
    mut h: f64,
    out: &mut Vec<TreemapRect>,
) {
    while !remaining.is_empty() && w > 0.0 && h > 0.0 {
        let total_area: f64 = remaining.iter().map(|r| r.2).sum();
        if total_area <= 0.0 {
            break;
        }
        let rect_area = w * h;
        let short_side = w.min(h);
        if short_side <= 0.0 {
            break;
        }

        // Greedy row construction maximizing aspect ratio quality.
        let mut row_end = 1usize;
        let mut best_worst = worst_aspect(remaining, 1, rect_area / total_area, short_side);
        while row_end < remaining.len() {
            let candidate =
                worst_aspect(remaining, row_end + 1, rect_area / total_area, short_side);
            if candidate <= best_worst {
                best_worst = candidate;
                row_end += 1;
            } else {
                break;
            }
        }

        let row = &remaining[..row_end];
        let row_norm: f64 = row.iter().map(|r| r.2).sum();
        let row_fraction = (row_norm / total_area).clamp(0.0, 1.0);

        if w >= h {
            let strip_w = w * row_fraction;
            let mut cur_y = y;
            for (idx, item, norm) in row {
                let item_h = if row_norm > 0.0 {
                    h * (*norm / row_norm)
                } else {
                    0.0
                };
                out.push(TreemapRect {
                    node_id: item.node_id(),
                    name: item.name().to_string(),
                    size_text: format_size(item.size()),
                    is_dir: item.is_dir(),
                    x: x as f32,
                    y: cur_y as f32,
                    w: strip_w as f32,
                    h: item_h as f32,
                    color_idx: (*idx % 6) as i32,
                });
                cur_y += item_h;
            }
            x += strip_w;
            w = (w - strip_w).max(0.0);
        } else {
            let strip_h = h * row_fraction;
            let mut cur_x = x;
            for (idx, item, norm) in row {
                let item_w = if row_norm > 0.0 {
                    w * (*norm / row_norm)
                } else {
                    0.0
                };
                out.push(TreemapRect {
                    node_id: item.node_id(),
                    name: item.name().to_string(),
                    size_text: format_size(item.size()),
                    is_dir: item.is_dir(),
                    x: cur_x as f32,
                    y: y as f32,
                    w: item_w as f32,
                    h: strip_h as f32,
                    color_idx: (*idx % 6) as i32,
                });
                cur_x += item_w;
            }
            y += strip_h;
            h = (h - strip_h).max(0.0);
        }

        remaining = &remaining[row_end..];
    }
}

trait TreemapEntry {
    fn node_id(&self) -> i32;
    fn name(&self) -> &str;
    fn size(&self) -> u64;
    fn is_dir(&self) -> bool;
}

impl TreemapEntry for (i32, String, u64, bool) {
    fn node_id(&self) -> i32 {
        self.0
    }
    fn name(&self) -> &str {
        &self.1
    }
    fn size(&self) -> u64 {
        self.2
    }
    fn is_dir(&self) -> bool {
        self.3
    }
}

fn worst_aspect<T: TreemapEntry>(
    items: &[(usize, &T, f64)],
    count: usize,
    scale: f64,
    side: f64,
) -> f64 {
    let slice = &items[..count];
    let sum: f64 = slice.iter().map(|r| r.2 * scale).sum();
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let side_sq = side * side;
    let sum_sq = sum * sum;
    let mut worst = 0.0f64;
    for r in slice {
        let area = (r.2 * scale).max(1e-12);
        let ratio = (side_sq * area / sum_sq).max(sum_sq / (side_sq * area));
        if ratio > worst {
            worst = ratio;
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lotus-analyzer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn treemap_conserves_area_and_stays_in_bounds() {
        let mut nodes = vec![ScanNode {
            id: 0,
            parent: None,
            name: "root".into(),
            path: PathBuf::from(r"C:\"),
            is_dir: true,
            logical_size: 1000,
            file_count: 5,
            dir_count: 0,
            children: vec![1, 2, 3, 4, 5],
        }];
        for (id, sz) in [(1, 500u64), (2, 250), (3, 150), (4, 100), (5, 0)] {
            nodes.push(ScanNode {
                id,
                parent: Some(0),
                name: format!("item{id}"),
                path: PathBuf::from(format!(r"C:\item{id}")),
                is_dir: id <= 2,
                logical_size: sz,
                file_count: 1,
                dir_count: 0,
                children: Vec::new(),
            });
        }
        let result = ScanResult {
            nodes,
            stats: ScanStats::default(),
            skipped_samples: Vec::new(),
        };

        let rects = compute_treemap(&result, 0);
        assert_eq!(rects.len(), 4, "zero-size item should be omitted");
        let area_sum: f32 = rects.iter().map(|r| r.w * r.h).sum();
        assert!((area_sum - 1.0).abs() < 0.001, "area sum was {area_sum}");
        for r in &rects {
            assert!(r.x >= -0.001 && r.y >= -0.001);
            assert!(r.x + r.w <= 1.001 && r.y + r.h <= 1.001);
            assert!(r.w > 0.0 && r.h > 0.0);
        }
    }

    #[test]
    fn treemap_groups_tail_into_other() {
        let count = MAX_TREEMAP_TILES + 5;
        let mut nodes = vec![ScanNode {
            id: 0,
            parent: None,
            name: "root".into(),
            path: PathBuf::from(r"C:\"),
            is_dir: true,
            logical_size: count as u64 * 10,
            file_count: count as u64,
            dir_count: 0,
            children: (1..=count).collect(),
        }];
        for id in 1..=count {
            nodes.push(ScanNode {
                id,
                parent: Some(0),
                name: format!("f{id}"),
                path: PathBuf::from(format!(r"C:\f{id}")),
                is_dir: false,
                logical_size: 10,
                file_count: 1,
                dir_count: 0,
                children: Vec::new(),
            });
        }
        let result = ScanResult {
            nodes,
            stats: ScanStats::default(),
            skipped_samples: Vec::new(),
        };

        let rects = compute_treemap(&result, 0);
        assert_eq!(rects.len(), MAX_TREEMAP_TILES + 1);
        assert!(rects.iter().any(|r| r.node_id == -1 && r.name.starts_with("Other")));
    }

    #[test]
    fn scans_real_temp_directory_and_respects_cancel() {
        let dir = temp_dir("scan");
        let sub_a = dir.join("sub_a");
        let sub_b = dir.join("sub_b");
        std::fs::create_dir_all(&sub_a).unwrap();
        std::fs::create_dir_all(&sub_b).unwrap();
        std::fs::write(sub_a.join("big.bin"), vec![0u8; 4096]).unwrap();
        std::fs::write(sub_b.join("small.bin"), vec![0u8; 1024]).unwrap();
        std::fs::write(dir.join("root.bin"), vec![0u8; 512]).unwrap();

        let cancel = AtomicBool::new(false);
        let result = scan_path(&dir, &cancel, |_| {});
        assert!(!result.stats.cancelled);
        assert_eq!(result.stats.total_size, 4096 + 1024 + 512);
        assert_eq!(result.stats.file_count, 3);
        assert_eq!(result.stats.dir_count, 2);

        // Root children sorted largest first: sub_a (4096), sub_b (1024), root.bin (512).
        let first_child = result.nodes[0].children[0];
        assert_eq!(result.nodes[first_child].name, "sub_a");
        assert_eq!(result.nodes[first_child].logical_size, 4096);

        // Pre-cancelled scan terminates immediately.
        let cancelled_flag = AtomicBool::new(true);
        let cancelled_res = scan_path(&dir, &cancelled_flag, |_| {});
        assert!(cancelled_res.stats.cancelled);

        // Read-only verification: all files remain untouched.
        assert!(sub_a.join("big.bin").exists());
        assert!(sub_b.join("small.bin").exists());
        assert!(dir.join("root.bin").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
