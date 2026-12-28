# Recovery procedures

Data folder: `%APPDATA%\com.projectvault.desktop\` (Win+R → `%APPDATA%`).

## The app says the database failed its integrity check

Mothball refuses to open a damaged database and does not modify it.

1. Close Mothball.
2. Copy the whole data folder somewhere safe.
3. Try SQLite's own recovery (needs `sqlite3.exe` from sqlite.org):
   ```
   sqlite3 vault.db ".recover" | sqlite3 vault-recovered.db
   ```
   Rename `vault.db` → `vault.db.broken`, `vault-recovered.db` → `vault.db`,
   delete `vault.db-wal` / `vault.db-shm`, start the app.
4. Or restore from a backup (below).
5. After recovery: Settings → *Rebuild search index*.

## What scheduled exports keep

With *Keep: newest N*, older scheduled backups are deleted after each run,
except the newest one that has each project's files (and the newest where all of
them were copied). So a project on an unplugged drive keeps its last good copy,
even past N. Settings names any project the last run couldn't fully copy.

## Restoring a backup

A backup (`Mothball-backup-<time>` folder, or the same thing as a `.zip`)
contains `vault.db`, `manifest.json`, `export/` and — when “Include the
project files” was ticked — `files/<project>/…` with copies of the files.

**In the app (recommended):** Settings → *Check or restore a backup*. The
backup is verified first (every checksum + a database integrity check).
- *Restore files…* (per project) recreates missing files and, only if you
  tick it, replaces files that differ — their current content is kept in the
  file's history first. Files that aren't in the backup are never deleted.
- *Restore the vault database…* stages the backup's database; it is swapped
  in the next time Mothball starts, and the current database is kept in
  the data folder's `backups/` as `before-restore-<time>.db`. Until then it
  can be cancelled.

**By hand** (if the app won't start):
1. Close Mothball.
2. Rename the current `vault.db` to `vault.db.before-restore`; delete
   `vault.db-wal` and `vault.db-shm`.
3. Copy `vault.db` from the backup (unzip it first for a `.zip`) into the
   data folder.
4. Start Mothball and rescan your projects. Files changed since the
   backup show up as modified; nothing on disk is altered.

Without project files in the backup, linked project folders are only
referenced. If a folder moved, open the project and use *Re-link folder…*.

## Reading a backup without the app

`export/<project>/` is plain text: `project.json`, `notes/*.md`, `files.md`
(all file documentation, with SHA-256 of each file), `tasks.md`,
`timeline.md`. `manifest.json` lists every file with its SHA-256.

## A schema upgrade went wrong

Before upgrading the schema the app writes `backups/pre-migration-v<N>-<time>.db`.
Restore it as above and use the previous app version.

## A drive was unplugged / a project shows “not reachable”

Nothing is marked missing while the root is unreachable. Reconnect the drive
(same letter) and click *Retry*, or use *Re-link folder…* if the path changed.

## The backup drive says "Completed with warnings", "Incomplete" or "Interrupted"

Open Settings → Backups → Backup drive and expand the list under the status.
Each entry names the project, the file, what went wrong and what the backup
did instead.

* **"Copy from <date> kept"**: the file couldn't be read this time, so the
  backup keeps its last good copy from that date. Your data is protected, but
  that copy is older than the file on disk. Fix the cause and press
  *Back up now*.
* **"No copy in this backup"**: the file couldn't be read and no earlier
  backup has it. The backup is *Incomplete*. Earlier backups are not removed
  because of it: the newest complete backup is always kept (it shows "kept:
  newest complete backup" in the list of backups on the drive).
* **Not reachable**: reconnect the drive or network folder the project is on.
* **Access denied / Locked**: close programs that have the file open; check
  you can open the file yourself.
* **Only in OneDrive**: right-click the file or folder → *Always keep on this
  device*.
* **Damaged on this PC**: a saved version doesn't match its checksum. Run
  *Check every file* and keep the drive's older backups until it's resolved.

Every entry is also in `problems.json` inside that backup's folder
(`Mothball Backup/runs/<backup>/`).

**Interrupted** means Mothball closed while a backup was running. Nothing
half-written is ever used as a backup; the next backup cleans it up and
starts over.

**Not enough space** is checked before copying. Mothball first removes
backups beyond your *Keep* setting (never the newest complete or newest
checked one), and if that isn't enough it stops and says how much is needed.
Free space on the drive, lower *Keep*, or use a bigger drive. Don't delete
files inside `Mothball Backup` by hand.

## "Check every file" found problems

* **Damaged on the drive:** the copy didn't match its checksum and this PC no
  longer has the same content. It was moved to `Mothball Backup/damaged/`,
  named by its checksum, not deleted. An older backup may have an earlier
  version of the file. If this happens more than once, replace the drive.
* **Missing from the drive:** the copy is gone. The next backup makes it again
  if the file is still on this PC.
* **Couldn't be read:** nothing was changed. Try another cable or USB port and
  check again.

## After a restore

* A file named `something (before restore).ext` is what was there before.
  Mothball had no history for that file, so it kept a copy beside the restored
  one. Delete it when you don't need it.
* **"The database prepared for restoring was damaged":** nothing was changed.
  Try the restore again, or use another backup. The damaged file is in the data
  folder's `backups` folder as `restore-failed-<time>.db`.
