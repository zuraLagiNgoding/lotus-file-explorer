//! Console CLI for launching Lotus or forwarding a file/folder to an existing
//! Lotus window.

use std::process::{Command, ExitCode, Stdio};

use lotus::cli_args::{help_text, parse_args, version_text, CliCommand};
use lotus::cli_ipc::{find_lotus_window, send_cli_ipc};
use lotus::cli_target::{resolve_cli_path, verify_target_path, OpenTarget};
use lotus::ipc::CliIpcMsg;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(message)) => {
            eprintln!("lotus: {message}");
            eprintln!("Try 'lotus --help' for usage.");
            ExitCode::from(2)
        }
        Err(CliError::Runtime(message)) => {
            eprintln!("lotus: {message}");
            ExitCode::from(1)
        }
    }
}

enum CliError {
    Usage(String),
    Runtime(String),
}

impl From<String> for CliError {
    fn from(message: String) -> Self {
        CliError::Runtime(message)
    }
}

fn run() -> Result<(), CliError> {
    let command = parse_args(std::env::args_os().skip(1)).map_err(CliError::Usage)?;
    let (path, new_window) = match command {
        CliCommand::Help => {
            print!("{}", help_text());
            return Ok(());
        }
        CliCommand::Version => {
            print!("{}", version_text());
            return Ok(());
        }
        CliCommand::Open { path, new_window } => (path, new_window),
    };

    let target = match path {
        Some(raw) => {
            let cwd = std::env::current_dir()
                .map_err(|err| format!("could not determine the current directory: {err}"))?;
            let resolved = resolve_cli_path(&raw.to_string_lossy(), &cwd)?;
            Some(verify_target_path(&resolved)?)
        }
        None => None,
    };

    if new_window {
        let target = target.ok_or_else(|| "option '--new-window' requires a path.".to_string())?;
        return launch_gui(&target, true);
    }

    if let Some(hwnd) = find_lotus_window() {
        let message = match &target {
            Some(target) => CliIpcMsg::Open(target.clone()),
            None => CliIpcMsg::Activate,
        };
        if send_cli_ipc(hwnd, &message) {
            return Ok(());
        }
        return Err(CliError::Runtime(
            "could not communicate with the running Lotus window.".to_string(),
        ));
    }

    launch_gui_optional(target.as_ref(), false)
}

fn launch_gui(target: &OpenTarget, new_window: bool) -> Result<(), CliError> {
    launch_gui_optional(Some(target), new_window)
}

fn launch_gui_optional(target: Option<&OpenTarget>, new_window: bool) -> Result<(), CliError> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("could not locate the Lotus executable: {err}"))?;
    let gui = exe.with_file_name("lotus-gui.exe");
    if !gui.is_file() {
        return Err(CliError::Runtime(format!(
            "could not find the Lotus GUI executable \"{}\".",
            gui.display()
        )));
    }
    let mut command = Command::new(&gui);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(target) = target {
        match target {
            OpenTarget::Directory(dir) => {
                command.arg("--open-dir").arg(dir);
            }
            OpenTarget::File { file, .. } => {
                command.arg("--open-file").arg(file);
            }
        }
        if new_window {
            command.arg("--new-window");
        }
    }
    command.spawn().map_err(|err| {
        CliError::Runtime(format!(
            "could not start Lotus (\"{}\"): {err}",
            gui.display()
        ))
    })?;
    Ok(())
}
