//! Background file and folder preview inspector.
//!
//! Produces enriched metadata (creation timestamp, attributes, `.lnk` target,
//! folder child counts, high-res image thumbnails, or UTF-8 text snippets) on
//! a background COM thread without ever blocking the UI.

use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use crate::format::format_size;
use crate::media;
use crate::win;
use crate::win::icons::RgbaImage;

const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// Maximum bytes read from a file to generate a text snippet.
const MAX_TEXT_PREVIEW_BYTES: usize = 32 * 1024;
/// Maximum lines shown in the text snippet preview.
const MAX_TEXT_PREVIEW_LINES: usize = 400;
/// Preview thumbnail edge size in physical pixels.
const PREVIEW_THUMB_SIZE: u32 = 256;

#[derive(Default)]
pub struct EnrichedPreview {
    pub image: Option<RgbaImage>,
    pub text_snippet: String,
    pub extra_meta: Vec<(String, String)>,
}

/// Inspects `path` on a background thread (holding a `ComGuard`) and returns
/// enriched preview content and metadata rows.
pub fn inspect_path(path: &Path, is_dir: bool, ext: &str) -> EnrichedPreview {
    let mut out = EnrichedPreview::default();

    if is_dir {
        if let Ok(read) = std::fs::read_dir(path) {
            let mut dirs = 0usize;
            let mut files = 0usize;
            let mut bytes = 0u64;
            for item in read.take(5000).flatten() {
                if let Ok(m) = item.metadata() {
                    if m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
                        dirs += 1;
                    } else {
                        files += 1;
                        bytes = bytes.saturating_add(m.len());
                    }
                }
            }
            let summary = match (dirs, files) {
                (0, 0) => "Empty".into(),
                (d, 0) => format!("{d} {}", if d == 1 { "folder" } else { "folders" }),
                (0, f) => format!("{f} {}", if f == 1 { "file" } else { "files" }),
                (d, f) => format!(
                    "{d} {}, {f} {}",
                    if d == 1 { "folder" } else { "folders" },
                    if f == 1 { "file" } else { "files" }
                ),
            };
            out.extra_meta.push(("Contents".into(), summary));
            if bytes > 0 {
                out.extra_meta
                    .push(("Content size".into(), format_size(bytes)));
            }
        }
    } else if ext == "lnk" {
        if let Some(target) = win::shell::resolve_shortcut(path) {
            out.extra_meta
                .push(("Target".into(), target.display().to_string()));
        }
    } else if media::has_thumbnail(ext) {
        out.image = win::icons::thumbnail(path, PREVIEW_THUMB_SIZE);
    } else if is_text_Candidate(path, ext) {
        if let Some(snippet) = read_text_snippet(path) {
            out.text_snippet = snippet;
        }
    }

    if let Ok(meta) = std::fs::metadata(path) {
        if let Ok(created) = meta.created() {
            let text = win::system::format_datetime(created);
            if !text.is_empty() {
                out.extra_meta.push(("Created".into(), text));
            }
        }
        let attrs = meta.file_attributes();
        let mut flags = Vec::new();
        if attrs & FILE_ATTRIBUTE_READONLY != 0 && !is_dir {
            flags.push("Read-only");
        }
        if attrs & FILE_ATTRIBUTE_HIDDEN != 0 {
            flags.push("Hidden");
        }
        if attrs & FILE_ATTRIBUTE_SYSTEM != 0 {
            flags.push("System");
        }
        if !flags.is_empty() {
            out.extra_meta.push(("Attributes".into(), flags.join(", ")));
        }
    }

    out
}

/// Returns true when the file supports the expanded modal preview (image or text).
pub fn can_modal_preview(path: &Path, is_dir: bool, ext: &str) -> bool {
    !is_dir && (media::has_thumbnail(ext) || is_text_Candidate(path, ext))
}

#[allow(non_snake_case)]
fn is_text_Candidate(path: &Path, ext: &str) -> bool {
    if matches!(
        ext,
        "txt"
            | "md"
            | "markdown"
            | "rs"
            | "toml"
            | "json"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "py"
            | "go"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "java"
            | "kt"
            | "swift"
            | "slint"
            | "sql"
            | "sh"
            | "bat"
            | "cmd"
            | "ps1"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "log"
            | "csv"
            | "tsv"
            | "svg"
            | "gitignore"
            | "gitattributes"
            | "editorconfig"
            | "lock"
    ) {
        return true;
    }
    if ext.is_empty() {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            return matches!(
                name.to_ascii_lowercase().as_str(),
                "readme" | "license" | "copying" | "makefile" | "dockerfile" | ".gitignore"
            );
        }
    }
    false
}

/// Reads up to `MAX_TEXT_PREVIEW_BYTES` from `path` and returns a clean multi-line
/// snippet if the bytes are valid UTF-8 text (without binary NUL bytes).
pub fn read_text_snippet(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; MAX_TEXT_PREVIEW_BYTES];
    let n = file.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    buf.truncate(n);
    // Reject binary files containing NUL bytes.
    if buf.contains(&0) {
        return None;
    }
    // Strip UTF-8 BOM if present.
    let slice = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
    let text = match std::str::from_utf8(slice) {
        Ok(s) => s,
        Err(e) if e.valid_up_to() > 0 => std::str::from_utf8(&slice[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let mut lines: Vec<&str> = text.lines().take(MAX_TEXT_PREVIEW_LINES).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_utf8_text_snippet_and_rejects_binary() {
        let dir = std::env::temp_dir().join(format!("lotus-preview-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let txt = dir.join("note.txt");
        std::fs::write(&txt, "line 1\nline 2\n\n").unwrap();
        assert_eq!(read_text_snippet(&txt).as_deref(), Some("line 1\nline 2"));

        let bin = dir.join("data.bin");
        std::fs::write(&bin, b"hello\x00world").unwrap();
        assert_eq!(read_text_snippet(&bin), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
