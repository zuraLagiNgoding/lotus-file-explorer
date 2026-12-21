//! Icon and thumbnail caches.
//!
//! Pixel data is produced on background threads (COM) and stored in global,
//! thread-safe caches. The UI thread converts pixels into `slint::Image`s on
//! demand and memoizes them in a thread-local map (Images are not `Send`).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::win::icons::{self, RgbaImage};

/// Maximum number of thumbnails kept in memory (~64 KB each at 128 px).
const THUMB_CACHE_CAPACITY: usize = 200;
/// Requested thumbnail edge length in physical pixels.
pub const THUMB_SIZE: u32 = 128;

fn icon_pixels() -> &'static Mutex<HashMap<i32, Arc<RgbaImage>>> {
    static CACHE: OnceLock<Mutex<HashMap<i32, Arc<RgbaImage>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Extracts any icons from the system image list that are not cached yet.
/// Background thread with COM only.
pub fn ensure_icons(indices: impl IntoIterator<Item = i32>) {
    let missing: Vec<i32> = {
        let cache = icon_pixels().lock().unwrap();
        let mut v: Vec<i32> = indices
            .into_iter()
            .filter(|i| *i >= 0 && !cache.contains_key(i))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    for index in missing {
        if let Some(image) = icons::icon_bitmap(index) {
            icon_pixels().lock().unwrap().insert(index, Arc::new(image));
        }
    }
}

thread_local! {
    static ICON_IMAGES: RefCell<HashMap<i32, Image>> = RefCell::new(HashMap::new());
}

/// UI thread: Slint image for a system icon index (empty if not extracted yet).
pub fn icon_image(index: i32) -> Image {
    if index < 0 {
        return Image::default();
    }
    ICON_IMAGES.with(|images| {
        if let Some(img) = images.borrow().get(&index) {
            return img.clone();
        }
        let Some(pixels) = icon_pixels().lock().unwrap().get(&index).cloned() else {
            return Image::default();
        };
        let img = to_image(&pixels);
        images.borrow_mut().insert(index, img.clone());
        img
    })
}

pub fn to_image(pixels: &RgbaImage) -> Image {
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &pixels.pixels,
        pixels.width,
        pixels.height,
    );
    Image::from_rgba8_premultiplied(buffer)
}

/// Extensions for which the Shell usually provides a content thumbnail.
pub fn has_thumbnail(ext: &str) -> bool {
    matches!(
        ext,
        "jpg"
            | "jpeg"
            | "jfif"
            | "png"
            | "gif"
            | "bmp"
            | "webp"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "avif"
            | "ico"
            | "jxr"
            | "mp4"
            | "mkv"
            | "mov"
            | "avi"
            | "wmv"
            | "webm"
            | "m4v"
    )
}

/// Small LRU cache keyed by path + modification time, so an edited file gets
/// a fresh thumbnail.
struct ThumbCache {
    map: HashMap<(PathBuf, Option<SystemTime>), Arc<RgbaImage>>,
    order: VecDeque<(PathBuf, Option<SystemTime>)>,
}

fn thumb_cache() -> &'static Mutex<ThumbCache> {
    static CACHE: OnceLock<Mutex<ThumbCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(ThumbCache {
            map: HashMap::new(),
            order: VecDeque::new(),
        })
    })
}

/// Cached or freshly generated thumbnail. Background thread with COM only.
pub fn thumbnail(path: &Path, modified: Option<SystemTime>) -> Option<Arc<RgbaImage>> {
    let key = (path.to_path_buf(), modified);
    {
        let mut cache = thumb_cache().lock().unwrap();
        if let Some(hit) = cache.map.get(&key).cloned() {
            // Move hit to the back so eviction is true LRU.
            if cache.order.back() != Some(&key) {
                if let Some(pos) = cache.order.iter().position(|k| k == &key) {
                    cache.order.remove(pos);
                }
                cache.order.push_back(key);
            }
            return Some(hit);
        }
    }
    let image = Arc::new(icons::thumbnail(path, THUMB_SIZE)?);
    let mut cache = thumb_cache().lock().unwrap();
    if cache.map.insert(key.clone(), image.clone()).is_some() {
        if let Some(pos) = cache.order.iter().position(|k| k == &key) {
            cache.order.remove(pos);
        }
    }
    cache.order.push_back(key);
    while cache.order.len() > THUMB_CACHE_CAPACITY {
        if let Some(old) = cache.order.pop_front() {
            cache.map.remove(&old);
        }
    }
    Some(image)
}
