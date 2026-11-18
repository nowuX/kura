# Ingest and formats

> Part of the [Kura spec](../spec.md). Related: [storage](storage.md), [data-model](data-model.md), [pipeline](pipeline.md).

## Ingest

- **Upload request**: `POST /api/v1/assets?filename=<name>&mtime=<unix ms>` with the file as the **raw request body** (no multipart), `Content-Type` and `Content-Length` set. The body streams straight into staging while BLAKE3 is computed. `mtime` is the client's file time (browser `File.lastModified`, CLI file mtime), used as a capture-date fallback. The job priority comes from the credential ([pipeline](pipeline.md)).
- **Uploading into an album**: an optional `album=<id>` (an album the caller may add to) adds the asset to that album in the same transaction. A duplicate is added too (the existing asset), unless it is in the trash: trashed assets appear nowhere, so it is not added, the same as `kura-cli upload --album`. The answer is still the usual `409` ([duplicates](#ingest)). Dropping files on an album page and `kura-cli upload --album` use it.
- **Existence check**: `POST /api/v1/assets/exists` takes up to 1000 BLAKE3 hashes and answers, for each one, `missing`, `present` (with the asset id) or `in_trash`. It looks only at the caller's own library, never the whole server, so no user can probe whether another user has a given file. The CLI uses it to upload only what is missing ([CLI](cli.md#upload)).
- **Ingest**:
  1. The stream goes to `staging/<uuid>` while BLAKE3 is computed.
  2. If the upload is interrupted, the staging file is deleted. Files left behind by a crash are removed when `api` starts: it empties `staging/`, which is safe because there is exactly one `api`.
  3. Once complete: check the real format from the file's signature (its first bytes, never the extension or `Content-Type`; unsupported → `415`, see [formats](#formats)), check for duplicates, read the capture date and the display geometry, resolve the key, `commit` and insert into the DB. The geometry is read from headers only, with the same `common` reader: width and height after the EXIF orientation; for videos, width, height and rotation from `tkhd` and the duration from `mvhd`. So a just-uploaded asset already has its exact shape (and duration) in the timeline before `codec` runs.
  4. If the content was already processed (by any user), its results already exist and nothing is enqueued. Otherwise a `codec` job is inserted, unless one already exists for that content (pending or failed, from another user's upload): the unique `(content_hash, stage)` row is shared, and the new asset shows the same state.
- **Duplicates** are checked per library, and uploads always go to the user's own library: each user keeps their own copy of the original. A duplicate is rejected with `409 Conflict`:
  - `asset.duplicate` when the user already has that content;
  - `asset.duplicate_in_trash` when the existing asset is in the trash, so the UI can offer to restore it.
  - Both carry the existing `asset_id` ([API](api.md#conventions)).
- **Concurrent uploads** of the same content are resolved by a unique constraint on `(library_id, content_hash)`: the second one gets `asset.duplicate`.
- **Maximum upload size** is configurable in `kura.toml`.
- **Visible while processing**: an asset appears in the timeline as soon as it is committed, with a "processing" placeholder; the SSE event swaps in the thumbnail when its `codec` job is done. If the job fails, a generic placeholder stays and the error is in the jobs panel.
- Trash is logical (DB only). Purge (after the trash retention, 30 days by default and a setting from v1, or manually) deletes the asset row and its file from `library/`. Automatic purge is a periodic task in `api` (the same background loop that runs the lease sweep) that runs hourly and purges what is past the retention.
- **Deleting derived files**: two different contents can produce byte-identical derived files (the same photo saved with different EXIF: the original's hash changes, the stripped thumbnail does not), so a derived file is deleted only when no `contents` row references its key (an indexed lookup).
  - When the last asset of a content is purged, the `contents` row is deleted in the same purge, along with its derived files that no other content references.
  - If that happens while `codec` is processing the content, its job row goes with the content and the result gets `409`, but the derived files it already wrote stay unreferenced. This is rare and harmless; the integrity check (v1) removes orphaned derived files, so no extra logic handles it.
  - Derived files are named after the hash of their own bytes, so a regenerated file never overwrites the old one (the storage layer is write-once): `contents` switches to the new key and the old file goes through the same reference check.

## Formats

| | MVP | Planned |
|---|---|---|
| Image | JPEG, PNG, WebP | HEIC/HEIF, AVIF, RAW |
| Video | MP4, MOV: metadata and thumbnail. The original is played if the browser supports the codec | MKV. Transcoded H.264 version |
| Composite | — | Live Photos, Motion Photos, RAW + JPEG, bursts |

Unsupported formats are **rejected** with `415 Unsupported Media Type` and the code `asset.unsupported_format`. The CLI lists them as skipped.
