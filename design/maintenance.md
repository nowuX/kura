# Maintenance

> Part of the [Kura spec](README.md). Related: [deletion](deletion.md), [data-model](data-model.md), [storage](storage.md), [api](api.md#admin), [notifications](notifications.md).

How deleted data leaves the DB file without pausing anything, the daily DB copy, and the integrity check (1.0). What deleted data leaves behind meanwhile is in [what "permanently" means](deletion.md#what-permanently-means).

## Deleted data in the database

SQLite keeps deleted data in free pages of the DB file, and earlier versions of each page in the WAL, until they are reused. Kura clears it as it goes, with SQLite's own settings, so nothing ever pauses writes or rewrites the file.

- **`PRAGMA secure_delete = ON`** on every connection (it is not stored in the file): SQLite overwrites deleted content with zeros as part of the delete, so a deleted row leaves the DB file when its change is checkpointed, not when its page happens to be reused.
- **`PRAGMA auto_vacuum = INCREMENTAL`**, set when `api` creates the DB, before the first migration, since it cannot be turned on later without rewriting the file: free pages are tracked so they can be given back to the filesystem.
- **Daily pass** in the background loop, after the trash purge has deleted the batches it marked (so neither the checkpoint nor the copy below keeps what it purged): `wal_checkpoint(TRUNCATE)`, so earlier page versions leave the WAL; `incremental_vacuum` in steps of 512 pages (2 MiB), each its own transaction, so no step holds the single writer for long (on the reference hardware a step takes about 10 ms, and about every second one runs SQLite's WAL auto-checkpoint, about 100 ms); and `PRAGMA optimize`. Before them it deletes the hours of the [job history](pipeline.md) older than 8 days. A checkpoint that open readers keep from finishing is tried again on the next pass. It runs when `api` starts, after the migrations, and every 24 h after, with nothing stored.
- There is no `VACUUM`: it would pause every write for as long as it takes to rewrite the DB and need free space equal to its size, only to defragment the file. Whoever runs the server can run it with `api` stopped.
- Derived files that no content references are left only if `api` crashes between writing a result's files and committing it, or between the commit that drops a file's key (a purge or a regeneration, [deletion](deletion.md#trash-and-purge)) and deleting the file. They are never served, take a few hundred KB each, and nothing scans for them.

## Daily DB copy

- At the end of the daily pass, after the purge, the checkpoint and the vacuum steps, `api` runs `VACUUM INTO` a temp file in `db/backups/`, fsyncs it and renames it over `kura-latest.sqlite`. So `db/backups/kura-latest.sqlite` is always a whole, consistent copy of the DB, at most a day old unless a pass skipped it (below), and a backup of `/data` taken while `api` runs holds one ([deployment](deployment.md)).
- `VACUUM INTO` runs on a read connection, never the writer ([data model](data-model.md#connections)), and reads a snapshot, so writes go on meanwhile. A temp file left by a crash is deleted first.
- One copy only: keeping older ones is the job of the owner's backup tool.
- It is skipped, with a warning in the log, when it would leave less than `min_free_space` free on the data disk ([ingest](ingest.md#upload-gates)); the previous copy stays until a pass writes a new one.

## Integrity check (1.0)

The integrity check is read-only: it re-hashes originals with BLAKE3 against their content hash and reports corrupted originals, originals without a DB row, rows without their original and referenced derived files that are missing. It deletes nothing, since an unexpected original may be a real photo; the owner decides. It needs no pause.

- It never scans `staging/` or `exports/`, never follows symlinks, and treats assets marked for purge as neither missing nor orphaned.
- Started by the owner ("Check now" in the Integrity tab, [API](api.md#admin)), one at a time, and on its own every 30 days after the last completed run (a fixed period, like the daily trash purge). It runs in the background loop and reads one file at a time.
- Uploads, purges and regenerations go on during the scan, so every finding is checked again against the DB and the disk when it ends; a file committed but not yet inserted, a row purged meanwhile or a derived file just replaced is never reported.
- Only the last report is kept, as JSON in a one-row state table: start, duration, files and bytes checked, and per category the count and up to 200 entries (key, plus user and asset id where they apply: an orphaned file has no asset, a missing derived file no user). A run cut off by a restart is marked interrupted and the previous report stays.
- The owner sees it in the Integrity tab, a run with findings logs a warning, and the owner gets an `integrity_findings` [notification](notifications.md#states) until a clean run or until they dismiss it (a flag on the report). There is no repair button: a corrupted or missing original comes back from the owner's backup ([deployment](deployment.md)), and missing derived files are regenerated by "Reprocess everything" in the jobs panel.
