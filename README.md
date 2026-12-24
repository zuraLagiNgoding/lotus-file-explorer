# Lotus

Lotus is a lightweight, fast file manager for Windows, written in Rust with a
[Slint](https://slint.dev) UI. It is a modern **alternative** to File Explorer,
not a replacement: it never modifies or hooks `explorer.exe`.

The interface combines familiar Windows File Explorer navigation patterns with a
**Minimal Productivity** aesthetic inspired by Notion and Linear: a custom title
bar with integrated tabs and window controls, a collapsible sidebar, breadcrumb
address bar, compact action bar, Details and Grid views, an always-visible right
Inspector/Preview panel, split panes, and cohesive Light and Dark themes.

## Features

### Navigation and layout

- Custom title bar with integrated tabs, drag/reorder, Aero Snap, double-click
  maximize, and native window controls
- Persistent tabs and session restoration; split panes (vertical/horizontal,
  up to four panes per tab) with pane move-to-new-tab and focus switching
- Sidebar with Home, Desktop, Downloads, Documents, Pictures, Music, Videos,
  This PC, all drives, and user-pinned folders
- Home page with Quick Access pinned folders, Storage drive cards (free space
  bars), and Recent Files; This PC page
- Breadcrumb address bar; click empty space or press `Ctrl+L` / `Alt+D` / `F4`
  to type a path, with `%ENV%` variable expansion
- Back / forward / up history, refresh, and live directory watching
  (`ReadDirectoryChangesW`) that updates open folders when files change
  externally
- **Go to Path prompt** (`Ctrl+Space`): terminal-style path entry with debounced
  fuzzy matching, live suggestions, persisted path history, ghost inline
  completion, relative paths, and `Tab` / `Shift+Tab` completion
- **Command Palette** (`Ctrl+Shift+P`): searchable launcher for file, view,
  tool, and settings commands with categories, shortcut hints, dynamic
  unavailable reasons, and keyboard-only Up/Down/Enter navigation
- **Settings overlay**: toggle theme, hidden files, and the Inspector/Preview
  panel from Open Settings in the Command Palette
- **Command-line launcher (`lotus`)**: open a folder or select a file in an
  existing Lotus window from a terminal, or open a path in a new window

### Browsing and file operations

- Details view (sortable and resizable columns, natural sorting) and Grid view
  with native Shell thumbnails
- Live filter of the current folder plus fast deep subfolder search
- Type-to-select: typing a name jumps to the matching item
- Selection with click, `Ctrl+click`, `Shift+click`, marquee drag, rubber-band
  auto-scroll, `Ctrl+A`, and arrow keys
- Right Inspector / Preview panel (`Ctrl+P`) with high-res image previews,
  UTF-8 text/code snippets, folder contents counts, `.lnk` targets, and file
  metadata, plus an expanded preview modal
- Native Windows file icons, type names, and locale date format
- New folder and new text document, inline rename (`F2`), cut / copy / paste
  (`CF_HDROP` + `Preferred DropEffect`), and delete to the Recycle Bin
  (`Shift+Delete` deletes permanently), with confirmation dialogs
- Copy, move, and delete use the Windows Shell engine (`IFileOperation`) for
  native progress, conflict dialogs, undo, and Recycle Bin handling
- In-app undo (`Ctrl+Z`) for Lotus-initiated renames and moves
- Drag and drop files in (`WM_DROPFILES`) and out (`DoDragDrop`) with Explorer's
  rules: same drive moves, other drive copies, `Shift` moves, `Ctrl` copies
- `.lnk` folder shortcuts resolve and open directly inside Lotus
- Open with the default app, native Properties dialog (`Alt+Enter`), and the
  native Windows Shell context menu (`Shift+F10`) with merged Lotus actions
- Hidden files toggle and Light / Dark / System theme (persisted, follows live
  Windows theme changes)
- Background loading and manual row virtualization keep large folders
  responsive

## Go to Path prompt

Press `Ctrl+Space` to open the **Go to Path** overlay. Type any absolute or
relative path and press `Enter`; files open in their parent folder with the item
selected.

- Suggestions update while typing after a short debounce, using case-insensitive
  fuzzy matching ranked by prefix, word boundary, and consecutive runs
- `Up` / `Down` cycles through suggestions and previews the candidate path
- `Tab` extends the longest common prefix, then cycles candidates; `Shift+Tab`
  cycles backward
- The top matching folder shows a grey ghost completion suffix; press `Right`
  to accept it
- With an empty input, previously opened prompt paths are shown from history
- `Ctrl+Backspace` deletes one path segment at a time
- `Esc` or `Ctrl+Space` closes the prompt

## Command-line launcher

The `lotus` CLI forwards paths to a running Lotus window through `WM_COPYDATA`.
If Lotus is not running, it starts `lotus-gui.exe` with the requested target.
When the target is a file, Lotus opens its parent folder and selects the file.

```powershell
lotus                                # launch or focus Lotus
lotus .                              # open the current directory
lotus "C:\Users\me\report final.txt" # open parent folder and select the file
lotus --new-window "D:\Projects"     # always open a new window
lotus --help
lotus --version
```

Relative paths, forward slashes, spaces, drive roots, and UNC paths are
accepted. Invalid paths print an error and exit with a non-zero status.

The Windows installer adds the Lotus install folder to PATH. For a local build,
run `cargo build --release` and then:

```powershell
.\scripts\install-cli.ps1            # adds target\release to the user PATH
.\scripts\install-cli.ps1 -Remove    # removes it again
```

Open a new terminal after changing PATH.

## Requirements

- Windows 10 or 11 (x64)
- Rust **1.88 or newer** (MSVC toolchain):
  `rustup default stable-x86_64-pc-windows-msvc`
- Graphics driver with OpenGL support (Slint's default FemtoVG renderer). Set
  `SLINT_BACKEND=winit-software` to fall back to the software renderer.

## Build and run

```powershell
cargo run                     # debug GUI build, opens Home
cargo run -- "C:\Windows"     # open a folder directly in the GUI
cargo run --bin lotus -- --help        # run the CLI launcher
cargo build --release         # builds target\release\lotus.exe and lotus-gui.exe
cargo test                    # unit + integration tests (touch only %TEMP%)
```

Settings, session tabs, and Path Prompt history are stored in
`%APPDATA%\Lotus\config.json`.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+Space` | Open / close the Go to Path prompt |
| `Ctrl+Shift+P` | Open / close the Command Palette |
| `Ctrl+T`, `Ctrl+N` | New tab |
| `Ctrl+W` | Close tab (closes Lotus on the last tab) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+Shift++` / `Ctrl+Shift+-` | Split pane vertically / horizontally |
| `F6` | Focus the next split pane |
| `Alt+Left` / `Alt+Right` | Back / forward |
| `Alt+Up`, `Backspace` | Up one level |
| `F5`, `Ctrl+R` | Refresh |
| `Ctrl+L`, `Alt+D`, `F4` | Edit address |
| `Ctrl+F`, `Ctrl+E` | Search this folder |
| `Ctrl+Z` | Undo Lotus-initiated rename / move |
| `Enter` | Open selection |
| `Space` | Preview single selected item (Home) |
| `F2` | Rename |
| `Delete` / `Shift+Delete` | Recycle / delete permanently |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+A`, `Esc` | Select all, clear selection |
| Arrows, `Home` / `End`, `PageUp` / `PageDown` | Move the selection |
| `Shift` + the keys above | Extend the selection |
| Letters / digits | Jump to the item whose name starts with them |
| `Ctrl+P` | Toggle Inspector / Preview panel |
| `Alt+Enter` | Properties (single or multi-selection) |
| `Shift+F10` / `Menu` | Native Windows Shell context menu |

Shortcut labels in menus and the Command Palette come from one registry
(`src/shortcuts.rs`). Conflicting bindings are rejected by tests, and focused
text fields, rename inputs, search/address inputs, and dialogs retain their
normal key behavior.

Inside the Go to Path prompt: `Up` / `Down` select a suggestion, `Tab` /
`Shift+Tab` complete or cycle, `Right` accepts ghost completion,
`Ctrl+Backspace` deletes a path segment, `Enter` opens, and `Esc` closes.

Inside the Command Palette: type to filter actions; `Up` / `Down` select,
`Enter` runs, `Esc` closes, and `Ctrl+Shift+P` toggles the palette. Disabled
actions show why they are unavailable (for example, select a file first, or the
folder is not open).

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md): modules, threading, data flow
- [DEVELOPMENT.md](DEVELOPMENT.md): workflow, conventions, dependencies
- [ROADMAP.md](ROADMAP.md): milestones, status, known issues
- [docs/path-prompt-plan.md](docs/path-prompt-plan.md): Path Prompt design and
  implementation plan
- [AGENTS.md](AGENTS.md): instructions for AI coding agents

## Licenses

Icons: [Lucide](https://lucide.dev) (ISC, see `ui/icons/LICENSE-lucide.txt`).

Slint offers GPLv3, a royalty-free license (which requires visible "Made with
Slint" attribution), and commercial licenses. Lotus has not chosen its own
license yet; see [ROADMAP.md](ROADMAP.md), "Open decisions".
