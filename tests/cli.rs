use std::ffi::OsStr;
use std::process::{Command, Output};

fn lotus<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(env!("CARGO_BIN_EXE_lotus"))
        .args(args)
        .output()
        .expect("run lotus CLI")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn help_and_version_print_to_stdout() {
    let help = lotus(["--help"]);
    assert!(help.status.success());
    let help_text = stdout(&help);
    assert!(help_text.contains("Usage:"), "{help_text}");
    assert!(
        help_text.contains("lotus --new-window <path>"),
        "{help_text}"
    );
    assert!(help_text.contains("parent directory"), "{help_text}");
    assert!(help.stderr.is_empty());

    let version = lotus(["--version"]);
    assert!(version.status.success());
    assert_eq!(
        stdout(&version),
        format!("lotus {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(version.stderr.is_empty());
}

#[test]
fn invalid_usage_exits_with_code_2() {
    let unknown = lotus(["--unknown"]);
    assert_eq!(unknown.status.code(), Some(2));
    let err = stderr(&unknown);
    assert!(err.contains("lotus: unknown option '--unknown'."), "{err}");
    assert!(err.contains("Try 'lotus --help' for usage."), "{err}");

    let missing_path = lotus(["--new-window"]);
    assert_eq!(missing_path.status.code(), Some(2));
    assert!(
        stderr(&missing_path).contains("requires a path"),
        "{missing_path:?}"
    );

    let extra = lotus(["one", "two"]);
    assert_eq!(extra.status.code(), Some(2));
    assert!(stderr(&extra).contains("only one path"), "{extra:?}");
}

#[test]
fn invalid_paths_exit_with_code_1_before_contacting_lotus() {
    let root = std::env::temp_dir().join(format!("lotus-cli-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let missing = root.join("missing file.txt");

    let output = Command::new(env!("CARGO_BIN_EXE_lotus"))
        .current_dir(&root)
        .arg(&missing)
        .output()
        .expect("run lotus CLI");
    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(err.starts_with("lotus: "), "{err}");
    assert!(err.contains("is not available"), "{err}");

    let empty = lotus([""]);
    assert_eq!(empty.status.code(), Some(1));
    assert!(
        stderr(&empty).contains("The path cannot be empty."),
        "{empty:?}"
    );

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn accepts_a_path_with_spaces_as_one_argument() {
    let root = std::env::temp_dir().join(format!("lotus-cli-test-space-{}", std::process::id()));
    let folder = root.join("Folder With Spaces");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&folder).unwrap();

    // Just parse path handling: a path that does not exist must fail cleanly
    // instead of treating the spaces as multiple arguments.
    let missing = folder.join("not there.txt");
    let output = Command::new(env!("CARGO_BIN_EXE_lotus"))
        .arg(&missing)
        .output()
        .expect("run lotus CLI");
    assert_eq!(output.status.code(), Some(1));
    let err = stderr(&output);
    assert!(err.contains("not there.txt"), "{err}");
    assert!(!err.contains("only one path"), "{err}");

    std::fs::remove_dir_all(&root).unwrap();
}
