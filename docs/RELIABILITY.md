# Reliability program

Goal: Mothball should be safe to trust with years of irreplaceable work. This
file tracks a focused, phase-by-phase pass over the parts that protect data.
Each phase starts by checking the reported issues against the code, fixes
only what is confirmed, and records what was tested and what is still open.

| # | Phase | State |
|---|-------|-------|
| 1 | Backup reliability and retention | **Done**, released in 0.16.0 |
| 2 | Backup verification and restore safety | **Done**, released in 0.16.1 |
| 3 | File change detection and deep scanning | **Done**, released in 0.17.0 |
| 4 | Performance and scalability | **Done**, released in 0.17.0 |
| 5 | Bambu Lab printer matching | **Done**, not released yet. Not tried with a real printer or Bambu Studio file |
| 6 | Code maintainability and refactoring | **Done**, not released yet. No change in behaviour |
| 7 | Comprehensive regression and stress testing | Not started |
| 8 | Documentation and GitHub presentation | Not started |

---

## Phase 1: Backup reliability and retention

Scope: the backup drive (`crates/vault-core/src/drive.rs`) and the scheduled
backups in Settings (`crates/vault-core/src/backup.rs`).

### Issues checked

| Reported issue | Found in the code? | Root cause |
|---|---|---|
| Files silently skipped when a metadata lookup fails | **Confirmed** | `drive.rs` treated *any* error from `metadata()` (permission denied, a locked file, a drive or network folder dropping out) as "deleted since the last scan" and left the file out of the backup without a word. |
| A failed lookup could be taken as a deletion | **Confirmed** | Same line. If a project's drive was unplugged *during* a backup, every remaining file came back "not found" and was dropped as deleted. |
| Unreadable files lose their last good backup | **Confirmed** | Files that couldn't be read (lookup, hash or copy failed) were left out of the new backup. Once enough newer backups existed, the last one that had them was pruned and their contents freed. |
| Incomplete backups age out the last complete one | **Confirmed** | Pruning kept the newest N backups regardless of how complete they were. The same was true for scheduled backups in Settings. |
| Pruning removes objects still referenced | **Not reproduced** | Objects were already only collected when no remaining backup (of any PC) listed them, and nothing was collected if any backup's lists couldn't be read. Kept as is; now covered by a test that includes carried-forward copies. |
| Pruning isn't crash-safe | **Confirmed** | Old backups were deleted in place. A crash partway could leave a half-deleted backup still listed (its file list there, its database gone), and could stop unused files from ever being collected again. |
| Interrupted backups not reported | **Confirmed (partly)** | The unfinished folder was never used and was cleaned up after 6 hours, so no data risk, but a backup cut short by Mothball closing left no trace in the UI. |
| Insufficient disk space | **Confirmed (partly)** | A full drive was reported, but only after copying until it failed, and the advice to "keep fewer backups" couldn't work: old backups are only removed after a backup succeeds, which a full drive prevents. |
| Saved versions / pictures skipped silently | **Confirmed** | Copying the history store treated any read error as "pruned since listed", and copying pictures/history metadata ignored unreadable files. |
| Scheduled backups: skipped files reported as OK | **Confirmed** | The skipped list was in the backup's manifest, but the schedule's last result just said OK. |

### What changed

**No more silent omissions (backup drive).** Every project file is now one of:

* **Backed up** as it is now.
* **Deleted:** "not found" *and* the project folder is still there. Counted
  and listed in the result ("deleted since Mothball last looked, still in
  older backups"), not treated as a problem.
* **A problem**, with the project, path, a kind (`permission`, `locked`,
  `unavailable`, `cloudOnly`, `io`, `temporary`, `changing`, `damaged`,
  `missingOnDrive`, `unsafe`) and a reason in plain words. If an earlier
  backup has a copy of the file (and that copy is still on the drive, the
  right size), the new backup keeps that copy, marked with the date it was
  made. Otherwise the file has no copy in this backup and the backup is
  **incomplete**.

A failed lookup is never a deletion: anything but "not found", or "not found"
after the project folder itself went away, is a problem. On Windows, sharing
and lock violations (error 32/33) and device/network errors (21, 53, 59, 64,
67, 1231) get their own wording.

Saved versions, snapshot/history metadata and pictures that can't be read are
reported too. A saved version whose content doesn't match its checksum on
this PC is reported as damaged instead of being taken for "already pruned".

**Backup status.** Each backup now has a status:

* `complete`: every file backed up as it is now.
* `warnings`: every file has a copy, but some are older copies kept because
  the file couldn't be read now (or a saved version/picture couldn't be
  copied).
* `incomplete`: at least one file has no copy at all in this backup.

Failed runs record why: `driveMissing`, `noSpace` or `failed`. The UI shows
one of: Completed, Completed with warnings, Incomplete, Interrupted, Waiting
for drive, Not enough space, Failed.

**Retention.** Pruning keeps the newest N (the Keep setting), and also always
keeps:

* the newest *complete* backup, so incomplete backups can never push out the
  last good recovery point, and
* the newest backup that passed "Check every file".

That is at most two backups over the setting. Both are listed in the result
and on the drive's backup list as "kept: newest complete backup" / "kept:
newest backup checked file by file", and drop back under the normal rule as
soon as a newer complete/checked backup exists. Backups from before this
change have no status; they count as complete unless a whole project was
carried over in them.

Carried-forward rows point at objects from older backups. Those objects stay
protected for as long as any kept backup lists them, even after the backup
that first copied them is pruned.

**Crash-safe pruning.** A backup is first renamed to `runs/.<id>.deleting`
(one atomic step, after which it's no longer listed as a backup), then
deleted. Leftovers are finished at the next prune. Scheduled backups in
Settings are removed the same way (`.<name>.deleting`).

**Interrupted backups.** A run is marked as started in Mothball's database.
If Mothball closes or crashes mid-run, the card says "Interrupted", and the
next backup removes that run's unfinished folder at once (instead of after 6
hours) and starts over.

**Disk space.** Before copying, Mothball estimates what the run will copy
(objects not on the drive yet, plus the database) and checks free space
(Windows: `GetDiskFreeSpaceExW`; 64-bit Linux: `statvfs`; elsewhere the
check is skipped and a full drive is caught while copying, as before). If it
won't fit with a 64 MB margin, it first removes backups beyond the Keep
setting (never the protected ones), checks again, and if it still won't fit
stops with how much is needed vs free, and what to do. Existing backups are
left as they are.

**Reporting.** The backup drive card shows the status, the last *complete*
backup and the last *attempt* separately, carried-over projects, files
deleted since the last scan, backups kept longer than the setting and why,
and an expandable list of every problem (up to 200 in the app; all of them in
`problems.json` inside that backup's folder on the drive), with fixes that
match the kinds of problem found. The list of backups on the drive shows an
"older copies" or "incomplete" badge, "checked" for verified ones, and why a
backup is kept beyond the setting.

**Scheduled backups (Settings).** Skipped project files now have a kind;
files over the size limit you set are left out on purpose and don't count.
The last result says "incomplete, N skipped" with the list on hover, and
pruning keeps the newest complete automatic backup.

### Formats

All changes are additive; older Mothball versions can still read new backups,
and new versions read old ones.

* Manifest file rows: `[path, sha, size, mtime]` gains an optional 5th
  element, the date of the older copy kept (`carriedFrom`). Older readers
  ignore it.
* `manifest.json` and `summary.json` gain `status`; `summary.json` gains
  `noCopy`, `olderCopies`, `otherIssues`, and `verifiedAt` once checked.
* New `problems.json` per run: every issue, plus deleted files.
* Backup-drive state in the database (`meta.backup_drive_state`) gains
  `running`, `lastComplete`, `lastInterrupted`. No schema change.
* Scheduled backups: skipped entries gain `kind`.

### Tests

New tests in `drive.rs` (all run without touching real data, in temporary
folders):

| Test | Covers |
|---|---|
| `permission_denied_keeps_the_last_good_copy_and_says_so` | Permission denied: issue recorded with project/path/kind/reason, older copy kept with its original date through later runs, not counted as a deletion, `problems.json` written, back to complete once readable |
| `unreadable_and_locked_files_are_reported_never_dropped` | A file that can be looked at but not read; a new unreadable file with no earlier copy makes the backup incomplete |
| `real_permission_denied` | A real `chmod 000` file (skips itself when run as root; runs for real in CI) |
| `a_missing_file_is_a_deletion_not_a_problem` | Missing files: counted as deleted, not carried, still in older backups |
| `project_folder_disconnected_mid_backup_is_not_a_deletion` | Project folder unplugged halfway through a 102-file project: nothing treated as deleted, every file still in the new backup |
| `interrupted_backup_is_reported_and_cleaned_up` | Mothball closing mid-run: reported as interrupted, unfinished folder removed, next run complete |
| `repeated_incomplete_backups_never_push_out_the_last_complete_one` | 6 incomplete runs with Keep = 3: the last complete backup stays, restorable, and goes once a new complete one exists |
| `pruning_keeps_objects_shared_with_kept_backups` | An object carried forward long after its original backup was pruned and objects were collected |
| `verified_backup_is_protected_too` | The newest checked backup is kept beyond the setting |
| `intentional_deletions_still_age_out` | Files deleted and rescanned aren't carried or reported again |
| `crash_while_pruning_leaves_no_half_backup` | A half-deleted backup is never listed, doesn't block collecting, and is finished next time |
| `not_enough_space_fails_early_and_keeps_existing_backups` | Not enough space: stops before copying, actionable message, existing backups untouched, last complete still shown |
| `backups_from_before_this_version_still_work` | A 0.15-style backup (no status, 4-element rows) is read, carried from, and restorable |

And in `backup.rs`: `scheduled_retention_keeps_the_last_complete_backup`.

To check the tests catch the bugs, the old behavior was put back temporarily:
treating every lookup error as a deletion made 6 of the new tests fail, and
keeping only the newest N made the retention test fail. Restored afterwards.

Permission and lock errors are injected through a small test-only hook
(`drive::fault`) because the test machine runs as root, where `chmod` can't
deny access; the real `chmod` test covers the genuine path on CI.

### Results (Dec 20, 2026, Linux)

* `cargo test` (vault-core): **121 passed**, 0 failed, 1 ignored (unchanged).
* `tsc -p ui --noEmit`: passes.
* UI test (`scripts/ui-smoke.mjs`): **all steps pass**, including a new part of
  the backup drive step: a project folder unplugged, backup shows "Completed
  with warnings", the issue list says "Not reachable" with the date of the
  copy kept, the drive's backup list shows "older copies", and it's back to
  "Completed" once reconnected.
* Stress test: seed 1 and seed 2 at 1500 rounds (6,518 and 5,244 checks,
  including 17 and 20 backup drive + restore rounds) and the crash test
  (15 kills): **all passed**.

### Remaining concerns

* **Not verified on Windows yet.** The Windows-specific parts (lock and
  network error codes, `GetDiskFreeSpaceExW`) are compiled only on Windows,
  so they have not been built or run here. CI's Windows job will compile
  them when this is pushed; a real locked file and a real unplugged USB
  drive still need a manual test.
* **Free-space check** is skipped on macOS and 32-bit systems (a full drive
  is still caught while copying). The estimate counts every file whose cached
  checksum isn't on the drive yet, so it can overestimate for files that
  changed into content the drive already has.
* **Files Mothball hasn't seen yet** (added since the last scan) aren't in the
  backup's file list. That's change detection, Phase 3.
* **Carried-forward copies are only as current as the last good read.** The UI
  says so, with dates, but a file unreadable for months keeps a months-old
  copy.
* **Two extra backups at most** may be kept beyond the setting. If the drive
  is nearly full, the space check reports it instead of deleting a protected
  backup.
* Verification and restore safety (damaged objects, checking before restore,
  free space before restore) are Phase 2.

### Follow-up (Dec 27, 2026), after 0.16.0

Found by reviewing the scheduled backups again:

| Issue | Root cause | Now |
|---|---|---|
| With one project always offline, no scheduled backup is ever complete, so nothing was protected and the other projects' last good copies could still be pruned | Protection was for the newest backup that is complete for *every* project | Also keeps, for each project, the newest backup with any of its files and the newest with all of them |
| After the rename to Mothball, new scheduled backups could be pruned before older `ProjectVault-…` ones | Backups were ordered by name | Ordered by the date in the manifest; the backup just made is never pruned |
| A scheduled backup that missed files still showed "Scheduled backup saved" while the app was in use | Only Settings showed it | The message and Settings name each project and the reason |

Tests: `cleanup_keeps_the_last_backup_of_an_unreachable_project`,
`cleanup_keeps_the_last_complete_backup_when_newer_ones_miss_files`,
`one_project_always_offline_doesnt_leave_the_others_unprotected`,
`cleanup_goes_by_age_not_by_name`,
`files_over_the_size_limit_dont_make_a_backup_incomplete`, and an unreachable
project in the "Scheduled backups" UI step.

Dependencies are now locked (npm and Cargo), and CI compiles the desktop app on
Windows on every push.

---

## Phase 2: Backup verification and restore safety

Scope: checking the backup drive, restoring from it and from exported copies
(`drive.rs`, `backup.rs`), restoring snapshots and versions, and swapping in a
restored database at startup.

### Issues found

Each was confirmed with a test that failed on the old code first.

| Issue | Before | Now |
|---|---|---|
| Check every file deleted copies it couldn't read | Any read error counted as damage and the copy was deleted from the drive, even if it was the only one | Unreadable copies are left alone and reported. If the drive goes away, the check stops and changes nothing |
| Damaged copies were deleted | Deleted, with only a count shown | Repaired from this PC when it has the same content; otherwise moved to `Mothball Backup/damaged/`, and the files are named |
| Replacing a file Mothball has no record of | Overwritten with no copy kept (backup drive, exported copies, snapshots) | Kept beside the restored file as `name (before restore).ext`, and listed |
| Keeping the current content trusted the version store | If that content was already stored, the stored copy wasn't checked, so a damaged one could be all that was left | The stored copy is read back first and stored again if it's bad. This covers restores, edits, deletes, updates and undo |
| "Couldn't look" was treated as "nothing there" | A file that couldn't be looked at could be written over | It's an error for that file, and the file is left alone |
| No free-space check before restoring | Stopped partway when the disk filled up | Checked first, per disk, with nothing changed if it won't fit |
| A damaged staged database was swapped in | Mothball then refused to open | Checked again at startup; if it's bad, the current database stays, the bad one goes to `backups/restore-failed-<time>.db`, and Settings says why |
| A damaged current database blocked its own restore | The swap failed at startup | The damaged one is set aside as it is and the restored one is used |
| Restore everything hid failures | Listed at most 50, with no total, and skipped some silently | All are counted, and files left alone because they differ are reported |
| Exported copies were checked against themselves | The checksum came from the copy, so a bad write looked fine | The checksum of what was read is compared with the copy |

Also: a restore whose copy on the drive is missing or damaged uses the same
content from this PC's history if it's there; the preview says how many files
have no copy; a full disk stops an exported copy instead of being listed as
skipped files; checking a backup folder no longer reads whole files into memory.

### Formats

Additive only. New: the `damaged/` folder on the backup drive, `damaged`,
`missing`, `unreadable`, `repaired` and `items` in the last check's result, and
`meta.restore_problem`. No schema change.

### Remaining concerns

* **Not tried on Windows by hand:** a real drive unplugged during a check or a
  restore, and replacing a file that's open in another program.
* **Check every file covers the newest backup only.** Files that exist only in
  older backups aren't read.
* **Nothing reminds you to run it.** An occasional automatic check is worth
  considering.
* **Large .zip exports** are still read one whole file at a time.
* **The free-space check** doesn't count the space for keeping replaced files.

---

## Phase 3: File change detection and deep scanning

Scope: scanning a project (`files.rs`), the background watcher (`watch.rs`),
and what a backup takes as the list of files.

### Issues found

Each was confirmed with a test that failed on the old code first.

| Issue | Before | Now |
|---|---|---|
| A change to a file that was in use could be lost for good | The new size and date were recorded beside the old content, so later scans saw nothing to do | Nothing is recorded until the file can be read |
| An unreadable folder made its files "missing" | Anything the scan didn't come across counted as gone | Files in places that couldn't be looked at are left as they were, and counted (`unseen`) |
| A drive dropping out partway through a scan did the same to the whole project | As above | The scan stops, says the project isn't reachable, and changes nothing |
| Projects over the file limit | Files past the limit became "missing" | Left as they were |
| The watcher didn't retry | After a scan with unreadable files, it waited for another change on disk | Tries again by itself: 30 seconds, then doubling up to 16 minutes |
| A new file that was locked at first was later reported as changed | Its first successful read counted as an edit | Not a change; it's indexed and versioned when it can be read |
| Files added since the last scan weren't in backups | Backups used the list as it was (noted in Phase 1) | Every project is checked for changes first, for the backup drive, scheduled exports and manual exports |
| Update from download mixed up two files whose names differ only by case (found by the stress test; case-sensitive folders only) | Names were looked up ignoring case | The exact name is tried first |
| Edits that keep the size and date were invisible | No way to look for them | *Check every file's contents*, in the menu on the project's folder path |

### Full check

Reads every file in the project instead of trusting an unchanged size and date.
What it finds goes in the timeline and history like any other change, worded
"Content changed, but its size and date didn't". Some tools do that on purpose.
It's also what damage on disk looks like, so the message says to compare with an
earlier version.

### Remaining concerns

* **Not tried on Windows by hand:** a file held open by a real program, and a
  drive unplugged in the middle of a scan.
* **The full check is only run when asked for.**
* **A folder that's there but empty** (a mount point with nothing mounted)
  still looks like every file was deleted. Nothing is lost: the records and
  versions stay, and the files are marked present again when they're back.

---

## Phase 4: Performance and scalability

### Measured first

Release build, Linux, a project with 800 MB in 8 big files plus 5,000 or 50,000
small ones. Every screen's data, unchanged rescans and the background watcher
were already quick (under half a second at 50,000 files), so they were left
alone. Two things were slow, both about reading file contents:

* SHA-256 ran at about 240 MB/s. Scans, backups, checks and snapshots all wait on it.
* The app's one lock on the vault was held while files were read, so nothing else
  could happen until a scan, full check or export finished.

### What changed

* **SHA-256 uses the processor's SHA instructions** when it has them, and the
  portable code otherwise. A test compares the two at every length around the
  block boundaries and on big data.
* **Scans read files without holding the vault** (`files::scan_shared`): look up
  what's known, read what's new or changed, then record it. What was read is only
  used if the file's size and date are still the same when it's recorded, and the
  date isn't too recent to trust; otherwise it's read again. The background
  watcher and the refresh before a backup work the same way.
* **Exports and checking an export** hold the vault only for the database copy and
  the readable export. A second export to the same folder is refused while one is
  running, and schedule changes made during a run are kept.
* **Saving versions after a scan** is done in steps of about 0.2 seconds.
* **A full check no longer rewrites records that haven't changed.**
* The busy card says whether you can keep working.

### Results

| Operation | 5,000 files | 50,000 files |
|---|---|---|
| Full check: app blocked | 3.5 s before, at most 0.03 s now | 9.8 s before, at most 0.24 s now |
| First scan: longest single wait | 3.7 s before, 0.2 s now | 12.6 s before, 2.2 s now |
| Export with project files: longest single wait | the whole export before, 0.07 s now | the whole export before, 0.1 s now |
| Snapshot | 6.4 s before, 1.6 s now | 9.2 s before, 4.2 s now |

### Remaining concerns

* **Snapshots, imports, updates from a download and restores from an exported copy**
  still hold the vault. They're faster now, but a very big one still makes the app wait.
* **Measured on Linux with a fast disk.** On a hard drive or USB drive, reading
  is the limit, and not holding the vault matters more than the faster SHA-256.
* **The first scan of a huge project** still holds the vault for a moment while
  its files are recorded and indexed for search.

---

## Phase 5: Bambu Lab printer matching

### Issues found

| # | Issue | Effect | Fix |
|---|---|---|---|
| 5.1 | After a lost connection, a finish was credited to the job that ran before it, even when the printer was showing another one | A print that failed could be logged and checked off as printed | After missed reports the job's name and start time are compared. A job nobody saw end is recorded as unknown, and Mothball asks |
| 5.2 | A job that ended unseen while another one started was dropped without a word | Prints missing from the history | Same as 5.1 |
| 5.3 | Without a start time from the printer, jobs were told apart by name and day | The second copy printed on a day wasn't counted | Each time a job is seen starting it's a new one |
| 5.4 | The running job was only kept in memory | A print that ended while Mothball was closed lost its filament use, or was ignored when the printer gives no start time | It's kept in the database until the job ends |
| 5.5 | Old and new status were mixed after reconnecting | A partial report could be read with the old job's name | The old status is cleared, and Mothball waits for the whole new one |
| 5.6 | Jobs from plates with a name never matched | No history and no progress for them | `prints::find_plate` knows how Bambu Studio names jobs (0.17.0) |
| 5.7 | "Clock Red.3mf" and plate Red of "Clock.3mf" were the same to the matcher | The wrong plate, or no match | A name that matches to the letter wins |
| 5.8 | Matching happened once, when the print ended | A file saved or added later never got its print | Prints of the last 7 days without a project are looked at again when files change, or when a name is remembered |
| 5.9 | A wrong match couldn't be corrected | Wrong history and progress | **Move** takes it out of one project, with its count, and puts it in another |

A name that only looks like a project's is offered as **Add to ...**, never used on its own.

### Remaining concerns

* **Tested with a simulated printer only.** The job names follow Bambu Studio's
  source; a real X2D or P1S may differ.
* **When a print ended unseen**, its end time is when Mothball noticed, so no
  duration is shown.
* **Two files with the same name in two 3D printing projects** still match
  neither. The print waits to be assigned.

---

## Phase 6: Code maintainability

* `files.rs` (3,121 lines), `drive.rs` (2,648) and `printers.rs` (1,804) are split
  into parts by subject, tests in their own files. Compared line by line with the
  old files: apart from lint fixes and removed code, lines only moved.
* The three biggest screens are split the same way, without circular imports for the shared pieces.
* Five commands nothing used are gone: `tags.list`, `files.duplicates`,
  `files.activity`, `profiles.groups`, `links.for`.
* Lint warnings in `vault-core` are fixed, and the type check now fails on unused
  code in the UI.

### Remaining concerns

* `drive/runs.rs` is one long subject and still about 760 lines.
* `scripts/ui-smoke.mjs` is one long script whose steps build on each other. That's for phase 7.

### Found on the way

The stress test on Windows (seed 2, round 589) found an older bug: after a file
was renamed only by case, and another file had the same content, **Undo these
changes** took the renamed file for the one that was there before. Removing it was
refused with an error, but undoing a change could have written older content over
it. The plan now also checks that the file's own record is present (`undo.rs`).
