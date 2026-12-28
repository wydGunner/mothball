# Implementation status

Legend: ✅ implemented and covered by automated tests · 🟡 implemented, partial
or not yet verified on Windows · ⛔ not implemented yet

## How this was verified

* `cargo test` for `vault-core`: 54 unit/integration tests (background folder watching, deploy (only changes copied, edits in the destination never overwritten silently, removals limited to our own unchanged files), time sessions from file activity + logged time counted once, Lua function index and WoW .toc load order, project-type guessing and per-type profiles, timeline change details, dashboard attention/recent, ZIP read/write +
  inflate vectors, backups with project files / .zip / restore / schedule
  retention / staged database restore, 3MF meshes + print info, STL/OBJ,
  GSC function parsing, go-to-definition and call sites, reconciliation
  cases, imports + undo import, move between projects, remove from vault,
  Smart Save backups + names, dedup, restore, storage location changes and
  unavailable storage, snapshots, retention dry run, notes, tasks, search, git,
  backup/tamper detection, JSON parser, SHA-256 vectors,
  path traversal, v1→v7 database upgrade).
* `scripts/ui-smoke.mjs`: headless Chromium drives the real UI against the
  real core — 52 steps, no console errors — including the first-run welcome and type suggestion, editor tabs (unsaved edits kept across files and project tabs, discard prompts), deploy with a conflict in the game folder, the WoW .toc panel and Lua functions, background watching (an outside change reaches the timeline and dashboard with no Rescan), time tracking (estimate, timer, logged time), the dashboard summary, Smart Save (cancel
  writes nothing, neutral/descriptive names, backup recorded, conflict
  prompt), version search/compare/restore with keep-current, backups in
  global search with backup-only actions, snapshots (preview, restore, newer
  files kept, automatic undo snapshot), import preview + Undo import (changed
  and unrelated files kept), Remove from Mothball, keyboard context
  menus, clickable breadcrumbs, the save-mode setting and moving backup
  storage, .zip backups with project files, restoring a deleted file from a
  backup, staging/cancelling a database restore, scheduled backups, the 3D
  preview (WebGL) on a generated test model, the GSC function list, F12
  go-to-definition and `@function` search.
* **Verified by you on Windows:** the app builds and runs (Nov 1); the v0.2.0 release installer installs (Nov 2).
* **Verified in CI (Linux):** `tsc` type-checking and the full UI test with the Monaco editor build (the built-in fallback editor is covered by local runs).
* **Still unverified on Windows (added Nov 1 evening):** the background watcher thread in the desktop shell (its exact code was type-checked against vault-core, but the shell itself can't be built here), folder-to-Recycle-Bin when removing a managed project, Launch (starting a game .exe detached), deploying into Program Files (may need the folder to be writable), and Monaco hover/go-to-definition for Lua.
* **Backup drive (0.13.0), verified here:** unit tests (incremental runs, restoring one project, restoring everything into a fresh vault with its version history, keeping the newest N and freeing unused files, drive missing / pulled out mid-run, unreachable project folder) and the stress test (backup + restore with random edits and the drive pulled out at random points). **Unverified on Windows:** a real USB drive being unplugged (the same-drive warning uses the drive letter), and the background worker thread in the desktop shell.
* **Backup reliability, Phase 1 (Dec 20), verified here:** unreadable, locked and permission-denied files are reported and keep their last good copy; a failed lookup is never a deletion; retention always keeps the newest complete and newest checked backup; crash-safe pruning; interrupted runs reported; free space checked first. See `docs/RELIABILITY.md`. **Unverified on Windows:** the lock/network error codes and the free-space call.
* **Printer, verified on your X2D (Nov 2):** TLS connection and certificate pinning, live status without Developer Mode. Still to confirm: a finished/failed print is logged to the right project.
* **Still unverified on Windows:** the Recycle Bin path for Delete / Undo import / Move to another project, the folder picker for backup storage, Explorer “reveal”, the new GitHub panel's sign-in flow, OneDrive online-only file detection, the import picker's type filters. Previously unverified: the Tauri shell (`src-tauri/`) and the Windows
  installer have not been compiled, and `tsc` type-checking has not run. The
  build environment had no access to crates.io or the npm registry. The first
  `npm install` + `npm run dev` on Windows (or the CI workflow) is the first
  real build of those parts. The core's linking setup for the desktop build
  (SQLite supplied by the final binary) was verified with a stand-in crate.

## Critical success criteria

| # | Criterion | State |
|---|---|---|
| 1 | Create a project called OMEN v2 | ✅ |
| 2 | Link its existing development directory | ✅ (linked mode, never modifies files) |
| 3 | Browse all project files | ✅ folder tree, filters, sort, search, multi-select |
| 4 | Document what a script does | ✅ purpose, Markdown notes, warnings, tags, custom fields, autosave |
| 5 | Link the script to related scripts, notes, bugs | ✅ link graph + `[[wiki links]]` |
| 6 | Detect modification outside Mothball | ✅ polling rescans (open, focus, 60 s, F5) |
| 7 | Git history when available | ✅ per-file (follows renames) and project log, diffs, status; plus Mothball's own version history without Git |
| 8 | Return months later and understand it | ✅ docs follow renames/moves, timeline, revisions |
| 9 | Separate 3D printing project with models, materials, assembly notes | ✅ 3D module fields, print log, STL bounds |
| 10 | Back up and restore metadata and files reliably | ✅ verified backups (folder or .zip), optionally with the project files; scheduled backups; in-app restore of files (with preview) and of the database (staged, previous kept) |

## By area

| Area | State | Notes |
|---|---|---|
| Built-in code editor | 🟡 | Monaco (bundled offline, workers included), syntax colors from the app theme, Ctrl+S, conflict detection if the file changes on disk, previous content kept as a version, CRLF/BOM preserved, full-width mode. Tested here with the plain-text stand-in; Monaco itself is first exercised by CI / your build |
| Dependencies (files a project needs elsewhere) | 🟡 | attach a file (copy kept in version storage, SHA-256), status in place / missing / another project's version, put in place (unknown files replaced are kept and can be put back), automatic on Deploy and Launch. Tested here; not yet on Windows with a real game folder |
| Add an existing folder as a copy | ✅ | verified copy into project storage; original untouched |
| Bambu printer status | 🟡 | read-only MQTT: live progress, prints logged to the matching project, assign/remember for unmatched jobs. Tested against a fake printer (core + UI) and TLS pinning against a local TLS server in CI. Verified by you on a real X2D (Nov 2): connects over TLS, certificate pinned, live job/progress/time left. A finished print being logged is not yet confirmed. Filament (0.6.0): loaded spools, active slot, grams from Bambu spool levels or the sliced .3mf estimate — tested with X1-style and dual-nozzle (snow) report shapes; the X2D's exact AMS fields are unconfirmed |
| Themes | ✅ | black UI, 10 single-hue or analogous palettes + custom shade, syntax highlighting follows the palette |
| Overview | ✅ | read-only summary (attention items, details, file groups, next tasks, notes, activity) + Edit dialog |
| Dashboard | ✅ | grid/list; cards show the project's picture (chosen file, else the newest .3mf plate image, else a cover-like image) or its most recently changed files; status only when not Active, progress only when set; filters, sorting, favorites, groups, context menu (“Use as the project picture” on images/.3mf in Files) |
| Statuses | ✅ | built-ins + custom |
| Linked / managed projects | ✅ | re-link moved folders, unreachable-drive handling |
| File index & reconciliation | ✅ | stable ids, hash-based moves, review queue for ambiguity |
| Imports | ✅ | file picker, OS drag-and-drop (🟡 desktop-only, untested), dedupe, never overwrite |
| Previews | ✅ | text/code, images, 3D models (STL / OBJ / 3MF, WebGL: drag/arrow keys to rotate, wheel/± to zoom; huge models are simplified for display and say so) |
| File docs history | ✅ | doc revisions, detected-change events |
| Duplicates | ✅ | per-file and per-project (by SHA-256) |
| Open with default app / reveal in Explorer | 🟡 | via Tauri opener plugin; untested on Windows |
| Knowledge base | ✅ | tree, drag to nest, categories, Markdown, split view, autosave, revisions, trash |
| Search | ✅ | FTS5 across projects, files, docs, notes, tasks, bugs, journal + substring matching on file names/paths |
| Global search (Ctrl+K) | ✅ | file name + `Project / folder / file` path with clickable project/folder segments, real absolute path on hover, highlights, right-click menu (edit, details, reveal, version history, open, Explorer, copy paths, rename, move to project, remove from Mothball, delete to Recycle Bin), keyboard (↑↓ Enter Esc Shift+F10); backup copies and snapshots appear as clearly labelled results with backup-only actions (history, compare, restore, save a copy) |
| File rename / delete | ✅ | shared by Files tab and global search; Windows name validation; delete keeps a verified copy, sends to the Recycle Bin (🟡 untested on Windows), and is restorable from Filter → Deleted |
| Tasks & bugs | ✅ | list / Kanban (drag) / calendar, checklists, milestones, bug fields |
| Timeline | ✅ | grouped scan entries, coalesced edits, manual journal |
| Command palette, shortcuts | ✅ | Ctrl K, Ctrl Shift F, Ctrl N, Ctrl B, Alt 1–7, F5, Ctrl S, Alt ← |
| Git integration | ✅ | history, diffs, status; commit, push, pull (fast-forward only), fetch, connect remote, create GitHub repo (GitHub CLI), `git init`. Never resets/rebases/force-pushes |
| File versions (works without Git) | ✅ | automatic for code/text and the project type's key files (3MF/STL/Blend… for 3D printing), side-by-side / unified diff, binary compare (size, STL bounds, SHA-256). Content-addressed store deduplicated by SHA-256 |
| Smart Save | ✅ | Ctrl+S follows Settings → Editor & saving (ask / ask for larger changes / always back up / just save); Ctrl+Shift+S always asks. Description, offline name suggestion (neutral `<file>_vN_<date>` when there's nothing to go on), related task, tags, “back up before saving” vs “keep a copy of what you save” |
| File backups | ✅ | name, description, tags, reason, hash, timestamp; sidecar `.json` per backup; edit details; export a copy; restore dialog shows source → destination and keeps the current file first; verified after writing |
| Version History | ✅ | per-file list with search, “backups only”, compare any two or vs now (Monaco diff 🟡 on Windows, built-in diff here); per-file Timeline with labelled sources (backup / auto version / detected on disk / Mothball action / Git commit / notes) — only entries with stored contents are restorable |
| Project Backups tab | ✅ | browse every backup in a project by text, date range or quick range; project snapshots (create, details, preview, restore that never deletes newer files and snapshots the current state first, delete) |
| Retention | ✅ | nothing is deleted automatically; “Clean up…” previews the count and asks first; named backups only with an explicit tick |
| Backup storage location | ✅ | Settings: shows path and availability; change copies + verifies, keeps the old folder; clear error when the drive is missing (🟡 folder picker untested on Windows) |
| Project groups | ✅ | your own groups (e.g. “MW2 mods”): dashboard sections (collapsible, drag a card onto a heading, rename/remove group), Filter by → Group, sidebar sections; Recent is listed A→Z so opening a project doesn't reshuffle it; dashboard sorts by name by default and remembers your choice |
| File list grouping | ✅ | Sort ▸ Group by folder / file type / extension, collapsible headers; the Files tab always opens on All files; type chips only show types that exist plus “Other files”, so nothing is hidden (game projects now count .gsc/.csc/.menu, .iwi, .ff/.iwd) |
| Import operations | ✅ | Copy (default), Move (Undo moves files back, never overwriting), or “Edit them where they are” — turns a managed project into a linked one on your folder, copying its existing files there first without overwriting anything |
| Import safety | ✅ | preview shows project + destination folder, copy (never move), per-file conflicts renamed; Undo import from the toast or the Timeline removes only unchanged copies; move files between projects keeps notes and history |
| Project-type file focus | ✅ | Files view groups by role (e.g. Print projects / Meshes / Source models), import picker filters by type |
| Backups | ✅ | verified, portable; optional project files (size limit); folder or .zip (uncompressed, read back and checked); scheduled backups while the app is open with opt-in retention of scheduled ones only; in-app restore with preview. 🟡 the Windows folder/file pickers and app restart after a database restore are untested |
| GSC / CSC scripting | ✅ | syntax highlighting (Monaco), function index per project (refreshed by content hash), F12 / Ctrl+click go to definition (honours `path::function`), hover shows signature + location (Monaco), per-file function list with #include links and “Uses” (call sites), `@name` function search in Ctrl+K. 🟡 the Monaco parts (highlighting, Ctrl+click, hover) are untested here — the tests use the plain editor, where F12 works |
| Prints tab (3D printing) | 🟡 | every plate of the project's .3mf files (or its model files when there are none): picture, parts, time, grams, copies wanted, done, left out; checked off by hand or by the printer; filament still needed against what's loaded. Tested with files built to Bambu Studio's source, not yet with a real one |
| 3MF print info | ✅ | own ZIP/inflate reader: printer, process, layer height, nozzle, infill, walls, supports, plate, filaments (type/colour), sliced plates (time, grams), slicer's plate thumbnail, title/designer/description — Bambu Studio, OrcaSlicer and PrusaSlicer formats; “Fill empty fields from a .3mf” in a print project's details. Checked against a real Bambu X2D project |
| Save/restore stress test | ✅ | `vault-stress`: random operations with byte-exact checks of every file and version, damaged-backup detection, crash mode (random kills). Runs in CI on Linux and Windows. Found and fixed (Nov 2): restoring a deleted file could bring back a newer version; pruning could remove a deleted file's only copy; a backup interrupted by a crash blocked the next one that minute; the zip reader could mix up two files whose names differ only in case |
| Multiple projects open as tabs | ✅ | tabs in the title bar; hidden tabs stay mounted (editors, unsaved edits, place kept); Ctrl+Tab / Ctrl+W / middle-click; restored on restart; Settings → Appearance sets how many (1 = one at a time) |
| Background change watcher | ✅ | polls with a fingerprint per project (no handles held on project folders); also catches changes made while the app was closed |
| Installer | 🟡 | NSIS + MSI config, icons; built by CI, not yet run |
