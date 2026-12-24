//! IPC protocol between the `lotus` CLI and a running Lotus window.
//! Messages travel in a `WM_COPYDATA` payload with [`CLI_IPC_MAGIC`].

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

use crate::cli_target::OpenTarget;

/// `dwData` magic for CLI-to-GUI messages ("LTCL").
pub const CLI_IPC_MAGIC: usize = 0x4C54_434C;

const TAG_ACTIVATE: u8 = 0;
const TAG_OPEN_DIR: u8 = 1;
const TAG_OPEN_FILE: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliIpcMsg {
    /// Bring the existing window to the foreground.
    Activate,
    /// Open a directory, or open a file's parent directory and select the file.
    Open(OpenTarget),
}

fn encode_path(tag: u8, path: &std::path::Path) -> Vec<u8> {
    let mut bytes = vec![tag];
    for unit in path.as_os_str().encode_wide() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

impl CliIpcMsg {
    /// Encodes the command and path as UTF-16LE code units so spaces and
    /// Unicode names survive `WM_COPYDATA` unchanged.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            CliIpcMsg::Activate => vec![TAG_ACTIVATE],
            CliIpcMsg::Open(OpenTarget::Directory(dir)) => encode_path(TAG_OPEN_DIR, dir),
            CliIpcMsg::Open(OpenTarget::File { file, .. }) => encode_path(TAG_OPEN_FILE, file),
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let tag = *bytes.first()?;
        if tag == TAG_ACTIVATE {
            return (bytes.len() == 1).then_some(CliIpcMsg::Activate);
        }
        if (tag != TAG_OPEN_DIR && tag != TAG_OPEN_FILE)
            || bytes.len() < 3
            || !(bytes.len() - 1).is_multiple_of(2)
        {
            return None;
        }
        let units: Vec<u16> = bytes[1..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let path = PathBuf::from(OsString::from_wide(&units));
        if path.as_os_str().is_empty() {
            return None;
        }
        if tag == TAG_OPEN_DIR {
            Some(CliIpcMsg::Open(OpenTarget::Directory(path)))
        } else {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())?
                .to_path_buf();
            Some(CliIpcMsg::Open(OpenTarget::File { parent, file: path }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_activate_and_targets() {
        assert_eq!(
            CliIpcMsg::decode(&CliIpcMsg::Activate.encode()),
            Some(CliIpcMsg::Activate)
        );
        for (target, expected) in [
            (
                OpenTarget::Directory(PathBuf::from(r"C:\Users\Juki\File Azis")),
                OpenTarget::Directory(PathBuf::from(r"C:\Users\Juki\File Azis")),
            ),
            (
                OpenTarget::File {
                    parent: PathBuf::from(r"\\server\share\folder with spaces"),
                    file: PathBuf::from(r"\\server\share\folder with spaces\report final.txt"),
                },
                OpenTarget::File {
                    parent: PathBuf::from(r"\\server\share\folder with spaces"),
                    file: PathBuf::from(r"\\server\share\folder with spaces\report final.txt"),
                },
            ),
            (
                OpenTarget::File {
                    parent: PathBuf::from(r"C:\Ünïcödé"),
                    file: PathBuf::from(r"C:\Ünïcödé\文件.txt"),
                },
                OpenTarget::File {
                    parent: PathBuf::from(r"C:\Ünïcödé"),
                    file: PathBuf::from(r"C:\Ünïcödé\文件.txt"),
                },
            ),
        ] {
            let msg = CliIpcMsg::Open(target);
            assert_eq!(
                CliIpcMsg::decode(&msg.encode()),
                Some(CliIpcMsg::Open(expected))
            );
        }
    }

    #[test]
    fn rejects_malformed_payloads() {
        assert_eq!(CliIpcMsg::decode(&[]), None);
        assert_eq!(CliIpcMsg::decode(&[TAG_ACTIVATE, 0]), None);
        assert_eq!(CliIpcMsg::decode(&[TAG_OPEN_DIR]), None);
        assert_eq!(CliIpcMsg::decode(&[TAG_OPEN_DIR, 1, 0, 2]), None);
        assert_eq!(CliIpcMsg::decode(&[TAG_OPEN_FILE, 1, 0]), None);
        assert_eq!(CliIpcMsg::decode(&[9]), None);
    }
}
