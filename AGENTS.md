# Instructions for AI Coding Agents

Lotus is a Windows file manager in Rust + Slint. The repository and these docs
are the source of truth, not earlier conversation history.

## Before you change anything

1. Read this file, then `ROADMAP.md` (current milestone, known issues, what
   is unverified), then `ARCHITECTURE.md` and `DEVELOPMENT.md`.
2. Inspect the code you will touch. Do not assume earlier work is complete or
   correct. Check it.
3. Verify the build: `cargo check`, `cargo clippy --all-targets`, `cargo test`.
4. Identify the last completed milestone in `ROADMAP.md` and work **only** on
   the task the user explicitly requested.

## Working rules

- Work on the current milestone only. Do not start the next milestone or add
  unrelated features without an explicit request.
- Do not refactor working code without a reason tied to the task.
- Never leave the project uncompilable. Keep clippy warning-free.
- When a milestone is complete: stop, update `ROADMAP.md` (done / remaining /
  known issues), `ARCHITECTURE.md` (if the design changed), `DEVELOPMENT.md`
  (if workflow/deps changed), this file (if rules changed), and give a handoff
  summary (completed work, files, decisions, test results, known issues,
  suggested next milestone, instructions for the next agent).

## Project-specific rules

- **No emoji as icons, ever.** Use Lucide SVGs (`ui/icons/`, registered in
  `ui/theme.slint`) or native Shell icons (`src/win/icons.rs`).
- **Follow the Windows 11 Explorer look.** Use `Theme` tokens and existing
  widgets. Don't invent a new design system, add gradients or flashy animations.
- **Shortcuts live in `src/shortcuts.rs`.** Keep the `keys` `FocusScope` in
  `ui/app.slint` in sync with the registry. Menus and the Command Palette use
  registry labels; don't hardcode shortcut text elsewhere. Conflicts fail tests.
- **Filesystem safety**: never overwrite silently, never delete without
  confirmation, never delete unexpected paths. Use `IFileOperation`
  (`win::shell::run_file_operation`) for copy/move/delete and
  `win::shell::rename_no_replace` for renames. Validate names with
  `format::validate_file_name`.
- **Never block the UI thread.** Background work goes through
  `Controller::spawn_bg` (sets up COM), and results come back with `app::post`.
  Tag results with tab id + generation like `load_tab` does.
- **Win32 code lives in `src/win/`** only. No Slint types in there.
- Do not modify or hook `explorer.exe`. Lotus is an alternative, not a
  replacement.
- Branding: the product name is **Lotus** everywhere (window title, docs, metadata).
- Slint is pinned to `=1.16.1` (toolchain Rust 1.90). Upgrade only together
  with `slint-build` and only if `rustc --version` ≥ the new MSRV.

## Testing UI changes

- Run `cargo run -- "<folder>"` and look at the result. Debug builds log UI
  commands to stderr.
- If you automate the UI, **only send input to Lotus's own windows**
  (e.g. `PostMessage` to its HWNDs). Never use global input injection
  (`SendKeys`, `SendInput`, `mouse_event`): Windows may keep another app in the
  foreground, and the input then goes to the user's other applications.
- `PostMessage` of `WM_KEYDOWN` / `WM_CHAR` to the main HWND works for keys
  without modifiers (arrows, F2, Delete, Enter, letters). Ctrl/Shift/Alt
  combinations can't be simulated this way (winit reads the real key state),
  and clicks on Slint popup-menu items don't register.
- Running Lotus changes the saved session (tabs) in `%APPDATA%\Lotus\config.json`.
  Back the file up before UI testing and restore it afterwards.
- Do not run destructive UI tests against real user folders. Use a scratch
  folder under `%TEMP%`.
- Tests must not touch the Recycle Bin or user data.

## Where things are

- CLI entry point: `src/bin/lotus.rs`; shared CLI/IPC logic in `src/cli_args.rs`,
  `src/cli_target.rs`, `src/ipc.rs`, `src/win/cli_ipc.rs`.
- GUI entry point: `src/main.rs` (`lotus-gui.exe`); startup target handling in
  `Controller::install` (`src/app/mod.rs`) and CLI IPC in `Controller::handle_cli_ipc`.
- PATH setup: `installer/lotus.iss` and `scripts/install-cli.ps1`.
- UI interface (all properties/callbacks): `ui/app.slint` → `AppWindow`.
- Command dispatch: `Controller::command` in `src/app/commands.rs` (`src/app/`).
- Listing pipeline: `Controller::load_tab` (`src/app/mod.rs`) → `fs_scan::scan_dir` →
  `listing_ready` → `Tab::set_entries`.
- Selection/sort/filter: `src/tabs.rs`.
- Settings: `src/config.rs` (`%APPDATA%\Lotus\config.json`).
