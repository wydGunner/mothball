<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/mothball-wordmark.png">
    <img src="assets/brand/mothball-wordmark-dark.png" alt="Mothball" width="420">
  </picture>
</p>

# Mothball

*mothball (v.): to store something carefully so it's ready when you need it again.*

A free, offline Windows app that remembers your projects for you: what every
file is for, what changed and why, and how to get an earlier version back.
Works with code, mods, 3D prints, video edits, CAD and anything else that lives
in a folder.

**[Download for Windows](https://github.com/wydGunner/mothball/releases/latest)**:
get the file ending in `_x64-setup.exe` and run it. Updates are offered inside
the app. The installer isn't code-signed, so Windows may show a SmartScreen
warning.

![The dashboard, with a card for each project](docs/images/dashboard.png)

## What it does

**Keeps your folders where they are.** Link a folder you already have and
Mothball never moves or renames your files on its own. Or let it look after the
files for you.

**Remembers what files are for.** Give any file a purpose, notes and warnings.
They follow the file when it's renamed or moved.

![A 3D print project with a file's purpose, warning and 3D preview](docs/images/files.png)

**Knows what's left to print.** 3D printing projects list every plate in their
Bambu Studio files, with its picture, parts, time and filament. Plates are checked
off by hand or by your printer, and you can see how much filament is still needed.

![The plates of a 3D print project, one of them printing](docs/images/prints.png)

**Shows what changed and why.** Edits made in any program are noticed. Compare
versions, undo one change, or put a whole project back to an earlier point.

![The timeline, with an edit opened to show the reason and the changed lines](docs/images/timeline.png)

**Backs everything up.** Point it at a second drive and it keeps verified
copies of your projects, their history and your notes.

Also included: tasks and bugs, project notes, search across everything (Ctrl+K),
a code editor, Git, time tracking, and read-only Bambu Lab printer status.

Everything stays on your PC: no account and no cloud. Mothball goes online only
to check for updates and for things you start yourself, such as pushing with Git.

More detail: [how it's built](docs/ARCHITECTURE.md),
[what's finished and what isn't](docs/STATUS.md),
[recovering your data](docs/RECOVERY.md).

## Your data

Your data is kept in `%APPDATA%\com.projectvault.desktop\` (the folder keeps its
original name so data from before the rename to Mothball carries over). To use another
folder (portable or test install), set `MOTHBALL_DATA` first.

Projects Mothball manages for you ("Kept in app storage") live under that
folder by default. To keep them on another drive, use Settings → Storage →
*Project folders* → Change…; existing ones are moved (copied, verified, then
removed from the old drive). File backups and snapshots have their own location
in the same place.

## Backup drive

Settings → Backups → *Backup drive*: pick a folder on another drive (a USB
drive, a second internal drive) and Mothball keeps a complete backup there:
project files, every saved version, snapshot and checkpoint, and its own
database. File contents are stored once by SHA-256, so after the first run only
what changed is copied; each run can be restored on its own (keep the newest 7
to 120). It runs in the background while Mothball is open, and when the drive
isn't connected it waits and catches up as soon as it is. Settings → Restore →
*From a backup drive* brings back one project's files, or everything (on a new
PC). Unlike *Export a copy*, these backups need Mothball to read them back.

## Bambu Lab printer status

Settings → **Printers** → *Add printer*: the printer's IP address, serial number
and LAN access code (all shown on the printer; the serial is also in Bambu
Studio under the device). Mothball then shows what's printing, progress and time
left on the dashboard, and when a print finishes, fails or is stopped it is added
to the print history and timeline of the project whose model, plate file or named
plate it was, and that plate is checked off in the project's Prints tab. Prints that match no project wait in the dashboard's printer panel
to be assigned (optionally remembered for next time). Loaded filament (AMS slots and
external spool: type, colour, amount left on Bambu spools) shows live, and each
print records what it used: grams measured from Bambu spool levels when Mothball
saw the print start, otherwise the slicer's estimate from the project's .3mf.

It is **read-only**: Mothball never starts, stops or changes anything on the
printer. It connects directly over your network (MQTT over TLS, port 8883), not
through Bambu's cloud. Reading status works on current firmware without
Developer Mode. The printer's certificate is remembered on first connection and
a different one is refused, so another device can't pose as the printer to
collect the access code.

## Build it yourself

You need [Rust](https://rustup.rs) (MSVC toolchain, plus the Visual Studio C++
Build Tools it asks for) and [Node.js 20+](https://nodejs.org). WebView2 comes
with Windows 10 and 11. Git for Windows is optional, for the Git features.

```powershell
npm ci
npm run dev        # builds the UI and starts the desktop app
npm run build      # makes the installer in src-tauri\target\release\bundle\nsis
```

`npm run build` also signs the update files, so it needs a signing key; see
[docs/RELEASING.md](docs/RELEASING.md).

## Stress-testing saving and restoring

`vault-stress` runs thousands of random operations (creating, editing,
renaming, deleting and restoring files; backing up single files, taking and
restoring snapshots, making and restoring full backups, pruning old versions,
reopening the database) against a real folder, and checks after every step
that every file and every saved version has exactly the bytes it should. A
damaged backup must be caught by verification. Crash mode kills it at random
moments and checks the vault still opens, passes SQLite's integrity check, and
that every listed version is intact.

```powershell
cargo run --release --manifest-path crates/vault-stress/Cargo.toml -- --rounds 2000
cargo run --release --manifest-path crates/vault-stress/Cargo.toml -- --dir D:\MothballStress --rounds 2000
cargo run --release --manifest-path crates/vault-stress/Cargo.toml -- --crash 25
```

Add `--long-paths` to include paths over 260 characters, `--seed N` to replay a
run exactly (a failure prints its seed and round). CI runs it on Linux and Windows.

## Development

| Command | What it does |
|---|---|
| `npm run build:ui` / `watch:ui` | bundle the React UI into `ui/dist` |
| `npm run typecheck` | TypeScript check of the UI |
| `npm run test:core` | Rust unit/integration tests (needs a system SQLite: Linux/macOS or WSL; on Windows set `VAULT_SQLITE_LIB_DIR` to a folder with `sqlite3.lib`) |
| `npm run devserver` | run the core + UI in a browser at http://127.0.0.1:1420 (no Tauri) |
| `npm run shots:readme` | remake the screenshots above (same setup as `test:ui`) |
| `npm run test:ui` | end-to-end UI test in headless Chromium (build the dev server and UI first) |

CI (`.github/workflows/ci.yml`) runs the core tests, type check and UI test on
Linux, and the stress test and a build check of the desktop app on Windows. The
Release workflow builds the installer.

### Layout

```
crates/vault-core/   all application logic (Rust, no dependencies) + dev server
src-tauri/           desktop shell: one IPC command, dialogs, opener, packaging
ui/                  React + TypeScript UI (esbuild)
scripts/             end-to-end UI test
docs/                architecture, status, recovery
```

## License

Copyright (C) 2026 wheresmeep / wydGunner

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. It is distributed WITHOUT ANY WARRANTY; see [LICENSE](LICENSE) for the
full text.

In short: you may use, share and change it for free. If you distribute a
modified version, it must stay under the GPL with its full source code.

The app's name and logo are not covered by this license; please don't
distribute modified versions under the same name.
