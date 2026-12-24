# Lotus File Explorer

**A fast, lightweight, keyboard-driven Windows File Explorer alternative built with Rust and [Slint](https://slint.dev).**

![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust-CE422B?style=flat-square)
![UI: Slint](https://img.shields.io/badge/UI-Slint%201.16-2379F4?style=flat-square)
![Release](https://img.shields.io/badge/release-v0.2.0-4F5BD5?style=flat-square)

Lotus combines familiar Windows 10/11 File Explorer workflows with a clean,
minimal productivity UI inspired by Notion and Linear. It ships as a native
Windows desktop app with **tabs, split panes, Command Palette, Go to Path fuzzy
launcher, Batch Rename, Git status indicators, a WizTree-inspired Storage
Analyzer, and a single-instance CLI**—without modifying or hooking
`explorer.exe`.

## Download & Install

Grab the latest Windows x64 installer (`Lotus-Setup-0.2.0.exe`) and SHA-256
checksum from **[GitHub Releases](https://github.com/zuraLagiNgoding/lotus-file-explorer/releases)**.

- Per-user install by default (no administrator privileges required).
- Automatically adds the `lotus` CLI launcher to your `PATH` (and removes it on uninstall).
- Preserves your settings and tabs in `%APPDATA%\Lotus\config.json` across upgrades.

> **Note:** Releases are currently **not code-signed**. Windows Defender
> SmartScreen may display a prompt on first launch (*More info → Run anyway*).

## Why Lotus?

- **Fast & native**: Built in Rust with background directory scanning (`FindFirstFileExW`), virtualized lists, and zero Electron/WebView overhead.
- **Keyboard-first**: Centralized conflict-free shortcut registry, Command Palette (`Ctrl+Shift+P`), and terminal-style Go to Path prompt (`Ctrl+Space`).
- **Safe Windows integration**: Copy, move, and delete go through `IFileOperation` (native progress, conflict dialogs, Recycle Bin); renames never overwrite silently.
- **Developer-friendly**: Read-only Git status badges & branch summary, one-command `Open in Terminal`, and a `lotus` CLI that opens folders or selects files in the active window.

## Features

### Navigation, Tabs & Split Panes
- Custom title bar with integrated tabs, drag/reorder, session persistence, Aero Snap, and native window controls
- **Split panes** (vertical & horizontal, up to 4 panes per tab) with resize dividers, pane swap, detach-to-new-window, and `F6` focus cycling
- Collapsible sidebar with Home, known folders (Desktop, Downloads, Documents, Pictures, Music, Videos), This PC, drives, and pinned folders
- Home dashboard with Quick Access pinned folders, drive usage cards, and Recent Files
- Breadcrumb address bar (`Ctrl+L` / `Alt+D` / `F4`) with `%ENV%` variable expansion
- Live directory watching (`ReadDirectoryChangesW`) and full Back / Forward / Up history

### Productivity Tools
- **Command Palette** (`Ctrl+Shift+P`): Categorized, searchable launcher for file, view, tool, and settings commands with shortcut badges and clear unavailable reasons
- **Go to Path Prompt** (`Ctrl+Space`): Debounced fuzzy folder matching, live suggestions, persisted history, inline ghost completion (`Right` to accept), relative paths, and `Tab` / `Shift+Tab` completion
- **Batch Rename**: Bulk-rename selected files and folders with live before/after preview separating stem and extension
  - Rules: Find & Replace (optional match case), Prefix & Suffix, Sequential Numbering (start/step/pad/separator), Stem Casing (lower/UPPER/Title), and Extension handling (Preserve/Replace/lower/UPPER)
  - Inline validation for invalid characters, reserved Windows names, 260-char path limits, batch duplicates, and existing-file collisions
  - Safe two-phase execution (handles case-only renames and swaps like `a.txt ↔ b.txt`), per-item result report, and `Ctrl+Z` undo
- **Git Integration** *(read-only)*: Zero-overhead `.git` detection (normal repos, worktrees, submodules, nested repos), branch/ahead/behind/change summary in the status bar, and `M`/`A`/`D`/`R`/`U`/`!` badges in Details and Grid views with ancestor folder bubbling
- **Storage Analyzer** *(read-only)*: Right-click any drive → **Analyze Storage** (or run *Analyze Drive* from the Command Palette) for a bounded parallel disk-usage scan with live progress, cancellation, skipped/inaccessible reporting, logical-size stats, sortable hierarchy list, squarified treemap, and *Open in Lotus* / *Reveal in Parent* actions

### Browsing & File Operations
- Details view (sortable, resizable columns, natural sorting) and Grid view with native Shell thumbnails
- Instant current-folder filtering plus fast parallel deep subfolder search
- Right **Inspector / Preview panel** (`Ctrl+P`) with image previews, UTF-8 text/code snippets, folder counts, `.lnk` targets, metadata, and an expanded preview modal
- Native Windows icons, drag-and-drop in and out (Explorer copy/move rules), system clipboard (`CF_HDROP`), `.lnk` folder shortcut resolution, Recycle Bin delete (`Delete`) & confirmed permanent delete (`Shift+Delete`), and native Shell context menu (`Shift+F10`) with merged Lotus actions
- In-app undo (`Ctrl+Z`) for Lotus-initiated renames, batch renames, and moves
- Light / Dark / System theme (follows live Windows theme changes) and hidden files toggle

## Command-line Launcher (`lotus`)

Forward folders or files to a running Lotus window over `WM_COPYDATA`, or launch
`lotus-gui.exe` if Lotus is not already running.

```powershell
lotus                                # launch or focus Lotus
lotus .                              # open the current directory
lotus "C:\Users\me\report final.txt" # open parent folder and select the file
lotus --new-window "D:\Projects"     # always open in a new window
lotus --help
lotus --version
```

For local release builds, add `target\release` to your user PATH with:

```powershell
.\scripts\install-cli.ps1            # add to user PATH
.\scripts\install-cli.ps1 -Remove    # remove from user PATH
```

## Keyboard Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+Space` | Open / close Go to Path prompt |
| `Ctrl+Shift+P` | Open / close Command Palette |
| `Ctrl+T` / `Ctrl+N` | New tab |
| `Ctrl+W` | Close tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+Shift++` / `Ctrl+Shift+-` | Split pane vertically / horizontally |
| `F6` | Focus next split pane |
| `Alt+Left` / `Alt+Right` | Back / forward |
| `Alt+Up`, `Backspace` | Up one level |
| `F5`, `Ctrl+R` | Refresh |
| `Ctrl+L`, `Alt+D`, `F4` | Edit address bar |
| `Ctrl+F`, `Ctrl+E` | Search files |
| `Ctrl+Z` | Undo rename / batch rename / move |
| `Enter` | Open selection |
| `Space` | Preview selected item |
| `F2` | Rename |
| `Delete` / `Shift+Delete` | Move to Recycle Bin / delete permanently |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+A`, `Esc` | Select all / clear selection |
| Arrows, `Home`/`End`, `PageUp`/`PageDown` | Move selection (`Shift` to extend) |
| Letters / digits | Type-to-select |
| `Ctrl+P` | Toggle Inspector / Preview panel |
| `Alt+Enter` | Properties |
| `Shift+F10` / `Menu` | Native Windows Shell context menu |

Shortcut labels in menus and the Command Palette come from one centralized
registry (`src/shortcuts.rs`). Normalized conflict detection is verified by tests.

## Requirements & Build from Source

- **Windows 10 or 11 (x64)**
- **Rust 1.88+** (MSVC toolchain): `rustup default stable-x86_64-pc-windows-msvc`
- OpenGL-capable graphics driver (or set `SLINT_BACKEND=winit-software`)

```powershell
git clone https://github.com/zuraLagiNgoding/lotus-file-explorer.git
cd lotus-file-explorer
cargo run                     # debug GUI build
cargo test                    # unit + integration tests (touch only %TEMP%)
cargo build --release         # builds target\release\lotus.exe and lotus-gui.exe
```

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md): modules, threading model, and data flow
- [DEVELOPMENT.md](DEVELOPMENT.md): workflow, conventions, and dependencies
- [ROADMAP.md](ROADMAP.md): completed milestones, status, and known issues
- [docs/LOTUS_ROADMAP.md](docs/LOTUS_ROADMAP.md): feature roadmap (Phases 1–5)
- [AGENTS.md](AGENTS.md): instructions for AI coding agents

## Licenses

Icons: [Lucide](https://lucide.dev) (ISC, see `ui/icons/LICENSE-lucide.txt`).

Slint offers GPLv3, a royalty-free license (requiring visible "Made with Slint"
attribution), and commercial licenses. Lotus has not chosen its own license yet;
see [ROADMAP.md](ROADMAP.md), "Open decisions".
