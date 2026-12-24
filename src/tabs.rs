//! Per-tab state: location, history, directory listing, the filtered/sorted
//! view of it, and selection. Lives on the UI thread only.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use slint::{Image, Model, ModelNotify, ModelTracker};

use crate::config::ViewMode;
use crate::format::{format_size, natural_cmp};
use crate::fs_scan::{CancelToken, FsEntry};
use crate::location::Location;
use crate::win::watch::WatchHandle;
use crate::{media, FileItem};

/// Orientation of a split `TabGroup`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitOrientation {
    /// Side-by-side (left | right).
    #[default]
    Vertical,
    /// Stacked (top / bottom).
    Horizontal,
}

impl SplitOrientation {
    pub fn code(self) -> &'static str {
        match self {
            SplitOrientation::Vertical => "v",
            SplitOrientation::Horizontal => "h",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "v" | "V" | "vertical" => Some(SplitOrientation::Vertical),
            "h" | "H" | "horizontal" => Some(SplitOrientation::Horizontal),
            _ => None,
        }
    }
}

/// Maximum number of split panes inside a single tab group.
pub const MAX_SPLIT_PANES: usize = 4;

/// Normalized `[0..1]` rectangle for one pane inside the content canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneLayoutRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Normalized `[0..1]` geometry for one draggable divider between split subtrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DividerLayoutRect {
    pub node_id: usize,
    pub horizontal: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub parent_origin: f32,
    pub parent_span: f32,
    pub ratio: f32,
}

/// Recursive binary split tree supporting mixed vertical and horizontal splits
/// (e.g. 3 panes = 1 vertical + 2 horizontal, 4 panes = 2x2 grid).
#[derive(Clone, Debug, PartialEq)]
pub enum SplitNode {
    Leaf(usize),
    Split {
        orient: SplitOrientation,
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

#[derive(Serialize, Deserialize)]
enum SavedSplitNode {
    Leaf(String),
    Split {
        orient: String,
        ratio: f32,
        first: Box<SavedSplitNode>,
        second: Box<SavedSplitNode>,
    },
}

impl SavedSplitNode {
    fn from_tree(node: &SplitNode, panes: &[Tab]) -> Self {
        match node {
            SplitNode::Leaf(i) => SavedSplitNode::Leaf(
                panes
                    .get(*i)
                    .map(|t| t.location.key())
                    .unwrap_or_else(|| Location::Home.key()),
            ),
            SplitNode::Split {
                orient,
                ratio,
                first,
                second,
            } => SavedSplitNode::Split {
                orient: orient.code().to_string(),
                ratio: *ratio,
                first: Box::new(Self::from_tree(first, panes)),
                second: Box::new(Self::from_tree(second, panes)),
            },
        }
    }

    fn into_tree(self, locs: &mut Vec<Location>) -> Option<SplitNode> {
        match self {
            SavedSplitNode::Leaf(key) => {
                if locs.len() >= MAX_SPLIT_PANES {
                    return None;
                }
                let idx = locs.len();
                locs.push(Location::from_key(&key));
                Some(SplitNode::Leaf(idx))
            }
            SavedSplitNode::Split {
                orient,
                ratio,
                first,
                second,
            } => {
                let o = SplitOrientation::from_code(&orient).unwrap_or(SplitOrientation::Vertical);
                let a = first.into_tree(locs);
                let b = second.into_tree(locs);
                match (a, b) {
                    (Some(first), Some(second)) => Some(SplitNode::Split {
                        orient: o,
                        ratio: ratio.clamp(0.15, 0.85),
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

impl SplitNode {
    /// Builds a flat linear split tree for `count` panes along `orient`.
    pub fn from_linear(count: usize, orient: SplitOrientation) -> Self {
        if count <= 1 {
            return SplitNode::Leaf(0);
        }
        let mut node = SplitNode::Leaf(0);
        for i in 1..count {
            let ratio = i as f32 / (i + 1) as f32;
            node = SplitNode::Split {
                orient,
                ratio,
                first: Box::new(node),
                second: Box::new(SplitNode::Leaf(i)),
            };
        }
        node
    }

    /// Computes normalized `[0..1]` rects for every leaf pane and internal divider.
    pub fn compute_layout(
        &self,
        pane_count: usize,
    ) -> (Vec<PaneLayoutRect>, Vec<DividerLayoutRect>) {
        let mut panes = vec![PaneLayoutRect::default(); pane_count];
        let mut dividers = Vec::new();
        let mut next_id = 0usize;
        self.layout_rec(
            PaneLayoutRect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            },
            &mut next_id,
            &mut panes,
            &mut dividers,
        );
        (panes, dividers)
    }

    fn layout_rec(
        &self,
        rect: PaneLayoutRect,
        next_id: &mut usize,
        panes: &mut [PaneLayoutRect],
        dividers: &mut Vec<DividerLayoutRect>,
    ) {
        match self {
            SplitNode::Leaf(idx) => {
                if let Some(slot) = panes.get_mut(*idx) {
                    *slot = rect;
                }
            }
            SplitNode::Split {
                orient,
                ratio,
                first,
                second,
            } => {
                let node_id = *next_id;
                *next_id += 1;
                let r = ratio.clamp(0.15, 0.85);
                match orient {
                    SplitOrientation::Vertical => {
                        let w1 = rect.w * r;
                        let x2 = rect.x + w1;
                        dividers.push(DividerLayoutRect {
                            node_id,
                            horizontal: false,
                            x: x2,
                            y: rect.y,
                            w: 0.0,
                            h: rect.h,
                            parent_origin: rect.x,
                            parent_span: rect.w,
                            ratio: r,
                        });
                        first.layout_rec(
                            PaneLayoutRect {
                                x: rect.x,
                                y: rect.y,
                                w: w1,
                                h: rect.h,
                            },
                            next_id,
                            panes,
                            dividers,
                        );
                        second.layout_rec(
                            PaneLayoutRect {
                                x: x2,
                                y: rect.y,
                                w: rect.w - w1,
                                h: rect.h,
                            },
                            next_id,
                            panes,
                            dividers,
                        );
                    }
                    SplitOrientation::Horizontal => {
                        let h1 = rect.h * r;
                        let y2 = rect.y + h1;
                        dividers.push(DividerLayoutRect {
                            node_id,
                            horizontal: true,
                            x: rect.x,
                            y: y2,
                            w: rect.w,
                            h: 0.0,
                            parent_origin: rect.y,
                            parent_span: rect.h,
                            ratio: r,
                        });
                        first.layout_rec(
                            PaneLayoutRect {
                                x: rect.x,
                                y: rect.y,
                                w: rect.w,
                                h: h1,
                            },
                            next_id,
                            panes,
                            dividers,
                        );
                        second.layout_rec(
                            PaneLayoutRect {
                                x: rect.x,
                                y: y2,
                                w: rect.w,
                                h: rect.h - h1,
                            },
                            next_id,
                            panes,
                            dividers,
                        );
                    }
                }
            }
        }
    }

    /// Replaces `Leaf(target)` with a `Split` containing `target` and `new_idx`.
    pub fn split_leaf(
        &mut self,
        target: usize,
        new_idx: usize,
        orient: SplitOrientation,
        insert_first: bool,
    ) -> bool {
        match self {
            SplitNode::Leaf(i) if *i == target => {
                let (first, second) = if insert_first {
                    (SplitNode::Leaf(new_idx), SplitNode::Leaf(target))
                } else {
                    (SplitNode::Leaf(target), SplitNode::Leaf(new_idx))
                };
                *self = SplitNode::Split {
                    orient,
                    ratio: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            SplitNode::Leaf(_) => false,
            SplitNode::Split { first, second, .. } => {
                first.split_leaf(target, new_idx, orient, insert_first)
                    || second.split_leaf(target, new_idx, orient, insert_first)
            }
        }
    }

    /// Removes `Leaf(target)`, collapsing its parent split and shifting leaf indices > `target`.
    pub fn remove_leaf(self, target: usize) -> Option<SplitNode> {
        let pruned = self.prune(target)?;
        Some(pruned.shift_after_remove(target))
    }

    fn prune(self, target: usize) -> Option<SplitNode> {
        match self {
            SplitNode::Leaf(i) if i == target => None,
            SplitNode::Leaf(i) => Some(SplitNode::Leaf(i)),
            SplitNode::Split {
                orient,
                ratio,
                first,
                second,
            } => {
                let a = first.prune(target);
                let b = second.prune(target);
                match (a, b) {
                    (Some(first), Some(second)) => Some(SplitNode::Split {
                        orient,
                        ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    fn shift_after_remove(self, removed: usize) -> SplitNode {
        match self {
            SplitNode::Leaf(i) => SplitNode::Leaf(if i > removed { i - 1 } else { i }),
            SplitNode::Split {
                orient,
                ratio,
                first,
                second,
            } => SplitNode::Split {
                orient,
                ratio,
                first: Box::new(first.shift_after_remove(removed)),
                second: Box::new(second.shift_after_remove(removed)),
            },
        }
    }

    /// Updates the split ratio for the pre-order `target_node_id` internal node.
    pub fn set_ratio(&mut self, target_node_id: usize, new_ratio: f32) {
        let mut next_id = 0usize;
        self.set_ratio_rec(target_node_id, new_ratio.clamp(0.15, 0.85), &mut next_id);
    }

    fn set_ratio_rec(&mut self, target: usize, new_ratio: f32, next_id: &mut usize) -> bool {
        if let SplitNode::Split {
            ratio,
            first,
            second,
            ..
        } = self
        {
            let id = *next_id;
            *next_id += 1;
            if id == target {
                *ratio = new_ratio;
                return true;
            }
            first.set_ratio_rec(target, new_ratio, next_id)
                || second.set_ratio_rec(target, new_ratio, next_id)
        } else {
            false
        }
    }
}

/// One item in the tab strip: either a single pane (`panes.len() == 1`)
/// or a split tab containing up to `MAX_SPLIT_PANES` panes in a mixed 2D tree.
pub struct TabGroup {
    pub panes: Vec<Tab>,
    pub tree: SplitNode,
    /// Index of the focused pane inside `panes`.
    pub active_pane: usize,
}

impl TabGroup {
    pub fn single(tab: Tab) -> Self {
        TabGroup {
            panes: vec![tab],
            tree: SplitNode::Leaf(0),
            active_pane: 0,
        }
    }

    pub fn from_panes(mut panes: Vec<Tab>, orientation: SplitOrientation) -> Self {
        debug_assert!(!panes.is_empty());
        panes.truncate(MAX_SPLIT_PANES);
        let count = panes.len();
        let active_pane = count.saturating_sub(1);
        TabGroup {
            panes,
            tree: SplitNode::from_linear(count, orientation),
            active_pane,
        }
    }

    pub fn from_tree(panes: Vec<Tab>, tree: SplitNode) -> Self {
        debug_assert!(!panes.is_empty());
        TabGroup {
            panes,
            tree,
            active_pane: 0,
        }
    }

    pub fn is_split(&self) -> bool {
        self.panes.len() > 1
    }

    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    pub fn can_add_pane(&self) -> bool {
        self.panes.len() < MAX_SPLIT_PANES
    }

    pub fn active_tab(&self) -> &Tab {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        &self.panes[idx]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        &mut self.panes[idx]
    }

    pub fn pane(&self, pane: usize) -> Option<&Tab> {
        self.panes.get(pane)
    }

    pub fn pane_mut(&mut self, pane: usize) -> Option<&mut Tab> {
        self.panes.get_mut(pane)
    }

    pub fn find_pane(&self, tab_id: u64) -> Option<usize> {
        self.panes.iter().position(|t| t.id == tab_id)
    }

    pub fn panes_mut(&mut self) -> impl Iterator<Item = &mut Tab> {
        self.panes.iter_mut()
    }

    pub fn panes(&self) -> impl Iterator<Item = &Tab> {
        self.panes.iter()
    }

    pub fn layout(&self) -> (Vec<PaneLayoutRect>, Vec<DividerLayoutRect>) {
        self.tree.compute_layout(self.panes.len())
    }

    /// Splits `target_pane` along `orient`, inserting `new_tab` before it when
    /// `insert_first` is true or after it otherwise.
    pub fn split_pane(
        &mut self,
        target_pane: usize,
        new_tab: Tab,
        orient: SplitOrientation,
        insert_first: bool,
    ) -> Option<usize> {
        if !self.can_add_pane() {
            return None;
        }
        let target = target_pane.min(self.panes.len() - 1);
        let new_idx = self.panes.len();
        self.panes.push(new_tab);
        if !self.tree.split_leaf(target, new_idx, orient, insert_first) {
            self.panes.pop();
            return None;
        }
        self.active_pane = new_idx;
        Some(new_idx)
    }

    pub fn remove_pane(&mut self, idx: usize) -> Option<Tab> {
        if self.panes.len() <= 1 || idx >= self.panes.len() {
            return None;
        }
        let removed = self.panes.remove(idx);
        let tree = std::mem::replace(&mut self.tree, SplitNode::Leaf(0));
        self.tree = tree
            .remove_leaf(idx)
            .unwrap_or_else(|| SplitNode::from_linear(self.panes.len(), SplitOrientation::Vertical));
        if self.active_pane >= self.panes.len() {
            self.active_pane = self.panes.len() - 1;
        } else if self.active_pane > idx {
            self.active_pane -= 1;
        }
        Some(removed)
    }

    /// Swaps the contents of pane `from` and pane `to` while preserving the 2D split tree.
    pub fn move_pane(&mut self, from: usize, to: usize) {
        if from == to || from >= self.panes.len() || to >= self.panes.len() {
            return;
        }
        self.panes.swap(from, to);
        self.active_pane = to;
    }

    /// Removes pane `src` from the tree and re-docks it next to pane `dst`
    /// along `orient` (allowing e.g. vertical -> horizontal or vice versa).
    pub fn redock_pane(
        &mut self,
        src: usize,
        dst: usize,
        orient: SplitOrientation,
        insert_first: bool,
    ) -> bool {
        if src == dst || src >= self.panes.len() || dst >= self.panes.len() {
            return false;
        }
        let Some(tab) = self.remove_pane(src) else {
            return false;
        };
        let adjusted_dst = if src < dst { dst - 1 } else { dst };
        self.split_pane(adjusted_dst, tab, orient, insert_first)
            .is_some()
    }

    pub fn swap_panes(&mut self) {
        if self.panes.len() < 2 {
            return;
        }
        let a = self.active_pane.min(self.panes.len() - 1);
        let b = (a + 1) % self.panes.len();
        self.panes.swap(a, b);
        self.active_pane = b;
    }

    pub fn set_divider_ratio(&mut self, node_id: usize, ratio: f32) {
        self.tree.set_ratio(node_id, ratio);
    }

    pub fn cancel_all(&self) {
        for tab in &self.panes {
            tab.cancel.cancel();
            tab.search_cancel.cancel();
            tab.watch.cancel();
        }
    }

    pub fn encode_session(&self) -> String {
        if self.panes.len() <= 1 {
            return self.panes[0].location.key();
        }
        let saved = SavedSplitNode::from_tree(&self.tree, &self.panes);
        match serde_json::to_string(&saved) {
            Ok(json) => format!("split-tree:{json}"),
            Err(_) => self.panes[0].location.key(),
        }
    }
}

/// Decodes a `Config::session_tabs` entry back into its locations and binary split tree.
/// Supports `"split-tree:<json>"`, legacy flat `"split:v|a|b|..."`, and plain keys.
pub fn decode_session_entry(raw: &str) -> (SplitNode, Vec<Location>) {
    if let Some(json) = raw.strip_prefix("split-tree:") {
        if let Ok(saved) = serde_json::from_str::<SavedSplitNode>(json) {
            let mut locs = Vec::new();
            if let Some(tree) = saved.into_tree(&mut locs) {
                if !locs.is_empty() {
                    return (tree, locs);
                }
            }
        }
    }
    if let Some(rest) = raw.strip_prefix("split:") {
        if let Some((code, body)) = rest.split_once('|') {
            if let Some(orient) = SplitOrientation::from_code(code) {
                let locs: Vec<Location> = body
                    .split('|')
                    .filter(|s| !s.is_empty())
                    .take(MAX_SPLIT_PANES)
                    .map(Location::from_key)
                    .collect();
                if !locs.is_empty() {
                    let tree = SplitNode::from_linear(locs.len(), orient);
                    return (tree, locs);
                }
            }
        }
    }
    (SplitNode::Leaf(0), vec![Location::from_key(raw)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
}

impl SortKey {
    pub fn ui_index(self) -> i32 {
        match self {
            SortKey::Name => 0,
            SortKey::Modified => 1,
            SortKey::Type => 2,
            SortKey::Size => 3,
        }
    }
}

/// Settings that affect how rows are rendered, shared by all tabs.
#[derive(Default)]
pub struct ViewOptions {
    pub show_hidden: bool,
    /// Paths currently "cut" to the clipboard (drawn dimmed).
    pub cut: HashSet<PathBuf>,
}

const NO_ROW: usize = usize::MAX;

/// Shared backing state for a tab's lazy Slint `Model`. Only visible rows are
/// materialized into `FileItem` structs inside `Model::row_data`.
#[derive(Default)]
pub struct FileListData {
    pub entries: Vec<FsEntry>,
    /// Number of direct children of the current folder at the start of `entries`.
    /// Entries at `base_count..` are deep search matches from subdirectories.
    pub base_count: usize,
    /// Indices into `entries`, filtered and sorted; one per model row.
    pub view: Vec<usize>,
    pub thumbs: HashMap<usize, Image>,
    pub folder: Option<PathBuf>,
    pub cut: HashSet<PathBuf>,
    pub git_snapshot: Option<std::sync::Arc<crate::git::GitStatusSnapshot>>,
}

pub struct FileListModel {
    data: RefCell<FileListData>,
    notify: ModelNotify,
}

impl FileListModel {
    fn new(folder: Option<PathBuf>) -> Self {
        FileListModel {
            data: RefCell::new(FileListData {
                folder,
                ..Default::default()
            }),
            notify: ModelNotify::default(),
        }
    }

    fn build_item(data: &FileListData, index: usize) -> FileItem {
        let e = &data.entries[index];
        let thumb = data.thumbs.get(&index).cloned();
        let detail = if index >= data.base_count {
            match (&data.folder, e.path.parent()) {
                (Some(root), Some(parent)) if parent != root => parent
                    .strip_prefix(root)
                    .unwrap_or(parent)
                    .to_string_lossy()
                    .into_owned(),
                (None, Some(parent)) => parent.to_string_lossy().into_owned(),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let modified_text = e
            .modified
            .map(crate::win::system::format_datetime)
            .unwrap_or_default();
        FileItem {
            name: e.name.as_str().into(),
            path: e.path.to_string_lossy().as_ref().into(),
            is_dir: e.is_dir,
            type_name: e.type_name.as_ref().into(),
            size_text: if e.is_dir {
                "".into()
            } else {
                format_size(e.size).into()
            },
            modified_text: modified_text.into(),
            icon: media::icon_image(e.icon),
            has_thumb: thumb.is_some(),
            is_media: media::has_thumbnail(&e.ext),
            thumb: thumb.unwrap_or_default(),
            selected: e.selected,
            dimmed: e.hidden || data.cut.contains(&e.path),
            usage: 0.0,
            detail: detail.into(),
            git_status: data
                .git_snapshot
                .as_ref()
                .and_then(|s| s.status_for(&e.path))
                .map_or(0, |s| s.ui_code()),
        }
    }
}

impl Model for FileListModel {
    type Data = FileItem;

    fn row_count(&self) -> usize {
        self.data.borrow().view.len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let data = self.data.borrow();
        let &index = data.view.get(row)?;
        Some(Self::build_item(&data, index))
    }

    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
}

pub struct Tab {
    pub id: u64,
    pub location: Location,
    back: Vec<Location>,
    forward: Vec<Location>,

    /// Inverse of `view`: entry index -> row (or NO_ROW).
    row_of: Vec<usize>,
    pub model: Rc<FileListModel>,

    pub anchor: Option<usize>,
    pub focus: Option<usize>,
    marquee_base: HashSet<usize>,
    pub view_mode: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    pub search: String,

    pub loading: bool,
    pub searching: bool,
    pub search_gen: u64,
    pub search_cancel: CancelToken,
    search_seen: HashSet<PathBuf>,
    pub error: Option<String>,
    /// Incremented for every listing request; stale results are dropped.
    pub generation: u64,
    pub cancel: CancelToken,
    pub thumb_cancel: CancelToken,
    pub visible_range: (usize, usize),
    pub watch: WatchHandle,
    pub thumbs_requested: bool,
    /// Path to select and scroll to once the next listing arrives (e.g. a new folder).
    pub pending_select: Option<PathBuf>,
    /// Multi-selection preserved across a refresh / directory watcher update.
    pub pending_select_set: HashSet<PathBuf>,
    /// The folder changed on disk while a listing was in flight; list again
    /// once the current listing (or file operation) finishes.
    pub dirty: bool,
    /// Type-to-select buffer and the time of the last keystroke.
    type_ahead: String,
    type_ahead_at: Option<Instant>,
    pub git_state: crate::git::GitQueryResult,
    pub git_gen: u64,
}

impl Tab {
    pub fn new(id: u64, location: Location, view_mode: ViewMode) -> Tab {
        let folder = location.folder().map(PathBuf::from);
        Tab {
            id,
            location,
            back: Vec::new(),
            forward: Vec::new(),
            row_of: Vec::new(),
            model: Rc::new(FileListModel::new(folder)),
            anchor: None,
            focus: None,
            marquee_base: HashSet::new(),
            view_mode,
            sort: SortKey::Name,
            ascending: true,
            search: String::new(),
            loading: false,
            searching: false,
            search_gen: 0,
            search_cancel: CancelToken::default(),
            search_seen: HashSet::new(),
            error: None,
            generation: 0,
            cancel: CancelToken::default(),
            thumb_cancel: CancelToken::default(),
            visible_range: (0, 64),
            watch: WatchHandle::default(),
            thumbs_requested: false,
            pending_select: None,
            pending_select_set: HashSet::new(),
            dirty: false,
            type_ahead: String::new(),
            type_ahead_at: None,
            git_state: crate::git::GitQueryResult::NotRepo,
            git_gen: 0,
        }
    }

    pub fn set_git_state(&mut self, state: crate::git::GitQueryResult) {
        if self.git_state == state {
            return;
        }
        let snapshot = match &state {
            crate::git::GitQueryResult::Ready(s) => Some(s.clone()),
            _ => None,
        };
        self.git_state = state;
        self.model.data.borrow_mut().git_snapshot = snapshot;
        self.model.notify.reset();
    }

    // ---- History ---------------------------------------------------------

    pub fn go_to(&mut self, location: Location) {
        if location != self.location {
            let folder = location.folder().map(PathBuf::from);
            let previous = std::mem::replace(&mut self.location, location);
            self.back.push(previous);
            self.forward.clear();
            let mut data = self.model.data.borrow_mut();
            data.folder = folder;
            data.git_snapshot = None;
            drop(data);
            self.git_state = crate::git::GitQueryResult::NotRepo;
            self.git_gen = self.git_gen.wrapping_add(1);
        }
    }

    pub fn go_back(&mut self) -> bool {
        match self.back.pop() {
            Some(loc) => {
                let folder = loc.folder().map(PathBuf::from);
                let current = std::mem::replace(&mut self.location, loc);
                self.forward.push(current);
                let mut data = self.model.data.borrow_mut();
                data.folder = folder;
                data.git_snapshot = None;
                drop(data);
                self.git_state = crate::git::GitQueryResult::NotRepo;
                self.git_gen = self.git_gen.wrapping_add(1);
                true
            }
            None => false,
        }
    }

    pub fn go_forward(&mut self) -> bool {
        match self.forward.pop() {
            Some(loc) => {
                let folder = loc.folder().map(PathBuf::from);
                let current = std::mem::replace(&mut self.location, loc);
                self.back.push(current);
                let mut data = self.model.data.borrow_mut();
                data.folder = folder;
                data.git_snapshot = None;
                drop(data);
                self.git_state = crate::git::GitQueryResult::NotRepo;
                self.git_gen = self.git_gen.wrapping_add(1);
                true
            }
            None => false,
        }
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    // ---- Listing ---------------------------------------------------------

    /// Starts a new listing request: cancels the previous one and clears state.
    pub fn begin_listing(&mut self, keep_selection: bool) -> (u64, CancelToken) {
        self.cancel.cancel();
        self.thumb_cancel.cancel();
        self.cancel = CancelToken::default();
        self.thumb_cancel = CancelToken::default();
        self.generation += 1;
        self.loading = true;
        self.error = None;
        self.thumbs_requested = false;
        self.pending_select_set.clear();
        if keep_selection && self.pending_select.is_none() {
            // Re-select the same paths after a refresh.
            self.pending_select_set = self.selected_paths().into_iter().collect();
        }
        (self.generation, self.cancel.clone())
    }

    pub fn clear_listing(&mut self) {
        self.search_cancel.cancel();
        self.thumb_cancel.cancel();
        self.searching = false;
        if self.search_seen.capacity() > 512 {
            self.search_seen = HashSet::new();
        } else {
            self.search_seen.clear();
        }
        {
            let mut data = self.model.data.borrow_mut();
            if data.entries.capacity() > 512 {
                data.entries = Vec::new();
            } else {
                data.entries.clear();
            }
            data.base_count = 0;
            if data.view.capacity() > 512 {
                data.view = Vec::new();
            } else {
                data.view.clear();
            }
            if data.thumbs.capacity() > 256 {
                data.thumbs = HashMap::new();
            } else {
                data.thumbs.clear();
            }
        }
        if self.row_of.capacity() > 512 {
            self.row_of = Vec::new();
        } else {
            self.row_of.clear();
        }
        self.visible_range = (0, 64);
        self.anchor = None;
        self.focus = None;
        self.marquee_base.clear();
        self.model.notify.reset();
    }

    /// Releases cached `slint::Image` thumbnails (e.g. when switching away from a tab).
    /// They reload cheaply from the global LRU cache when the tab is shown again.
    pub fn release_thumbs(&mut self) {
        self.thumb_cancel.cancel();
        self.thumb_cancel = CancelToken::default();
        self.model.data.borrow_mut().thumbs.clear();
        self.thumbs_requested = false;
    }

    /// Evicts thumbnails farthest from `visible_range` so `thumbs` stays bounded.
    pub fn trim_thumbs(&mut self, max_len: usize) {
        let mut data = self.model.data.borrow_mut();
        if data.thumbs.len() <= max_len {
            return;
        }
        let center = (self.visible_range.0 + self.visible_range.1) / 2;
        let mut by_dist: Vec<(usize, usize)> = data
            .thumbs
            .keys()
            .map(|&entry_idx| {
                let row = self.row_of.get(entry_idx).copied().unwrap_or(0);
                let dist = row.abs_diff(center);
                (dist, entry_idx)
            })
            .collect();
        by_dist.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let excess = data.thumbs.len() - max_len;
        for (_, idx) in by_dist.into_iter().take(excess) {
            data.thumbs.remove(&idx);
        }
    }

    /// Resets any previous deep-search entries and starts a new search generation.
    pub fn begin_search(&mut self) -> (u64, CancelToken) {
        self.search_cancel.cancel();
        self.search_cancel = CancelToken::default();
        self.search_gen += 1;
        self.search_seen.clear();
        {
            let mut data = self.model.data.borrow_mut();
            let base = data.base_count;
            data.entries.truncate(base);
            data.thumbs.retain(|&idx, _| idx < base);
        }
        self.searching = !self.search.trim().is_empty();
        (self.search_gen, self.search_cancel.clone())
    }

    /// Appends a batch of deep-search results from subdirectories, returning
    /// `(entry_index, path)` pairs that need per-file icon lookup.
    pub fn append_search_entries(
        &mut self,
        batch: Vec<FsEntry>,
        opts: &ViewOptions,
    ) -> Vec<(usize, PathBuf)> {
        let mut precise = Vec::new();
        {
            let mut data = self.model.data.borrow_mut();
            let base = data.base_count;
            for entry in batch {
                if data.entries[..base].iter().any(|e| e.path == entry.path)
                    || !self.search_seen.insert(entry.path.clone())
                {
                    continue;
                }
                let idx = data.entries.len();
                if entry.needs_path_icon {
                    precise.push((idx, entry.path.clone()));
                }
                data.entries.push(entry);
            }
        }
        self.rebuild_view(opts);
        precise
    }

    /// Replaces the listing. Returns the row to scroll into view (only when a
    /// specific item was requested, e.g. a newly created folder).
    pub fn set_entries(&mut self, entries: Vec<FsEntry>, opts: &ViewOptions) -> Option<usize> {
        {
            let mut data = self.model.data.borrow_mut();
            data.base_count = entries.len();
            data.entries = entries;
            if data.thumbs.capacity() > 256 {
                data.thumbs = HashMap::new();
            } else {
                data.thumbs.clear();
            }
            if let Some(target) = self.pending_select.as_ref() {
                if let Some(entry) = data.entries.iter_mut().find(|e| e.path == *target) {
                    entry.selected = true;
                }
            } else if !self.pending_select_set.is_empty() {
                let set = std::mem::take(&mut self.pending_select_set);
                for entry in &mut data.entries {
                    if set.contains(&entry.path) {
                        entry.selected = true;
                    }
                }
            }
        }
        let scroll_to_target = self.pending_select.take().is_some();
        self.loading = false;
        self.error = None;
        self.anchor = None;
        self.focus = None;
        self.rebuild_view(opts);
        if scroll_to_target {
            self.focus
        } else {
            None
        }
    }

    /// Recomputes filter + sort and notifies the lazy Slint model.
    pub fn rebuild_view(&mut self, opts: &ViewOptions) {
        let terms = crate::fs_scan::parse_search_terms(&self.search);
        let first_selected = {
            let mut data = self.model.data.borrow_mut();
            data.folder = self.location.folder().map(PathBuf::from);
            data.cut.clone_from(&opts.cut);
            let mut view: Vec<usize> = (0..data.entries.len())
                .filter(|&i| {
                    let e = &data.entries[i];
                    (opts.show_hidden || !e.hidden)
                        && crate::fs_scan::matches_search_terms(&e.name, &terms)
                })
                .collect();
            // Selection of filtered-out items is dropped.
            let visible: HashSet<usize> = view.iter().copied().collect();
            for (i, e) in data.entries.iter_mut().enumerate() {
                if !visible.contains(&i) {
                    e.selected = false;
                }
            }
            sort_view(&data.entries, &mut view, self.sort, self.ascending);
            self.row_of = vec![NO_ROW; data.entries.len()];
            for (row, &i) in view.iter().enumerate() {
                self.row_of[i] = row;
            }
            let first_selected = view.iter().position(|&i| data.entries[i].selected);
            data.view = view;
            first_selected
        };
        self.model.notify.reset();
        // Keep keyboard navigation anchored on the selection after a re-sort,
        // filter change, or background refresh.
        self.anchor = first_selected;
        self.focus = first_selected;
    }

    /// Refreshes one row after its entry changed (icon, thumbnail, selection).
    pub fn refresh_entry(&self, index: usize, opts: &ViewOptions) {
        self.model.data.borrow_mut().cut.clone_from(&opts.cut);
        if let Some(&row) = self.row_of.get(index) {
            if row != NO_ROW {
                self.model.notify.row_changed(row);
            }
        }
    }

    pub fn refresh_all_rows(&self, opts: &ViewOptions) {
        self.model.data.borrow_mut().cut.clone_from(&opts.cut);
        self.model.notify.reset();
    }

    // ---- Model access helpers --------------------------------------------

    pub fn view_len(&self) -> usize {
        self.model.data.borrow().view.len()
    }

    pub fn base_count(&self) -> usize {
        self.model.data.borrow().base_count
    }

    pub fn set_entry_icon(&mut self, index: usize, icon: i32) {
        if let Some(e) = self.model.data.borrow_mut().entries.get_mut(index) {
            e.icon = icon;
        }
    }

    pub fn insert_thumb(&mut self, index: usize, image: Image) {
        self.model.data.borrow_mut().thumbs.insert(index, image);
    }

    pub fn thumb_of_path(&self, path: &std::path::Path) -> Option<Image> {
        let data = self.model.data.borrow();
        let idx = data.entries.iter().position(|e| e.path == path)?;
        data.thumbs.get(&idx).cloned()
    }

    pub fn clear_entry_selections(&mut self) {
        for e in &mut self.model.data.borrow_mut().entries {
            e.selected = false;
        }
    }

    /// Returns thumbnail jobs for `start..end` (clamped to `view.len()`).
    pub fn thumbnail_jobs(
        &self,
        start: usize,
        end: usize,
    ) -> Vec<(usize, PathBuf, Option<std::time::SystemTime>)> {
        let data = self.model.data.borrow();
        let len = data.view.len();
        let s = start.min(len);
        let e = end.min(len);
        data.view[s..e]
            .iter()
            .map(|&i| (i, &data.entries[i]))
            .filter(|(i, entry)| {
                !entry.is_dir
                    && media::has_thumbnail(&entry.ext)
                    && !data.thumbs.contains_key(i)
            })
            .map(|(i, entry)| (i, entry.path.clone(), entry.modified))
            .collect()
    }

    /// Returns `(total_items, dir_count, file_count, total_file_bytes)` for the current view.
    pub fn folder_stats(&self) -> (usize, usize, usize, u64) {
        let data = self.model.data.borrow();
        let total = data.view.len();
        let mut dirs = 0usize;
        let mut bytes = 0u64;
        for &i in &data.view {
            let e = &data.entries[i];
            if e.is_dir {
                dirs += 1;
            } else {
                bytes += e.size;
            }
        }
        (total, dirs, total - dirs, bytes)
    }

    /// Returns `(row, path, is_dir, name)` for the first selected entry in the view.
    pub fn first_selected_rename_target(&self) -> Option<(usize, PathBuf, bool, String)> {
        let data = self.model.data.borrow();
        let row = (0..data.view.len()).find(|&r| data.entries[data.view[r]].selected)?;
        let e = &data.entries[data.view[row]];
        Some((row, e.path.clone(), e.is_dir, e.name.clone()))
    }

    // ---- Selection -------------------------------------------------------

    pub fn entry_at_row(&self, row: usize) -> Option<FsEntry> {
        let data = self.model.data.borrow();
        data.view.get(row).map(|&i| data.entries[i].clone())
    }

    fn set_selected(&mut self, row: usize, selected: bool) {
        let changed = {
            let mut data = self.model.data.borrow_mut();
            let Some(&index) = data.view.get(row) else {
                return;
            };
            if data.entries[index].selected != selected {
                data.entries[index].selected = selected;
                true
            } else {
                false
            }
        };
        if changed {
            self.model.notify.row_changed(row);
        }
    }

    pub fn clear_selection(&mut self) {
        let len = self.view_len();
        for row in 0..len {
            self.set_selected(row, false);
        }
    }

    pub fn select_all(&mut self) {
        let len = self.view_len();
        for row in 0..len {
            self.set_selected(row, true);
        }
    }

    /// Mouse press on a row (Explorer semantics for Ctrl / Shift).
    pub fn press(&mut self, row: usize, ctrl: bool, shift: bool) {
        let len = self.view_len();
        if row >= len {
            return;
        }
        if shift {
            let anchor = self.anchor.unwrap_or(row).min(len - 1);
            let (lo, hi) = if anchor <= row {
                (anchor, row)
            } else {
                (row, anchor)
            };
            for r in 0..len {
                let in_range = r >= lo && r <= hi;
                if in_range {
                    self.set_selected(r, true);
                } else if !ctrl {
                    self.set_selected(r, false);
                }
            }
            self.anchor = Some(anchor);
        } else if ctrl {
            let now = {
                let data = self.model.data.borrow();
                !data.entries[data.view[row]].selected
            };
            self.set_selected(row, now);
            self.anchor = Some(row);
        } else {
            for r in 0..len {
                self.set_selected(r, r == row);
            }
            self.anchor = Some(row);
        }
        self.focus = Some(row);
    }

    /// Right-click: keep an existing multi-selection if the row is part of it.
    pub fn context_press(&mut self, row: usize) {
        let should_press = {
            let data = self.model.data.borrow();
            row < data.view.len() && !data.entries[data.view[row]].selected
        };
        if should_press {
            self.press(row, false, false);
        }
    }

    /// Starts a rubber-band (marquee) drag selection. When `additive` is true
    /// (Ctrl or Shift held), preserves currently selected rows as the baseline.
    pub fn begin_marquee(&mut self, additive: bool) {
        if additive {
            let data = self.model.data.borrow();
            self.marquee_base = (0..data.view.len())
                .filter(|&r| data.entries[data.view[r]].selected)
                .collect();
        } else {
            self.marquee_base.clear();
            self.clear_selection();
        }
    }

    /// Updates selection for a rubber-band rectangle covering rows returning
    /// true from `in_box`. Returns `true` if any row's selection state changed.
    pub fn update_marquee(&mut self, in_box: impl Fn(usize) -> bool) -> bool {
        let len = self.view_len();
        let mut changed = false;
        let mut last_hit = None;
        for row in 0..len {
            let hit = in_box(row);
            if hit {
                last_hit = Some(row);
            }
            let selected = hit || self.marquee_base.contains(&row);
            let differs = {
                let data = self.model.data.borrow();
                data.entries[data.view[row]].selected != selected
            };
            if differs {
                self.set_selected(row, selected);
                changed = true;
            }
        }
        if let Some(r) = last_hit {
            self.focus = Some(r);
            if self.anchor.is_none() {
                self.anchor = Some(r);
            }
        }
        changed
    }

    /// Keyboard navigation: moves focus by `delta` rows (clamped) and selects it.
    pub fn move_focus(&mut self, delta: isize, extend: bool) -> Option<usize> {
        let len = self.view_len();
        if len == 0 {
            return None;
        }
        let last = len as isize - 1;
        let target = match self.focus {
            Some(f) => (f as isize + delta).clamp(0, last),
            None if delta < 0 => last,
            None => 0,
        } as usize;
        self.press(target, false, extend);
        Some(target)
    }

    /// Explorer-style type-to-select: keystrokes within one second build a
    /// prefix; the first item (after the focused one when the same letter is
    /// repeated) whose name starts with it is selected. Returns the row.
    pub fn type_ahead(&mut self, text: &str, now: Instant) -> Option<usize> {
        let n = self.view_len();
        if n == 0 {
            return None;
        }
        let fresh = self
            .type_ahead_at
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(1000));
        if fresh {
            self.type_ahead.clear();
        }
        self.type_ahead_at = Some(now);
        self.type_ahead.push_str(&text.to_lowercase());

        // Repeating one letter ("aaa") cycles through items starting with it.
        let mut chars = self.type_ahead.chars();
        let first = chars.next()?;
        let cycling = chars.all(|c| c == first);
        let prefix = if cycling {
            first.to_string()
        } else {
            self.type_ahead.clone()
        };
        let start = match self.focus {
            Some(f) if cycling || fresh => f + 1,
            Some(f) => f,
            None => 0,
        };
        let row = {
            let data = self.model.data.borrow();
            (0..n).map(|k| (start + k) % n).find(|&r| {
                data.entries[data.view[r]]
                    .name
                    .to_lowercase()
                    .starts_with(&prefix)
            })?
        };
        self.press(row, false, false);
        Some(row)
    }

    /// True while a type-to-select prefix is being typed (so a space can be
    /// part of a name instead of being ignored).
    pub fn type_ahead_active(&self, now: Instant) -> bool {
        self.type_ahead_at
            .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(1000))
    }

    pub fn row_of_path(&self, path: &std::path::Path) -> Option<usize> {
        let data = self.model.data.borrow();
        data.view.iter().position(|&i| data.entries[i].path == path)
    }

    #[cfg(test)]
    pub fn selected_rows(&self) -> Vec<usize> {
        let data = self.model.data.borrow();
        (0..data.view.len())
            .filter(|&r| data.entries[data.view[r]].selected)
            .collect()
    }

    pub fn selected_entries(&self) -> Vec<FsEntry> {
        let data = self.model.data.borrow();
        data.view
            .iter()
            .map(|&i| &data.entries[i])
            .filter(|e| e.selected)
            .cloned()
            .collect()
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        let data = self.model.data.borrow();
        data.view
            .iter()
            .map(|&i| &data.entries[i])
            .filter(|e| e.selected)
            .map(|e| e.path.clone())
            .collect()
    }

    // ---- Status ----------------------------------------------------------

    pub fn status_text(&self) -> String {
        let data = self.model.data.borrow();
        let count = data.view.len();
        let mut text = if count == 1 {
            "1 item".to_string()
        } else {
            format!("{count} items")
        };
        let mut sel_count = 0usize;
        let mut all_files = true;
        let mut total_size = 0u64;
        for &i in &data.view {
            let e = &data.entries[i];
            if e.selected {
                sel_count += 1;
                if e.is_dir {
                    all_files = false;
                } else {
                    total_size += e.size;
                }
            }
        }
        if sel_count > 0 {
            text.push_str(&format!(
                "    {sel_count} {} selected",
                if sel_count == 1 { "item" } else { "items" }
            ));
            if all_files {
                text.push_str(&format!("  {}", format_size(total_size)));
            }
        }
        text
    }
}

/// Sorts `view` (indices into `entries`). Folders always come first, ties
/// are broken by name so the order is stable and predictable.
pub fn sort_view(entries: &[FsEntry], view: &mut [usize], key: SortKey, ascending: bool) {
    view.sort_by(|&a, &b| {
        let (ea, eb) = (&entries[a], &entries[b]);
        let folders_first = eb.is_dir.cmp(&ea.is_dir);
        if folders_first != Ordering::Equal {
            return folders_first;
        }
        let by_name = || natural_cmp(&ea.name, &eb.name);
        let primary = match key {
            SortKey::Name => by_name(),
            SortKey::Modified => ea.modified.cmp(&eb.modified).then_with(by_name),
            SortKey::Type => natural_cmp(&ea.type_name, &eb.type_name).then_with(by_name),
            SortKey::Size => ea.size.cmp(&eb.size).then_with(by_name),
        };
        if ascending {
            primary
        } else {
            primary.reverse()
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    fn entry(name: &str, is_dir: bool, size: u64, secs: u64) -> FsEntry {
        FsEntry {
            name: name.into(),
            path: PathBuf::from(format!(r"C:\t\{name}")),
            is_dir,
            size,
            modified: Some(UNIX_EPOCH + Duration::from_secs(secs)),
            ext: String::new(),
            type_name: Arc::from(if is_dir {
                "File folder"
            } else {
                "Text Document"
            }),
            icon: -1,
            hidden: false,
            needs_path_icon: false,
            selected: false,
        }
    }

    fn sorted(entries: &[FsEntry], key: SortKey, asc: bool) -> Vec<&str> {
        let mut view: Vec<usize> = (0..entries.len()).collect();
        sort_view(entries, &mut view, key, asc);
        view.iter().map(|&i| entries[i].name.as_str()).collect()
    }

    #[test]
    fn sorting_keeps_folders_first() {
        let entries = vec![
            entry("b.txt", false, 10, 3),
            entry("zeta", true, 0, 1),
            entry("a10.txt", false, 30, 2),
            entry("a2.txt", false, 20, 4),
            entry("alpha", true, 0, 5),
        ];
        assert_eq!(
            sorted(&entries, SortKey::Name, true),
            ["alpha", "zeta", "a2.txt", "a10.txt", "b.txt"]
        );
        assert_eq!(
            sorted(&entries, SortKey::Name, false),
            ["zeta", "alpha", "b.txt", "a10.txt", "a2.txt"]
        );
        assert_eq!(
            sorted(&entries, SortKey::Size, true),
            ["alpha", "zeta", "b.txt", "a2.txt", "a10.txt"]
        );
        assert_eq!(
            sorted(&entries, SortKey::Modified, false),
            ["alpha", "zeta", "a2.txt", "b.txt", "a10.txt"]
        );
    }

    #[test]
    fn history() {
        let mut tab = Tab::new(1, Location::Home, ViewMode::Details);
        tab.go_to(Location::ThisPc);
        tab.go_to(Location::Folder(PathBuf::from(r"C:\")));
        assert!(tab.go_back());
        assert_eq!(tab.location, Location::ThisPc);
        assert!(tab.can_forward());
        tab.go_to(Location::Home);
        assert!(!tab.can_forward());
        assert!(tab.go_back());
        assert_eq!(tab.location, Location::ThisPc);
    }

    #[test]
    fn selection_and_filtering() {
        let opts = ViewOptions::default();
        let mut tab = Tab::new(1, Location::Home, ViewMode::Details);
        let mut hidden = entry("secret", false, 1, 1);
        hidden.hidden = true;
        tab.set_entries(
            vec![
                entry("a", false, 1, 1),
                entry("b", false, 1, 1),
                entry("c", false, 1, 1),
                hidden,
            ],
            &opts,
        );
        assert_eq!(tab.view_len(), 3, "hidden entries are filtered by default");

        tab.press(0, false, false);
        tab.press(2, false, true);
        assert_eq!(tab.selected_rows(), vec![0, 1, 2]);
        tab.press(1, true, false);
        assert_eq!(tab.selected_rows(), vec![0, 2]);
        tab.context_press(2);
        assert_eq!(
            tab.selected_rows(),
            vec![0, 2],
            "right-click keeps multi-selection"
        );
        tab.context_press(1);
        assert_eq!(tab.selected_rows(), vec![1]);

        tab.search = "b".into();
        tab.rebuild_view(&opts);
        assert_eq!(tab.view_len(), 1);
        assert_eq!(tab.model.row_count(), 1);
        assert_eq!(tab.selected_rows(), vec![0]);

        tab.search.clear();
        tab.rebuild_view(&ViewOptions {
            show_hidden: true,
            ..Default::default()
        });
        assert_eq!(tab.view_len(), 4);
        assert!(tab.model.row_data(3).unwrap().dimmed);

        // Multi-selection is preserved across a refresh (keep_selection = true).
        tab.press(0, false, false);
        tab.press(2, true, false);
        assert_eq!(tab.selected_rows(), vec![0, 2]);
        let _ = tab.begin_listing(true);
        tab.set_entries(
            vec![
                entry("a", false, 1, 1),
                entry("b", false, 1, 1),
                entry("c", false, 1, 1),
            ],
            &opts,
        );
        assert_eq!(tab.selected_rows(), vec![0, 2]);

        // Marquee selection (non-additive and additive).
        tab.begin_marquee(false);
        tab.update_marquee(|r| (1..=2).contains(&r));
        assert_eq!(tab.selected_rows(), vec![1, 2]);

        tab.begin_marquee(true);
        tab.update_marquee(|r| r == 0);
        assert_eq!(tab.selected_rows(), vec![0, 1, 2]);

        // Keyboard: Shift extends from the anchor; focus survives a re-sort.
        tab.press(1, false, false);
        tab.move_focus(1, true);
        assert_eq!(tab.selected_rows(), vec![1, 2]);
        tab.press(0, false, false);
        tab.rebuild_view(&opts);
        assert_eq!(tab.focus, Some(0));
    }

    #[test]
    fn type_to_select() {
        let opts = ViewOptions::default();
        let mut tab = Tab::new(1, Location::Home, ViewMode::Details);
        tab.set_entries(
            vec![
                entry("apple", false, 1, 1),
                entry("banana", false, 1, 1),
                entry("blueberry", false, 1, 1),
                entry("cherry", false, 1, 1),
            ],
            &opts,
        );
        let t0 = Instant::now();
        assert_eq!(tab.type_ahead("b", t0), Some(1));
        assert_eq!(
            tab.type_ahead("l", t0 + Duration::from_millis(200)),
            Some(2)
        );
        // Same letter repeated cycles through matches.
        assert_eq!(tab.type_ahead("b", t0 + Duration::from_secs(3)), Some(1));
        assert_eq!(
            tab.type_ahead("b", t0 + Duration::from_millis(3200)),
            Some(2)
        );
        assert_eq!(tab.type_ahead("z", t0 + Duration::from_secs(9)), None);
        assert_eq!(tab.selected_rows(), vec![2]);
    }

    #[test]
    fn session_entry_roundtrip() {
        let a = Location::Folder(PathBuf::from(r"C:\Alpha"));
        let b = Location::Folder(PathBuf::from(r"D:\Beta\Sub"));
        let c = Location::Home;
        let d = Location::ThisPc;

        // Plain single key
        assert_eq!(
            decode_session_entry(r"C:\Alpha"),
            (SplitNode::Leaf(0), vec![a.clone()])
        );

        // Legacy flat split entry
        assert_eq!(
            decode_session_entry(r"split:v|C:\Alpha|D:\Beta\Sub"),
            (
                SplitNode::from_linear(2, SplitOrientation::Vertical),
                vec![a.clone(), b.clone()]
            )
        );

        // Mixed 3-pane tree (1 vertical left, 2 horizontal right)
        let mut g = TabGroup::single(Tab::new(1, a.clone(), ViewMode::Details));
        g.split_pane(
            0,
            Tab::new(2, b.clone(), ViewMode::Details),
            SplitOrientation::Vertical,
            false,
        );
        g.split_pane(
            1,
            Tab::new(3, c.clone(), ViewMode::Details),
            SplitOrientation::Horizontal,
            false,
        );
        let encoded = g.encode_session();
        assert!(encoded.starts_with("split-tree:"));
        let (decoded_tree, decoded_locs) = decode_session_entry(&encoded);
        assert_eq!(decoded_tree, g.tree);
        assert_eq!(decoded_locs, vec![a, b, c]);

        // 4-pane 2x2 grid layout check
        g.split_pane(
            0,
            Tab::new(4, d, ViewMode::Details),
            SplitOrientation::Horizontal,
            false,
        );
        let (rects, divs) = g.layout();
        assert_eq!(rects.len(), 4);
        assert_eq!(divs.len(), 3);
        assert_eq!(rects[0], PaneLayoutRect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 });
        assert_eq!(rects[3], PaneLayoutRect { x: 0.0, y: 0.5, w: 0.5, h: 0.5 });
        assert_eq!(rects[1], PaneLayoutRect { x: 0.5, y: 0.0, w: 0.5, h: 0.5 });
        assert_eq!(rects[2], PaneLayoutRect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 });
    }

    #[test]
    fn tab_group_operations() {
        let t1 = Tab::new(10, Location::Home, ViewMode::Details);
        let t2 = Tab::new(20, Location::ThisPc, ViewMode::Grid);
        let t3 = Tab::new(30, Location::Home, ViewMode::Details);
        let t4 = Tab::new(40, Location::ThisPc, ViewMode::Details);
        let t5 = Tab::new(50, Location::Home, ViewMode::Details);

        let mut g = TabGroup::from_panes(vec![t1, t2], SplitOrientation::Vertical);
        assert!(g.is_split());
        assert_eq!(g.pane_count(), 2);
        assert!(g.can_add_pane());
        assert_eq!(g.active_tab().id, 20);
        assert_eq!(g.find_pane(10), Some(0));
        assert_eq!(g.find_pane(20), Some(1));
        assert_eq!(g.find_pane(99), None);

        assert_eq!(
            g.split_pane(1, t3, SplitOrientation::Horizontal, false),
            Some(2)
        );
        assert_eq!(
            g.split_pane(0, t4, SplitOrientation::Horizontal, true),
            Some(3)
        );
        assert_eq!(g.pane_count(), 4);
        assert!(!g.can_add_pane());
        assert_eq!(
            g.split_pane(0, t5, SplitOrientation::Vertical, false),
            None
        );

        g.set_divider_ratio(0, 0.4);
        let (rects, _) = g.layout();
        assert!((rects[0].w - 0.4).abs() < 1e-4);

        g.move_pane(0, 2);
        assert_eq!(g.pane(2).unwrap().id, 10);
        assert_eq!(g.active_pane, 2);

        let removed = g.remove_pane(1).unwrap();
        assert_eq!(removed.id, 20);
        assert_eq!(g.pane_count(), 3);
        assert!(g.can_add_pane());
    }

    #[test]
    fn redock_pane_changes_orientation() {
        // Start with 2 vertical panes (0 on left, 1 on right).
        let t1 = Tab::new(1, Location::Home, ViewMode::Details);
        let t2 = Tab::new(2, Location::ThisPc, ViewMode::Details);
        let mut g = TabGroup::from_panes(vec![t1, t2], SplitOrientation::Vertical);
        let (rects, _) = g.layout();
        assert_eq!(rects[0], PaneLayoutRect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 });
        assert_eq!(rects[1], PaneLayoutRect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 });

        // Re-dock pane 1 to the top edge of pane 0 (vertical -> horizontal).
        assert!(g.redock_pane(1, 0, SplitOrientation::Horizontal, true));
        let (rects, divs) = g.layout();
        assert_eq!(divs.len(), 1);
        assert!(divs[0].horizontal);
        assert_eq!(rects[0], PaneLayoutRect { x: 0.0, y: 0.5, w: 1.0, h: 0.5 });
        assert_eq!(rects[1], PaneLayoutRect { x: 0.0, y: 0.0, w: 1.0, h: 0.5 });

        // Re-dock pane 0 (src < dst) to the left edge of pane 1 (horizontal -> vertical).
        assert!(g.redock_pane(0, 1, SplitOrientation::Vertical, true));
        let (rects, divs) = g.layout();
        assert_eq!(divs.len(), 1);
        assert!(!divs[0].horizontal);
        assert_eq!(rects[0], PaneLayoutRect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 });
        assert_eq!(rects[1], PaneLayoutRect { x: 0.0, y: 0.0, w: 0.5, h: 1.0 });
    }
}
