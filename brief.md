# Project: Lotus — Modern Windows File Explorer Alternative

Act as a senior Rust desktop application engineer and software architect.

Build **Lotus**, a lightweight, high-performance Windows file manager using Rust.

Lotus will initially serve as a modern alternative to Windows File Explorer, NOT a replacement for Windows Explorer or `explorer.exe`.

## 1. Product Identity & Design Direction

**Application Name:** Lotus

Use this Reddit image as the primary visual reference:

https://www.reddit.com/media?url=https%3A%2F%2Fpreview.redd.it%2Fredesigned-file-explorer-v0-qr815nfao5t61.png%3Fwidth%3D1080%26crop%3Dsmart%26auto%3Dwebp%26s%3D7af17385595e537bde961d066aee2575d0ef5556

The design should closely follow the visual language of modern Windows 11 File Explorer.

Key principles:
- Familiar Windows Explorer layout and interaction patterns.
- Clean, minimal, and professional interface.
- Native Windows-inspired visual elements.
- Proper spacing, alignment, typography, and visual hierarchy.
- Subtle borders, rounded corners, and restrained use of accent colors.
- Support both light and dark themes.
- Avoid unnecessary gradients, excessive animations, or AI-generated-looking UI.
- Prioritize usability over visual experimentation.

### Iconography Rules (IMPORTANT)

Never use emojis as UI icons.

All icons throughout Lotus must use actual vector or native icons.

Preferred approach:
- Use a consistent Lucide icon set or another suitable professional icon library compatible with Slint.
- Use SVG assets or properly integrated vector icons.
- Use native Windows file and folder icons where appropriate.
- Maintain consistent icon sizing, stroke weight, alignment, and visual style.
- Use appropriate file-type icons for different extensions.
- Use real icons for navigation, toolbar actions, context menus, buttons, status indicators, and system actions.

Do not use emoji characters as substitutes for icons under any circumstances.

File thumbnails and actual image previews are allowed because they represent real file content, not decorative icons.

Do not invent an entirely different design system. The goal is to create a refined Windows Explorer experience.

## 2. Technology Stack

- Language: Rust
- Desktop UI: Slint
- Async runtime: Tokio
- Windows API integration: windows-rs
- Serialization: Serde
- Database: SQLite (only when persistence or indexing requires it)
- Filesystem operations: Rust standard library and appropriate async abstractions.

Keep the architecture modular and maintainable.

Do not introduce Electron, Tauri, or web-based UI frameworks.

## 3. Core Application Layout

Implement a familiar Explorer layout.

### Navigation Sidebar
- Home
- Desktop
- Downloads
- Documents
- Pictures
- Music
- Videos
- This PC
- Available drives
- Pinned and favorite locations.

### Main Content Area
- File and folder browsing.
- Grid and Details/List views.
- File and folder icons.
- Image thumbnails where applicable.
- Sorting by name, date modified, type, and size.
- Ascending and descending sorting.
- File selection and multi-selection.
- Double-click to open files and folders.
- Context menu for common file operations.

### Top Navigation
- Back and forward navigation.
- Up one directory.
- Refresh.
- Breadcrumb address bar.
- Search within the current directory.
- View options.
- New folder and common action buttons.

### Tab System
- Multiple directory tabs.
- Open, close, and switch tabs.
- Preserve each tab's current directory.
- Support keyboard shortcuts such as Ctrl+T and Ctrl+W.

## 4. Functional Requirements

The application must interact with the actual Windows filesystem.

Implement:
- Browse directories and drives.
- Create files and folders where supported.
- Rename files and folders.
- Copy, cut, and paste.
- Delete files and folders.
- Move files and folders.
- Open files using their default Windows application.
- Show file properties.
- Handle hidden files.
- Display file sizes and modification dates.
- Handle permission errors and inaccessible directories gracefully.

Important:
All filesystem operations must be real implementations, not mocked interactions.

Use safe filesystem handling. Never silently overwrite files, delete unexpected paths, or perform destructive operations without appropriate confirmation.

## 5. Performance Requirements

Performance is a core priority.

- Avoid blocking the UI thread during filesystem operations.
- Use asynchronous or background tasks for directory scanning and thumbnail generation.
- Implement incremental directory loading when appropriate.
- Avoid unnecessary filesystem rescanning.
- Cache thumbnails intelligently.
- Prevent excessive memory consumption when browsing directories containing thousands of files.
- Handle cancellation of long-running operations.
- Ensure responsive UI interactions.

Treat low memory usage and fast startup as optimization goals.

## 6. Windows Integration

Design the architecture to support future Windows-specific integration:

- Native Windows context menus.
- Windows clipboard integration.
- Recycle Bin support.
- Drag and drop.
- Windows file associations.
- Native file icons and thumbnails.
- Windows shell integration.

Implement features only when they can be done reliably. Do not fake native integration with incomplete custom implementations.

Do not attempt to replace or modify Windows Explorer itself.

## 7. Architecture & Code Quality

Use a modular feature-oriented architecture.

Separate:
- UI components.
- Application state.
- Filesystem services.
- Windows integration.
- Navigation and tab management.
- File operations.
- Thumbnail and preview services.
- Configuration and persistence.

Keep modules reasonably flat. Avoid unnecessary abstraction, excessive nesting, and overengineering.

Use clear naming, explicit error handling, and well-defined interfaces between modules.

The application should remain easy for another AI coding agent to understand and continue developing.

## 8. Development Workflow

Before implementation:

1. Inspect the existing repository and its current structure.
2. Identify the most appropriate Slint and Rust architecture.
3. Verify dependency compatibility and Windows-specific requirements.
4. Create a concise implementation plan.
5. Establish the project structure.

Then implement the application incrementally.

Do not generate the entire application in one enormous implementation.

After each major milestone:
- Run cargo check.
- Fix compilation errors.
- Run relevant tests.
- Verify that implemented functionality works.
- Update project documentation.

Prioritize a working foundation over a large number of incomplete features.

## 9. AI Handoff Documentation

This project will be developed using multiple AI coding agents.

Create and maintain:

- README.md — project overview, setup, and build instructions.
- ARCHITECTURE.md — architecture and module responsibilities.
- DEVELOPMENT.md — development workflow and coding conventions.
- ROADMAP.md — milestones, completed tasks, and upcoming work.
- AGENTS.md — essential instructions for future AI coding agents.

Keep these documents accurate and updated whenever architecture or implementation decisions change.

Future agents must be able to inspect the repository and continue development without relying on previous conversation history.

## 10. Initial Milestone

For the first implementation, prioritize a functional application foundation:

1. Working Slint desktop window.
2. Explorer-inspired layout.
3. Navigation sidebar.
4. Breadcrumb navigation.
5. Real directory browsing.
6. File and folder rendering.
7. Grid and Details views.
8. Basic file and folder operations.
9. Light and dark theme support.
10. Consistent real icon integration.
11. Proper project documentation.

Do not implement every advanced feature immediately.

First establish a stable, functional, and extensible foundation.

## 11. AI Agent Session Management & Handoff Protocol

This project will be developed across multiple AI coding agents, including Claude and Antigravity.

You must follow a milestone-based development workflow.

### Working Rules

1. Work exclusively on the current milestone defined in ROADMAP.md.
2. Do not automatically proceed to subsequent milestones.
3. Do not implement unrelated features unless they are necessary for the current milestone.
4. Avoid unnecessary refactoring of already working components.
5. Maintain compatibility with the existing project architecture.
6. Never leave the project in a broken or uncompilable state intentionally.

### Milestone Completion

A milestone is considered complete only when:
- All planned tasks for the milestone are implemented.
- The project compiles successfully.
- Relevant tests pass.
- No known critical regressions remain.
- Documentation is updated.
- Remaining limitations are explicitly documented.

### Mandatory Stop Condition

When the current milestone is complete:

1. Stop implementing new features.
2. Update ROADMAP.md with completed tasks and remaining work.
3. Update ARCHITECTURE.md if architectural decisions have changed.
4. Update AGENTS.md with relevant development instructions.
5. Update DEVELOPMENT.md if workflows or dependencies have changed.
6. Record known bugs, limitations, and technical debt.
7. Provide a concise handoff summary.

Do not automatically start the next milestone.

Wait for explicit user instructions before continuing.

### Handoff Summary

At the end of each milestone, report:

- Completed work.
- Important files created or modified.
- Architectural decisions.
- Tests and build results.
- Known issues.
- Suggested next milestone.
- Exact instructions for the next AI agent.

### Next Agent Instructions

Any subsequent AI agent must:

1. Read AGENTS.md first.
2. Read ROADMAP.md.
3. Review ARCHITECTURE.md and DEVELOPMENT.md.
4. Inspect the existing codebase before modifying anything.
5. Verify the current build state.
6. Identify the last completed milestone.
7. Continue from the next explicitly requested task.

Never assume that a previous agent's implementation is complete or correct without inspecting it.

The repository and its documentation are the source of truth, not previous AI conversation history.

## Final Instructions

Think like an engineer building a real desktop application, not a prototype.

Make pragmatic technical decisions, prioritize stability and maintainability, and avoid unnecessary complexity.

When requirements are unclear, choose sensible defaults and document important decisions.

The result should feel like a polished native Windows application while remaining lightweight, responsive, and genuinely useful.

Remember: The product name is Lotus. Maintain consistent branding throughout the application, documentation, window title, and application metadata.