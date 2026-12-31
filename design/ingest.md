# Ingest and formats

> Part of the [Kura spec](README.md). Related: [storage](storage.md), [data-model](data-model.md), [pipeline](pipeline.md), [deletion](deletion.md).

Getting a file into a library: the upload request and its gates, the flow from staging to the stored asset, duplicates, the metadata reader, resumable uploads (planned) and the supported formats. Trash and purge are in [deletion](deletion.md#trash-and-purge).

## Upload flow

An upload, from the request to the stored asset (details in the sections below):

```mermaid
flowchart TD
    A[POST /api/v1/assets] --> G{Checks before the body}
    G -- no valid token --> E401[401]
    G -- Content-Length missing or 0 --> E411[411 request.length_required or 400 asset.empty]
    G -- over max_upload_size --> E413[413 asset.too_large]
    G -- "uploads_per_user, or 2 × max_upload_size, in progress" --> E429[429 asset.too_many_uploads]
    G -- "quota (1.0) or free-space reserve" --> E507[507]
    G -- ok --> S[Stream into staging/ while computing BLAKE3]
    S -- cut, or under 256 KiB per 60 s --> X[staging file deleted, 408 asset.upload_stalled]
    S --> H{CLI hash differs?}
    H -- yes --> EH[400 asset.hash_mismatch]
    H -- no --> F{Signature, dimensions, pixel cap}
    F -- unsupported --> E415[415 asset.unsupported_format]
    F -- too many pixels --> E413P[413 asset.too_many_pixels]
    F -- ok --> D{Already in the user's library?}
    D -- yes --> E409[409 asset.duplicate or duplicate_in_trash]
    D -- no --> C[Capture date, display size, library key]
    C --> K[Commit staging/ to library/]
    K --> R{Token and user still valid?}
    R -- no --> E401B[401, committed file deleted]
    R -- yes --> I[Insert asset and codec job in one transaction]
    I --> OK[201 with the asset]
```

- **Steps**:
  1. The stream goes to `staging/<uuid>` while BLAKE3 is computed.
  2. If the upload is interrupted, the staging file is deleted. Files left behind by a crash are removed when `api` starts: it empties `staging/`, which is safe because there is exactly one `api`.
  3. Once complete: check the client `hash` when given (`400 asset.hash_mismatch`), check the real format from the file's signature (its first bytes, never the extension or `Content-Type`; unsupported → `415`, see [formats](#formats); in ISO BMFF files the `ftyp` brands decide, the major brand and the compatible ones, in this order: from 1.0 `avif` or `avis` is AVIF and `heic`, `heix`, `heim` or `heis` is HEIF; then `qt  ` is MOV and one of the MP4 video brands `isom`, `iso2` to `iso6`, `mp41`, `mp42`, `avc1` and `M4V ` is MP4; any other ISO BMFF file is unsupported), check the pixel cap (below), check for duplicates, read the capture date and the display geometry, resolve the key, `commit` and insert into the DB.
     - **Re-check**: just before the insert, `api` checks again that the token is still valid and the user still `active`: a key revoked while its upload was streaming gets `401`, and the committed file is deleted.
     - **Geometry** is read from headers only, with the same `common` reader: width and height after the EXIF orientation (for HEIF and AVIF (1.0), after the primary item's `clap` (crop), `irot` and `imir`, applied in the file's order, which take its place); for videos, width, height and rotation from the `tkhd` of the first enabled video track (the first video track when none is enabled) and the duration from `mvhd`. So a just-uploaded asset already has its exact shape (and duration) in the timeline before `codec` runs.
     - **Pixel cap**: it uses the dimensions each decoder actually decodes: JPEG's SOF, PNG's IHDR, WebP's VP8/VP8L/VP8X canvas, the primary item's `ispe` for HEIF and AVIF (1.0), before any crop; the `ispe` of an image made of others (a grid of tiles, or an overlay) must match the output size in its own data and, for videos, the coded size in the `stsd` sample entry of every video track (the largest counts), never EXIF dimension tags or `tkhd`'s presentation size, which the file's author can set freely. An image or video whose pixel count exceeds `max_image_pixels` (`kura.toml`, default 200,000,000, [configuration](configuration.md#kuratoml)) is rejected with `413 asset.too_many_pixels` before anything is queued: a few-MB PNG can declare 30,000 × 30,000 pixels and exhaust `codec`'s memory.
  4. If the content was already processed (by any user), its results already exist and nothing is enqueued. Otherwise a `codec` job is inserted, unless one already exists for that content (pending or failed, from another user's upload): the unique `(content_hash, stage)` row is shared, and the new asset shows the same state.
- **Visible while processing**: an asset appears in the timeline as soon as it is committed, with a "processing" placeholder; the SSE event swaps in the thumbnail when its `codec` job is done. If the job fails, a generic placeholder stays and the error is in the jobs panel.

## Upload request

- **Upload request**: `POST /api/v1/assets?filename=<name>&mtime=<unix ms>&tz=<zone>&hash=<blake3>` (`tz` and `hash` optional) with the file as the **raw request body** (no multipart), `Content-Type` and `Content-Length` set. The client's `Content-Type` is never trusted or stored. The body streams straight into staging while BLAKE3 is computed. The job priority comes from the credential ([pipeline](pipeline.md)).
  - `filename` is percent-encoded UTF-8 (`encodeURIComponent`, so `+` travels as `%2B`), decoded once by `api`; invalid UTF-8 is `400 request.invalid`, and the length limit applies to the decoded name.
  - `mtime` is the client's file time (browser `File.lastModified`, CLI file mtime), used as a capture-date fallback. Missing or malformed, like a missing `filename`, is `400 request.invalid`.
  - `tz` (optional) is the client's IANA time zone (the browser's `Intl` zone, the CLI's system zone), used only to turn the UTC-only date sources into a local date-time ([data model](data-model.md#dates-and-time-zones)); it is not stored.
  - `hash` (optional, sent by the CLI, which hashes every file for the existence check) is the client's BLAKE3: a malformed value is `400 request.invalid` before the body is read, and a mismatch with the hash `api` computes while streaming is `400 asset.hash_mismatch`, checked before anything else in finalize, with the staging file deleted. So a file damaged in transit or by a proxy never enters the library. The web, which does not hash, omits it.
- **Uploading into an album**: an upload never names an album. The web on an album page and `kura-cli upload --album` add the new asset afterwards with the bulk `album_add` ([API](api.md#assets)), and a duplicate too, by the `asset_id` of its `409`, unless it is in the trash (trashed assets appear nowhere). So the album permission, the entries cap and the `upload` scope's album rule (1.0) are checked in one place.
- **Existence check**: `POST /api/v1/assets/exists` takes `{ hashes }`, up to 1000 BLAKE3 hashes in lowercase hex (an empty list is allowed), and answers `{ items: [{ hash, state, asset_id }] }` in the order of the request, `state` being `missing`, `present` or `in_trash`, with `asset_id` for the last two (absent for `missing`). It looks only at the caller's own library, never the whole server, so no user can probe whether another user has a given file. The CLI uses it to upload only what is missing ([CLI](cli.md#upload)).
- **Maximum upload size** is configurable in `kura.toml`.

## Upload gates

- **Checked before reading the body**: authentication, `Content-Length` (required: `411 request.length_required` without it, `400 asset.empty` when it is 0, and the stream is cut if it goes past the declared length), `max_upload_size` (`413 asset.too_large`), the user's uploads in progress (at most `uploads_per_user` at once, 16 by default, [configuration](configuration.md#limits), and at most twice `max_upload_size` in declared sizes together; `429 asset.too_many_uploads`), the user's quota (1.0) and the free-space reserve below. A body must keep moving: less than 256 KiB received in any 60 s window (about 4 KiB/s, below even a poor mobile link shared by several parallel uploads) cuts it with `408 asset.upload_stalled` and deletes its staging file. A trickle of one byte every few seconds therefore cannot keep an upload, and its share of the reserve, alive. An unauthenticated or oversized request never writes a byte to `staging/`.
- **Quota** (1.0): an upload is refused with `507 user.quota_exceeded` if the user's [storage use](data-model.md#storage-use-10), plus the declared sizes of their uploads in progress, plus this `Content-Length` (each counted as at least 64 KiB, as in storage use), would exceed their quota. Check and reservation run under a per-user lock, and the reservation is released only after the insert commits (or the upload fails), so two parallel uploads can never both pass against the same remaining quota. Duplicates add nothing, but only once past this gate: the web does not hash before uploading, so an over-quota user dropping a photo they already have still gets the `507`. Only the owner sets quotas ([API](api.md#admin)). From 90 % of the quota the user sees a `quota` [notification](notifications.md#states) until they free space.
- **Free-space reserve**: an upload is refused with `507 server.storage_full` if it would leave the data disk with less than `min_free_space` (`kura.toml`, default `2GiB`, [configuration](configuration.md#kuratoml)). The check subtracts the declared sizes of the uploads already in progress, so twenty parallel uploads cannot each pass against the same free space and fill the disk together. The cap on declared sizes in progress bounds what one user can hold reserved to twice `max_upload_size`, however slowly they send, so slow uploads cannot keep every other user at `507`; per-user quotas (1.0) tighten it further. Derived files are written only above the reserve too ([pipeline](pipeline.md)), and below it every other user write that adds rows (creating albums, adding to albums, edits, creating a user, "Reprocess everything") answers `507 server.storage_full` as well (renaming an album adds none, so it is never refused); session sign-in (capped per user), password changes and resets, revocations, disabling a user, deletions and purges keep working, with the notices they leave, so the reserve stays for them; API key logins and creation answer `507` like other writes. Those writes and derived files compare the actual free space with `min_free_space`; only uploads also subtract the declared sizes of the uploads in progress, so uploads in progress never stop them. The DB shares that disk, so without a reserve one user or a runaway `kura-cli upload --watch` could fill it and stop SQLite from writing, which breaks every write for everyone, login included. Per-user quotas (1.0) limit each user; the reserve protects the instance. `api` logs a warning, and below twice the reserve the owner sees a `low_disk_space` [notification](notifications.md#states) (1.0).
- **Answers before the end of the body**: closing a connection with bytes unread resets it, and a client still sending would lose the answer. After any answer given before the whole body was read, `api` goes on reading and discarding the rest for up to 3 s.

## Duplicates

- **Duplicates** are checked per library, and uploads always go to the user's own library: each user keeps their own copy of the original, never a hard link to another user's file; only processing is shared ([data model](data-model.md#contents-and-assets)). A duplicate is rejected with `409 Conflict`:
  - `asset.duplicate` when the user already has that content;
  - `asset.duplicate_in_trash` when the existing asset is in the trash, so the UI can offer to restore it.
  - Both carry the existing `asset_id` ([API](api.md#conventions)).
- **Concurrent uploads** of the same content are resolved by a unique index on `(user_id, content_hash)` over assets not marked for purge (`WHERE purging = 0`, a partial index in SQLite and Postgres): the second one gets `asset.duplicate`. Assets marked for purge are invisible, so they count neither here nor in the duplicate and existence checks: re-uploading a file right after emptying the trash creates a new asset at once, instead of a `409` the CLI would take as "already present" and skip while the purge then deletes the old row.

## Metadata reader

- **The metadata reader parses untrusted files inside `api`**, the process that holds the DB, so a crafted file must never take it down. Sizes, offsets and counts in EXIF and in MP4/MOV atoms, and from 1.0 in HEIF and AVIF boxes (the size-and-type blocks those files are made of, nested like folders) are written by whoever made the file, so the reader in `common` follows these rules:
  - It never allocates from a declared size: it reads in bounded chunks with fixed caps (for example 1 MB for a metadata atom, 256 KB for EXIF), and anything larger, or larger than the file itself, is invalid. Boxes it does not need, `mdat` included (with its 64-bit size beyond 4 GB), are skipped by their declared size without reading them, so a `moov` at the end of a large video is still found.
  - Nesting is limited (for example 16 atom levels, more than any real file uses), EXIF directories have a maximum entry count, and each offset is visited once, so loops end. A file has a maximum number of boxes, atoms, chunks or segments read in total (for example 10,000); past it the file counts as unreadable. The reader runs on the blocking thread pool (`spawn_blocking`), never on the async workers that serve requests.
  - A malformed optional value (a GPS rational `0/0`, a bad offset) counts as absent and the rest is still read. Any other anomaly is an error, never a `panic`: the metadata counts as unreadable, the upload still succeeds, and the capture date falls back to the client's `mtime` and then the upload date, as for any file without a date. Dimensions that cannot be read reject the file with `415 asset.unsupported_format`, since the pixel cap needs them; so the display size always comes from ingest: for images, the decoder dimensions plus the EXIF orientation (normal when it cannot be read) or, for HEIF and AVIF (1.0), plus `clap`, `irot` and `imir`, where one that cannot be read, or an image made of others whose two sizes differ, counts as dimensions that cannot be read; for videos, `tkhd`'s size and rotation, or `stsd`'s coded size when `tkhd` cannot be read. The pixel cap always uses the decoder dimensions.
  - In HEIF and AVIF (1.0), what a decoder could take in another way than the reader makes the file unreadable: a second `meta` box, the compact `mini` box that a decoder takes instead of `meta`, or a primary image with two types, two sizes, two sets of properties or two locations. The Exif item read is the one the file says describes the primary image. A crop is rounded as libheif does, and one that goes past the image cannot be read.
  - It is fuzzed with `cargo-fuzz` (millions of mutated inputs seeded with real photos and videos, looking for panics, hangs and excessive memory) as part of the tests, in development and CI, never in production.

## Resumable uploads (planned)

Defined now so the MVP ingest leaves room for it. Why: a dropped connection on a multi-GB video restarts from zero, proxies or tunnels with a body limit (Cloudflare's 100 MB) reject large single requests, and the planned Android app will upload in the background over flaky links.

- **Protocol**: Kura's own, under `/api/v1`, not tus and not the IETF "Resumable Uploads for HTTP" draft: every client is Kura's own (web, CLI, later Android), the draft still changes and relies on `104` interim responses that proxies often drop. It follows the draft's model (offset-based appends, ask for the offset to resume), so moving to it later is mechanical.
  - `POST /api/v1/uploads?filename&mtime&tz[&hash]` (same parameters and encoding as a normal upload) with `Upload-Length` and an empty body → `201 { id, offset: 0 }`. Every gate of a normal upload runs here against the total length (authentication, `max_upload_size`, `uploads_per_user`, quota, free-space reserve), and the session holds the reservation. `Upload-Length: 0` is `400 asset.empty` and a non-empty body `400 request.invalid`.
  - `PATCH /api/v1/uploads/<id>` with `Upload-Offset`, `Content-Length` (`411 request.length_required` without it) and the next chunk as raw body → `200 { offset }`. The offset must equal the bytes received so far (`409 upload.offset_mismatch`, carrying the current `offset`); going past `Upload-Length` is `413`. Every chunk but the last is at least 1 MiB, and an empty one is refused. The route is exempt from the 256 KiB request body limit ([API](api.md#conventions)), and the minimum-progress rule applies inside each request.
  - A chunk counts only when it arrives whole: an interrupted `PATCH` truncates the file back to the previous offset. The BLAKE3 hasher cannot be rolled back, so each `PATCH` feeds a clone of the session's hasher and the clone replaces it only when the chunk is complete; the file is never read again.
  - The `PATCH` that reaches `Upload-Length` runs the normal ingest (fsync once, client `hash`, format, pixel cap, dedup, date, key, commit, insert with the token and user re-check) and answers exactly like `POST /api/v1/assets`.
  - `GET /api/v1/uploads/<id>` → `{ offset, length }`; `DELETE /api/v1/uploads/<id>` cancels. Another user's id, an unknown one or an expired one is `404 upload.not_found`. The four routes are part of the `upload` scope ([accounts](accounts.md#tokens-and-sessions)): cancelling a session removes nothing from the library.
- **Sessions live in memory** in `api` (one `api`), with no DB table: user, the token that created it, file name, mtime, `tz`, `hash`, length, offset, hasher and last activity; the bytes go to `staging/<id>`. An `api` restart empties `staging/` as today and every session is gone, so the client starts over; network drops, the case this is for, survive.
  - A session with no `PATCH` for a few minutes (set by measuring) expires: staging file deleted, reservation released. An idle session still counts toward `uploads_per_user`, and with chunks of at least 1 MiB, holding a reservation means actually uploading, as the minimum-progress rule requires of a single upload.
  - One request at a time per session: a new `PATCH` aborts one still running (a half-open connection the client gave up on), which truncates back to its starting offset, and then checks its own offset. Expiry never touches a session with a request running; `DELETE` aborts the running request, and whoever holds the session deletes the file and releases the reservation exactly once.
  - Revoking the token that created a session ends it, and so do disabling or deleting the user. A `401` on the final `PATCH` (token revoked while it streamed) closes the session. `api reset-owner-password` runs in another process, so it takes effect at the next request or the re-check before the insert.
- **Clients**: files up to one chunk keep using `POST /api/v1/assets`, one request; larger ones use a session, with a default chunk size set by measuring and below 100 MB, so it passes common proxy body limits.
  - On a network error or a `5xx`, the client asks for the offset and continues from it with growing delays. On `404 upload.not_found` it starts the file over once; the CLI first runs the existence check, in case only the final response was lost.
  - Resuming works within one page load (web) or one run (CLI). The web sends a best-effort `DELETE` (`keepalive`) when an upload is cancelled or the tab closes, and its panel shows one progress bar per file across chunks, with "Retrying" while it waits.
- **What the MVP leaves in place**:
  - Ingest is two steps: receiving the bytes into `staging/` while hashing, and a finalize step taking the staging file, BLAKE3, the client's `hash`, length, file name, mtime, `tz`, user, token, job priority and the reservation, which does everything after. The reservation lives until the insert commits.
  - The gates and reservations work on a declared total length and an "upload in progress" handle that the request owns today and a session will own then.
  - `staging/<uuid>` names stay opaque, and the startup cleanup stays "empty `staging/`".

## Formats

| | Up to 1.0 | Planned |
|---|---|---|
| Image | JPEG, PNG, WebP; HEIC/HEIF and AVIF (1.0) | RAW |
| Video | MP4, MOV: metadata and thumbnail. The original is played if the browser supports the codec | MKV. Transcoded H.264 version |
| Composite | — | Live Photos, Motion Photos, RAW + JPEG, bursts |

Image sequences (1.0; bursts and animations in HEIF and AVIF, brands `heis` and `avis`) are photos: only the primary image is shown and the original is kept whole. One without a primary image is refused as unreadable.

Unsupported formats are **rejected** with `415 Unsupported Media Type` and the code `asset.unsupported_format`. The CLI lists them as skipped.
