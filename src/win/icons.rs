//! Native file icons (system image list) and Shell thumbnails.
//!
//! Icons are identified by their index in the system image list, which is
//! stable for the lifetime of the process, so the index is used as cache key.

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHGetImageList,
    SHFILEINFOW, SHGFI_DISPLAYNAME, SHGFI_FLAGS, SHGFI_SYSICONINDEX, SHGFI_TYPENAME,
    SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

use super::{from_wide, wide};

/// A decoded bitmap: RGBA8, premultiplied alpha, row-major, no padding.
#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Initializes the system image list on the calling thread. Call once at
/// startup before background threads look up icons: concurrent first use of
/// the image list from several threads can fail and return no icon.
pub fn init() {
    let _com = super::ComGuard::new();
    unsafe {
        let _: Option<IImageList> = SHGetImageList(SHIL_EXTRALARGE as i32).ok();
    }
    type_info("folder", true);
    type_info("file.txt", false);
}

/// Icon index and friendly type name ("Text Document") for a file name,
/// derived from its extension only (no disk access).
pub fn type_info(file_name: &str, is_dir: bool) -> (i32, String) {
    let attrs = if is_dir {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    match shfileinfo(
        file_name,
        attrs,
        SHGFI_USEFILEATTRIBUTES | SHGFI_SYSICONINDEX | SHGFI_TYPENAME,
    ) {
        Some(info) => (info.iIcon, from_wide(&info.szTypeName)),
        None => (-1, String::new()),
    }
}

/// Icon index for a specific path (executables, shortcuts, customized folders,
/// drives). Touches the disk, so call it from a background thread.
pub fn path_icon(path: &Path) -> Option<i32> {
    let info = shfileinfo(
        path.as_os_str(),
        FILE_FLAGS_AND_ATTRIBUTES(0),
        SHGFI_SYSICONINDEX,
    )?;
    (info.iIcon >= 0).then_some(info.iIcon)
}

/// Shell display name, e.g. "Local Disk (C:)" for "C:\".
pub fn display_name(path: &Path) -> Option<String> {
    let info = shfileinfo(
        path.as_os_str(),
        FILE_FLAGS_AND_ATTRIBUTES(0),
        SHGFI_DISPLAYNAME,
    )?;
    let name = from_wide(&info.szDisplayName);
    (!name.is_empty()).then_some(name)
}

fn shfileinfo(
    path: impl AsRef<std::ffi::OsStr>,
    attrs: FILE_FLAGS_AND_ATTRIBUTES,
    flags: SHGFI_FLAGS,
) -> Option<SHFILEINFOW> {
    let path = wide(path);
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(path.as_ptr()),
            attrs,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    (ok != 0).then_some(info)
}

/// Renders the 48x48 ("extra large") system image list entry. Requires COM.
pub fn icon_bitmap(index: i32) -> Option<RgbaImage> {
    unsafe {
        let list: IImageList = SHGetImageList(SHIL_EXTRALARGE as i32).ok()?;
        let icon = list.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
        let image = icon_to_rgba(icon);
        let _ = DestroyIcon(icon);
        image
    }
}

/// Shell thumbnail (images, videos, documents with a thumbnail handler).
/// Returns None when the file has no thumbnail. Requires COM.
pub fn thumbnail(path: &Path, size: u32) -> Option<RgbaImage> {
    let path = wide(path.as_os_str());
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).ok()?;
        let bitmap = factory
            .GetImage(
                SIZE {
                    cx: size as i32,
                    cy: size as i32,
                },
                SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let image = bitmap_pixels(bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let mut image = image?;
        // Thumbnails of opaque formats often come with an all-zero alpha channel.
        if image.pixels.chunks_exact(4).all(|p| p[3] == 0) {
            image.pixels.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        }
        Some(image)
    }
}

unsafe fn icon_to_rgba(icon: HICON) -> Option<RgbaImage> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let color = bitmap_pixels(info.hbmColor);
    let mask = if color
        .as_ref()
        .is_some_and(|c| c.pixels.chunks_exact(4).all(|p| p[3] == 0))
    {
        bitmap_pixels(info.hbmMask)
    } else {
        None
    };
    let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
    let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
    let mut image = color?;

    match mask {
        // Legacy icon without alpha channel: opacity comes from the AND mask
        // (black = opaque).
        Some(mask) if mask.pixels.len() >= image.pixels.len() => {
            for (px, m) in image
                .pixels
                .chunks_exact_mut(4)
                .zip(mask.pixels.chunks_exact(4))
            {
                px[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
        _ => {}
    }
    // Icons use straight alpha; Slint expects premultiplied here.
    for px in image.pixels.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a < 255 {
            px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
        }
    }
    Some(image)
}

/// Reads a GDI bitmap as top-down 32-bit RGBA.
unsafe fn bitmap_pixels(bitmap: HBITMAP) -> Option<RgbaImage> {
    if bitmap.is_invalid() {
        return None;
    }
    let mut bm = BITMAP::default();
    let got = GetObjectW(
        HGDIOBJ(bitmap.0),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut core::ffi::c_void),
    );
    if got == 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }
    let width = bm.bmWidth;
    let height = bm.bmHeight.abs();

    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // negative = top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let dc = GetDC(None);
    let lines = GetDIBits(
        dc,
        bitmap,
        0,
        height as u32,
        Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
        &mut header,
        DIB_RGB_COLORS,
    );
    ReleaseDC(None, dc);
    if lines == 0 {
        return None;
    }
    // BGRA -> RGBA
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(RgbaImage {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
