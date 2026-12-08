# Deletion

> Part of the [Kura spec](README.md). Related: [accounts](accounts.md), [data-model](data-model.md), [ingest](ingest.md), [maintenance](maintenance.md), [storage](storage.md), [security](security.md).

Trash and purge of single assets, deleting a user, the optional backup, and what "permanently" means. How deleted rows leave the DB file is in [maintenance](maintenance.md).

## Trash and purge

- Trash is logical (DB only). Purge (after the trash retention, `trash_retention_days` in `kura.toml` (30 by default, [configuration](configuration.md#kuratoml)), which applies at the next daily purge to everything already in the trash, or manually) deletes the asset row and its file from `library/`. Automatic purge is a periodic task in `api` (the same background loop that runs the lease sweep) that runs once a day (when `api` starts and every 24 h after, with nothing stored, [maintenance](maintenance.md#deleted-data-in-the-database)) and purges what is past the retention, so an item can stay up to a day past it.
- **Purges run in batches**: every purge (daily, "Empty trash", "Delete permanently") first marks its assets in one short `UPDATE` (`purging = 1`), which also takes them out of every album ([data model](data-model.md#albums)). The access-control module treats a marked asset as nonexistent for every read and write (`404`, and any bulk request naming it fails), so nothing can restore or open it while its file is being deleted. Then the background loop deletes rows and files in batches of 100 assets (on the reference hardware a batch holds the single writer about 13 ms, and about 90 ms when it runs SQLite's WAL auto-checkpoint; uploads wait about as long to finish. From 250 assets every batch runs the checkpoint and costs more per asset), the same way [user deletion](#deleting-a-user) does: each original first (a missing file counts as deleted), its row after, so a crash between the two retries on the next pass instead of leaving an original on disk. SQLite has a single writer, so purging 100,000 items in one transaction would hold up every upload, `codec` result and action of every user while it lasted. The batch's reference check sees any asset uploaded again meanwhile, so the content and its derived files stay.
- **Deleting derived files**: two different contents can produce byte-identical derived files (the same photo saved with different EXIF: the original's hash changes, the stripped thumbnail does not), so a derived file is deleted only when no `contents` row references its key (an indexed lookup).
  - When the last asset of a content is purged, the `contents` row is deleted in the same purge, along with its derived files that no other content references.
  - If that happens while `codec` is processing the content, its job row goes with the content and the result gets `409`. `api` writes derived files only when it accepts a result, so nothing is left behind.
  - Derived files are named after the hash of their own bytes, so a regenerated file never overwrites the old one (the storage layer is write-once): `contents` switches to the new key and the old file goes through the same reference check.
  - Linking and deleting derived files both happen while `api` holds the writer connection ([data model](data-model.md#connections)): an accepted result links its files and commits under it, and a purge or regeneration commits and deletes the files it freed before letting it go. So a result can never link to an existing file that a purge has just counted as unreferenced and is about to delete.

## Deleting a user

Deleting a user removes everything of theirs permanently: assets, originals in `library/`, albums, tokens and, from 1.0, notifications. Nothing is transferred to another user.

- Contents other users also have stay; only contents left without any asset are deleted, with the usual purge rule ([purge](#trash-and-purge)).
- It runs in the background: the user is disabled at once (tokens deleted) and `api` purges in batches; the user's state is `deleting` until it ends (the states are `active | disabled | deleting`). Every action on a `deleting` user is refused (`409 user.deleting`); when the purge ends the user row is gone.
- An upload in progress when the user is deleted fails the token and user re-check before its insert (`401`, committed file deleted, [ingest](ingest.md#upload-flow)). One that passed the re-check just before the deletion may still commit, so the purge repeats until the library is empty and that asset is purged too (and included in the backup, if one is being written).
- **Optional backup** (on by default in the web): before purging, `api` writes `/data/exports/<user id>-<date>/` with the contents below (`user.json` carries the name). The path is stored on the user's row when the deletion is requested, so the delete request returns it at once and a restart resumes into the same folder, even past midnight; the backup is written in the background, and the purge starts only after it is complete. `user.json` is written last, through a temp file and a rename, so its presence marks a complete backup.
  - `library/`: the user's originals as hard links, instant and with no extra space, since it sits in the same mount as `library/`. The space is freed only when the backup is deleted.
  - `user.json`, a versioned format: the user (name; never credentials: no password hash, sessions or API keys), every asset (file name, path inside the backup, content hash, capture date (effective and from the file), favorite, archived, `trashed_at`, description (1.0) and image edits (planned)) and their albums with name and assets. For albums shared with others (1.0) it also lists the recipients' names, for information only. Public links are not included.
  - Derived files are left out (they are regenerated).
  - It stays on the server and is never served over HTTP, since the owner does not see other users' photos. Whoever runs the server copies or deletes it from the filesystem; the admin panel and the log show its path.
  - Its hard links have no DB rows, so the [integrity check](maintenance.md#integrity-check-10) (1.0) never touches `exports/`: it only scans `library/` and checks the referenced files in `derived/`.
- **No restore**: nothing in Kura reads a backup back. To bring a user back, the owner creates them again and the files in the backup's `library/` are uploaded like any other (`kura-cli upload --recursive`, simplest on the server itself), with the usual checks, dedup and dates read from the files. Albums, flags, edited dates and descriptions stay in `user.json` as a readable record, in the same versioned format as the planned account export ([roadmap](roadmap.md)), so a future importer can read both.

What "permanently" covers is defined [below](#what-permanently-means).

## What "permanently" means

For user deletion and "delete forever" in the trash: nothing deleted is ever reachable through Kura again. What remains, and until when:
- Earlier versions of DB pages in the WAL: until the next daily checkpoint; the DB file itself is overwritten with zeros as rows are deleted ([maintenance](maintenance.md)).
- Migration snapshots (`db/backups/`, the last three): until they rotate out, or whoever runs the server deletes them from that folder.
- The daily DB copy (`db/backups/kura-latest.sqlite`, [maintenance](maintenance.md#daily-db-copy)): until the next daily pass that writes it (at most a day later, unless low disk space skips the copy). Copies of `/data` in the owner's backups are out of Kura's scope.
- The `edge` cache (planned): its copy is never served again (`api` answers `404`, and `edge` serves nothing without `api`'s approval); it stays on the VPS disk until LRU eviction removes it.
- A backup the owner chose to write in `exports/`: kept by design.
- Blocks on the physical disk: like any deleted file, until overwritten or trimmed. Out of Kura's scope.
