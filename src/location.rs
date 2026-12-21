//! Locations a tab can show: the virtual Home and This PC pages, or a folder.

use std::path::{Component, Path, PathBuf, Prefix};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Home,
    ThisPc,
    Folder(PathBuf),
}

pub const HOME_KEY: &str = "home";
pub const THIS_PC_KEY: &str = "thispc";

impl Location {
    /// Stable string used by the UI to identify a location.
    pub fn key(&self) -> String {
        match self {
            Location::Home => HOME_KEY.into(),
            Location::ThisPc => THIS_PC_KEY.into(),
            Location::Folder(p) => p.to_string_lossy().into_owned(),
        }
    }

    pub fn from_key(key: &str) -> Location {
        match key {
            HOME_KEY => Location::Home,
            THIS_PC_KEY => Location::ThisPc,
            _ => Location::Folder(normalize(Path::new(key))),
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        match self {
            Location::Folder(p) => Some(p),
            _ => None,
        }
    }

    /// Parent location; drive roots go up to This PC.
    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::Folder(p) => match p.parent() {
                Some(parent) => Some(Location::Folder(parent.to_path_buf())),
                None if is_drive_root(p) => Some(Location::ThisPc),
                None => None,
            },
            _ => None,
        }
    }

    /// Fallback title (the UI prefers drive display names for roots).
    pub fn title(&self) -> String {
        match self {
            Location::Home => "Home".into(),
            Location::ThisPc => "This PC".into(),
            Location::Folder(p) => match p.file_name() {
                Some(name) => name.to_string_lossy().into_owned(),
                None => p.to_string_lossy().trim_end_matches('\\').to_string(),
            },
        }
    }
}

/// Makes user-entered paths canonical enough for comparison: forward slashes
/// become backslashes, "c:" becomes "C:\", trailing separators are removed
/// (except on roots).
pub fn normalize(path: &Path) -> PathBuf {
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

pub fn is_drive_root(path: &Path) -> bool {
    let mut comps = path.components();
    matches!(comps.next(), Some(Component::Prefix(_)))
        && matches!(comps.next(), Some(Component::RootDir))
        && comps.next().is_none()
}

/// Breadcrumb segments for a folder: (label, path). The first segment is the
/// root ("C:\" or "\\server\share\").
pub fn breadcrumb_segments(path: &Path) -> Vec<(String, PathBuf)> {
    let mut segments = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => {
                acc.push(comp.as_os_str());
                let label = match prefix.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        format!("{}:", letter as char)
                    }
                    _ => comp.as_os_str().to_string_lossy().into_owned(),
                };
                segments.push((label, acc.clone()));
            }
            Component::RootDir => {
                acc.push("\\");
                if let Some(last) = segments.last_mut() {
                    last.1 = acc.clone();
                }
            }
            Component::Normal(name) => {
                acc.push(name);
                segments.push((name.to_string_lossy().into_owned(), acc.clone()));
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_roundtrip() {
        assert_eq!(Location::from_key("home"), Location::Home);
        assert_eq!(Location::from_key("thispc"), Location::ThisPc);
        let loc = Location::from_key(r"C:\Users");
        assert_eq!(loc, Location::Folder(PathBuf::from(r"C:\Users")));
        assert_eq!(Location::from_key(&loc.key()), loc);
    }

    #[test]
    fn normalization() {
        assert_eq!(normalize(Path::new("c:")), PathBuf::from(r"C:\"));
        assert_eq!(
            normalize(Path::new("c:/Users/")),
            PathBuf::from(r"C:\Users")
        );
        assert_eq!(normalize(Path::new(r"C:\")), PathBuf::from(r"C:\"));
    }

    #[test]
    fn parents() {
        let loc = Location::Folder(PathBuf::from(r"C:\Users\me"));
        assert_eq!(
            loc.parent(),
            Some(Location::Folder(PathBuf::from(r"C:\Users")))
        );
        assert_eq!(
            Location::Folder(PathBuf::from(r"C:\")).parent(),
            Some(Location::ThisPc)
        );
        assert_eq!(Location::Home.parent(), None);
    }

    #[test]
    fn breadcrumbs() {
        let segs = breadcrumb_segments(Path::new(r"C:\Users\me"));
        let labels: Vec<_> = segs.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(labels, vec!["C:", "Users", "me"]);
        assert_eq!(segs[0].1, PathBuf::from(r"C:\"));
        assert_eq!(segs[2].1, PathBuf::from(r"C:\Users\me"));
    }

    #[test]
    fn titles() {
        assert_eq!(
            Location::Folder(PathBuf::from(r"C:\Users\me")).title(),
            "me"
        );
        assert_eq!(Location::Folder(PathBuf::from(r"D:\")).title(), "D:");
    }
}
