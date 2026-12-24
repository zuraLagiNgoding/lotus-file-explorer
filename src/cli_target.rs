//! Path resolution, normalization, and target verification shared by the
//! CLI, the GUI startup arguments, and the Path Prompt.

use std::path::{Path, PathBuf};

const RELATIVE_REQUIRES_FOLDER: &str =
    "Relative paths require an open folder. Enter a full path like C:/...";

/// A validated path: either a directory or a file inside its parent folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Directory(PathBuf),
    File { parent: PathBuf, file: PathBuf },
}

impl OpenTarget {
    pub fn path(&self) -> &Path {
        match self {
            OpenTarget::Directory(dir) => dir,
            OpenTarget::File { file, .. } => file,
        }
    }
}

/// User-facing message for a path that cannot be accessed.
pub fn describe_error(path: &Path, err: &std::io::Error) -> String {
    use std::io::ErrorKind;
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

pub fn has_drive_prefix(s: &str) -> bool {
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

/// Normalizes separators, drive casing, and redundant trailing separators.
pub fn normalize_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('/', "\\");
    let mut text = text.trim().to_string();
    if text.len() == 2 && text.as_bytes()[1] == b':' {
        text.push('\\');
    }
    if text.len() >= 2 && text.as_bytes()[1] == b':' {
        text[..1].make_ascii_uppercase();
    }
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    PathBuf::from(text)
}

/// Resolves a user-entered path lexically against `base_dir` (when relative).
/// Accepts forward and back slashes, `.`/`..`, drive roots, and UNC paths.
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
    Ok(normalize_path(Path::new(&cleaned)))
}

/// Resolves a CLI argument, stripping optional surrounding double quotes.
pub fn resolve_cli_path(raw: &str, cwd: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("The path cannot be empty.".into());
    }
    let unquoted = if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if unquoted.is_empty() {
        return Err("The path cannot be empty.".into());
    }
    resolve_path(unquoted, Some(cwd))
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
        Ok(canon) => normalize_path(&strip_verbatim_prefix(canon)),
        Err(_) => normalize_path(path),
    }
}

/// Checks that `path` exists and is an accessible directory or file.
pub fn verify_target_path(path: &Path) -> Result<OpenTarget, String> {
    let meta = std::fs::metadata(path).map_err(|e| describe_error(path, &e))?;
    if meta.is_dir() {
        drop(std::fs::read_dir(path).map_err(|e| describe_error(path, &e))?);
        return Ok(OpenTarget::Directory(canonical_or_normalized(path)));
    }
    if meta.is_file() {
        let file = canonical_or_normalized(path);
        let parent = file
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("\"{}\" has no parent folder.", file.display()))?;
        drop(std::fs::read_dir(&parent).map_err(|e| describe_error(&parent, &e))?);
        return Ok(OpenTarget::File { parent, file });
    }
    Err(format!("\"{}\" is not a folder or file.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lotus-cli-target-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_relative_absolute_and_forward_slash_paths() {
        assert_eq!(
            resolve_cli_path(r"C:\Users\File Azis", Path::new(r"D:\Work")).unwrap(),
            PathBuf::from(r"C:\Users\File Azis")
        );
        assert_eq!(
            resolve_cli_path("C:/Users/File Azis/", Path::new(r"D:\Work")).unwrap(),
            PathBuf::from(r"C:\Users\File Azis")
        );
        assert_eq!(
            resolve_cli_path(".", Path::new(r"C:\Work\Folder")).unwrap(),
            PathBuf::from(r"C:\Work\Folder")
        );
        assert_eq!(
            resolve_cli_path("..", Path::new(r"C:\Work\Folder")).unwrap(),
            PathBuf::from(r"C:\Work")
        );
        assert_eq!(
            resolve_cli_path(r"sub dir\..\other file.txt", Path::new(r"C:\Work")).unwrap(),
            PathBuf::from(r"C:\Work\other file.txt")
        );
        assert_eq!(
            resolve_cli_path("e:", Path::new(r"C:\Work")).unwrap(),
            PathBuf::from(r"E:\")
        );
        assert_eq!(
            resolve_cli_path(r"\\server\share\a\..\b", Path::new(r"C:\Work")).unwrap(),
            PathBuf::from(r"\\server\share\b")
        );
    }

    #[test]
    fn strips_outer_quotes_and_keeps_spaces() {
        assert_eq!(
            resolve_cli_path("\"C:\\A B\\file name.txt\"", Path::new(r"C:\Work")).unwrap(),
            PathBuf::from(r"C:\A B\file name.txt")
        );
        assert!(resolve_cli_path("  ", Path::new(r"C:\Work")).is_err());
    }

    #[test]
    fn verifies_directories_and_files() {
        let root = temp_test_dir("verify");
        let folder = root.join("Folder With Spaces");
        let file = folder.join("test file.txt");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&file, b"hello").unwrap();

        let want_folder = canonical_or_normalized(&folder);
        let want_file = canonical_or_normalized(&file);

        match verify_target_path(&folder).unwrap() {
            OpenTarget::Directory(path) => assert_eq!(path, want_folder),
            other => panic!("unexpected target: {other:?}"),
        }
        match verify_target_path(&file).unwrap() {
            OpenTarget::File {
                parent,
                file: found,
            } => {
                assert_eq!(parent, want_folder);
                assert_eq!(found, want_file);
            }
            other => panic!("unexpected target: {other:?}"),
        }
        let missing = root.join("does not exist.txt");
        let err = verify_target_path(&missing).unwrap_err();
        assert!(err.contains("not available"), "{err}");

        std::fs::remove_dir_all(&root).unwrap();
    }
}
