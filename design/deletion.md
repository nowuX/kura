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
- It runs in the background: the user is disabled at once (tokens deleted) and `api` purges in batches; the user's state is `deleting` until it ends (the states are `active | disabled | deleting`). Every action on a `deleting` user is refused (`409 user.deleting`), and the daily purge of the trash skips their assets, which their deletion purges anyway after the backup; when the purge ends the user row is gone, and only then is the name free for a new user (`409 user.name_taken` until then).
- An upload in progress when the user is deleted fails the token and user re-check before its insert (`401`, committed file deleted, [ingest](ingest.md#upload-flow)). One that passed the re-check just before the deletion may still commit, so the purge repeats until the library is empty and that asset is purged too (and included in the backup, if one is being written).
- **Optional backup** (on by default in the web): before purging, `api` writes `exports/<user id>-<YYYY-MM-DD>/` (the UTC date of the request) with the contents below (`user.json` carries the name). Its key is stored on the user's row when the deletion is requested, so the delete request returns its path at once and a restart resumes into the same folder, even past midnight. The path shown is the folder as `api` sees it, `data_dir` plus the key (`/data/exports/…` in the images); where that is on the host depends on the volume ([deployment](deployment.md)). The backup is written in the background from the user's assets and albums as they are, before any asset is marked for purge (marking takes assets out of their albums), and the purge starts only after it is complete. A backup that fails (a disk error, no space) is logged and tried again every minute and when `api` starts, for as long as it takes: until one is complete none of the user's photos or albums is deleted, they stay `deleting`, and the deletion cannot be cancelled. `user.json` is written last, to `staging/` and then linked into the folder (`write_staging` and `commit`, [storage](storage.md)), so its presence marks a complete backup. A resumed deletion writes the backup again from the stored key: links already there count as done, and a `user.json` already there (the commit finds its key taken) means the backup was complete, so the new one is discarded and the purge goes on. Nothing checks the folder otherwise.
  - `library/`: the user's originals as hard links, instant and with no extra space, since it sits in the same mount as `library/`. The space is freed only when the backup is deleted. The links are synced to disk before `user.json` appears, so before any original is purged. An original missing from the disk is logged and left out, and the deletion goes on; its entry stays in `user.json`, the only thing left of it. Each one keeps its library key without `library/<user id>/`: `library/<YYYY>/<YYYY-MM-DD>/<filename>.<ext>`.
  - `user.json`, a versioned format: the user (name; never credentials: no password hash, sessions or API keys), every asset (file name, path inside the backup, content hash, capture date (effective and from the file), favorite, archived, `trashed_at`, description (1.0) and image edits (planned)) and their albums with name and assets. For albums shared with others (1.0) it also lists the recipients' names, for information only. Public links are not included. Assets already being purged are left out, since they are already deleted. Version 1:
    ```json
    {
      "format": "kura.user", "version": 1,
      "user": { "name": "Ana" },
      "assets": [{
        "path": "library/2024/2024-06-15/IMG_0001.jpg", "file_name": "IMG_0001.jpg",
        "content_hash": "<BLAKE3, hex>",
        "captured_at": "2024-06-15T14:30:00.000+02:00", "captured_at_file": "2024-06-15T14:30:00.000+02:00",
        "favorite": false, "archived": false, "trashed_at": null
      }],
      "albums": [{ "name": "Trip", "assets": ["library/2024/2024-06-15/IMG_0001.jpg"] }]
    }
    ```
    Capture dates are local date-times with their offset when it is known ([data model](data-model.md#dates-and-time-zones)); `trashed_at` is an instant (RFC 3339 in UTC) or null; an album lists its assets by their `path`. Later fields (description, recipients) are added within version 1, which readers ignore when unknown.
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
