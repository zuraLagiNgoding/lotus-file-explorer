// Lotus - a modern, lightweight file manager for Windows.
// Release builds use the GUI subsystem (no console window).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod batch_rename;
mod command_palette;
mod config;
mod format;
mod fs_scan;
mod git;
mod location;
mod media;
mod path_prompt;
mod preview;
mod shortcuts;
mod storage_analyzer;
mod tabs;
mod win;

use lotus::cli_target::OpenTarget;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::ComponentHandle;
use std::path::PathBuf;
use std::time::Duration;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    // Small blocking pool: directory listing, icons, thumbnails and Shell file
    // operations all run here, never on the UI thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(8)
        .thread_name("lotus-worker")
        .build()
        .expect("failed to start the Tokio runtime");

    // Startup mode:
    // - `--detach <loc> [--pos <x>,<y>]` -> single detached tab
    // - `--detach-split <v|h> <loc1> <loc2> [--pos <x>,<y>]` -> split detached tab
    // - `<folder>` -> restore session and open/activate folder
    // - (none) -> restore session
    let startup = parse_startup_mode();

    win::icons::init();
    let ui = AppWindow::new()?;
    let initial_pos = startup.pos;
    app::Controller::install(&ui, runtime.handle().clone(), startup.mode);

    // The native window only exists once the event loop is running, and the
    // backend may need a few iterations before it can hand out the HWND.
    install_owner_window(&ui, initial_pos);

    ui.run()?;
    runtime.shutdown_background();
    Ok(())
}

struct ParsedStartup {
    mode: app::StartupMode,
    pos: Option<(i32, i32)>,
}

fn parse_startup_mode() -> ParsedStartup {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let mut pos: Option<(i32, i32)> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pos" {
            if let Some(val) = args.get(i + 1) {
                if let Some((xs, ys)) = val.split_once(',') {
                    if let (Ok(x), Ok(y)) = (xs.parse::<i32>(), ys.parse::<i32>()) {
                        pos = Some((x, y));
                    }
                }
            }
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    let mut new_window = false;
    let mut open_dir: Option<String> = None;
    let mut open_file: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--new-window" => {
                new_window = true;
                i += 1;
            }
            "--open-dir" if i + 1 < rest.len() => {
                open_dir = Some(rest[i + 1].clone());
                i += 2;
            }
            "--open-file" if i + 1 < rest.len() => {
                open_file = Some(rest[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }
    let mode = if let Some(dir) = open_dir {
        app::StartupMode::OpenTarget {
            target: OpenTarget::Directory(PathBuf::from(dir)),
            detached: new_window,
        }
    } else if let Some(file) = open_file {
        let file = PathBuf::from(file);
        let Some(parent) = file.parent().map(PathBuf::from) else {
            eprintln!("lotus: invalid path for --open-file: \"{}\"", file.display());
            std::process::exit(2);
        };
        app::StartupMode::OpenTarget {
            target: OpenTarget::File { parent, file },
            detached: new_window,
        }
    } else {
        match rest.first().map(String::as_str) {
            Some("--detach") if rest.len() >= 2 => {
                app::StartupMode::Detach(location::Location::from_key(&rest[1]))
            }
            Some("--detach-tree") if rest.len() >= 2 => {
                app::StartupMode::DetachEncoded(rest[1].clone())
            }
            Some("--detach-split") if rest.len() >= 4 => {
                let orient = tabs::SplitOrientation::from_code(&rest[1])
                    .unwrap_or(tabs::SplitOrientation::Vertical);
                let locs: Vec<location::Location> = rest[2..]
                    .iter()
                    .take(tabs::MAX_SPLIT_PANES)
                    .map(|k| location::Location::from_key(k))
                    .collect();
                app::StartupMode::DetachSplit(orient, locs)
            }
            Some(path) => {
                app::StartupMode::OpenInSession(location::Location::from_key(path))
            }
            None => app::StartupMode::Session,
        }
    };
    ParsedStartup { mode, pos }
}

/// Hands the native window handle to the controller as soon as the backend can
/// provide it. The handle is not available during the first event-loop
/// iterations, and everything Shell-related (context menus, file operations,
/// the custom title bar, drag & drop) needs it.
fn install_owner_window(ui: &AppWindow, initial_pos: Option<(i32, i32)>) {
    fn attempt(weak: slint::Weak<AppWindow>, tries: u32, initial_pos: Option<(i32, i32)>) {
        slint::Timer::single_shot(Duration::from_millis(16), move || {
            let Some(ui) = weak.upgrade() else { return };
            let owner = native_window(&ui);
            if owner.0 != 0 {
                app::set_owner_window(owner);
                if let Some((x, y)) = initial_pos {
                    win::system::set_window_pos(owner, x, y);
                }
            } else if tries < 120 {
                attempt(ui.as_weak(), tries + 1, initial_pos);
            } else {
                eprintln!("lotus: could not obtain the native window handle");
            }
        });
    }
    attempt(ui.as_weak(), 0, initial_pos);
}

fn native_window(ui: &AppWindow) -> win::OwnerWindow {
    let handle = ui.window().window_handle();
    match handle.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => win::OwnerWindow(h.hwnd.get()),
        _ => win::OwnerWindow::default(),
    }
}
