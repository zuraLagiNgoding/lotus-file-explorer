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
/// Maximum number of decoded shell icons kept in memory.
const ICON_CACHE_CAPACITY: usize = 512;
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
            let mut cache = icon_pixels().lock().unwrap();
            if cache.len() >= ICON_CACHE_CAPACITY {
                cache.clear();
            }
            cache.insert(index, Arc::new(image));
        }
    }
}

struct IconImageCache {
    map: HashMap<i32, Image>,
    order: VecDeque<i32>,
}

thread_local! {
    static ICON_IMAGES: RefCell<IconImageCache> = RefCell::new(IconImageCache {
        map: HashMap::new(),
        order: VecDeque::new(),
    });
}

/// UI thread: Slint image for a system icon index (empty if not extracted yet).
/// Removes the raw pixel buffer from `icon_pixels()` once converted so icon
/// memory is not double-buffered.
pub fn icon_image(index: i32) -> Image {
    if index < 0 {
        return Image::default();
    }
    ICON_IMAGES.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(img) = cache.map.get(&index).cloned() {
            if cache.order.back() != Some(&index) {
                if let Some(pos) = cache.order.iter().position(|&k| k == index) {
                    cache.order.remove(pos);
                }
                cache.order.push_back(index);
            }
            return img;
        }
        let pixels = icon_pixels().lock().unwrap().remove(&index);
        let img = match pixels {
            Some(p) => to_image(&p),
            None => match icons::icon_bitmap(index) {
                Some(p) => to_image(&p),
                None => return Image::default(),
            },
        };
        cache.map.insert(index, img.clone());
        cache.order.push_back(index);
        while cache.order.len() > ICON_CACHE_CAPACITY {
            if let Some(old) = cache.order.pop_front() {
                cache.map.remove(&old);
            }
        }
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
