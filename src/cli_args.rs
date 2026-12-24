//! Pure argument parser for the `lotus` CLI.

use std::ffi::{OsStr, OsString};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    Open {
        path: Option<OsString>,
        new_window: bool,
    },
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn help_text() -> String {
    "Lotus - a modern, lightweight file manager for Windows\n\
     \n\
     Usage:\n\
       lotus                         Launch Lotus\n\
       lotus .                       Open the current directory\n\
       lotus <path>                  Open a file or directory\n\
       lotus --new-window <path>     Open a path in a new window\n\
       lotus --help                  Show this help\n\
       lotus --version               Show the version\n\
     \n\
     When <path> is a file, Lotus opens its parent directory and selects the file.\n"
        .to_string()
}

pub fn version_text() -> String {
    format!("lotus {VERSION}\n")
}

/// Parses arguments without the program name. Returns a user-facing error
/// message on invalid usage.
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<CliCommand, String> {
    let mut path: Option<OsString> = None;
    let mut new_window = false;
    let mut positional_only = false;

    for arg in args {
        if !positional_only && arg == OsStr::new("--") {
            positional_only = true;
            continue;
        }
        if !positional_only {
            if arg == OsStr::new("--help") || arg == OsStr::new("-h") {
                return Ok(CliCommand::Help);
            }
            if arg == OsStr::new("--version") || arg == OsStr::new("-V") {
                return Ok(CliCommand::Version);
            }
            if arg == OsStr::new("--new-window") {
                new_window = true;
                continue;
            }
            if let Some(text) = arg.to_str() {
                if let Some(rest) = text.strip_prefix("--new-window=") {
                    if rest.is_empty() {
                        return Err("option '--new-window' requires a path.".into());
                    }
                    if path.is_some() {
                        return Err("only one path can be opened at a time.".into());
                    }
                    path = Some(OsString::from(rest));
                    new_window = true;
                    continue;
                }
            }
            if let Some(text) = arg.to_str() {
                if text.starts_with('-') && text.len() > 1 {
                    return Err(format!("unknown option '{text}'."));
                }
            }
        }
        if path.is_some() {
            return Err(format!(
                "unexpected argument '{}'; only one path can be opened at a time.",
                arg.to_string_lossy()
            ));
        }
        path = Some(arg);
    }

    if new_window && path.is_none() {
        return Err("option '--new-window' requires a path.".into());
    }

    Ok(CliCommand::Open { path, new_window })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<CliCommand, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_commands() {
        assert_eq!(
            parse(&[]),
            Ok(CliCommand::Open {
                path: None,
                new_window: false
            })
        );
        assert_eq!(
            parse(&["."]),
            Ok(CliCommand::Open {
                path: Some(OsString::from(".")),
                new_window: false
            })
        );
        assert_eq!(
            parse(&[r"C:\File Azis"]),
            Ok(CliCommand::Open {
                path: Some(OsString::from(r"C:\File Azis")),
                new_window: false
            })
        );
        assert_eq!(
            parse(&["--new-window", r"C:\File Azis\a.txt"]),
            Ok(CliCommand::Open {
                path: Some(OsString::from(r"C:\File Azis\a.txt")),
                new_window: true
            })
        );
        assert_eq!(
            parse(&[r"--new-window=C:\A B"]),
            Ok(CliCommand::Open {
                path: Some(OsString::from(r"C:\A B")),
                new_window: true
            })
        );
        assert_eq!(
            parse(&["--", "-odd name"]),
            Ok(CliCommand::Open {
                path: Some(OsString::from("-odd name")),
                new_window: false
            })
        );
        assert_eq!(parse(&["--help"]), Ok(CliCommand::Help));
        assert_eq!(parse(&["-h"]), Ok(CliCommand::Help));
        assert_eq!(parse(&["--version"]), Ok(CliCommand::Version));
        assert_eq!(parse(&["-V"]), Ok(CliCommand::Version));
    }

    #[test]
    fn rejects_invalid_usage() {
        assert!(parse(&["--unknown"])
            .unwrap_err()
            .contains("unknown option"));
        assert!(parse(&["--new-window"])
            .unwrap_err()
            .contains("requires a path"));
        assert!(parse(&["a", "b"]).unwrap_err().contains("only one path"));
        assert!(parse(&["--new-window", "a", "b"])
            .unwrap_err()
            .contains("only one path"));
    }

    #[test]
    fn help_and_version_text_are_informative() {
        let help = help_text();
        assert!(help.contains("lotus --new-window <path>"));
        assert!(help.contains("lotus --help"));
        assert!(help.contains("parent directory"));
        assert_eq!(
            version_text(),
            format!("lotus {}\n", env!("CARGO_PKG_VERSION"))
        );
    }
}
