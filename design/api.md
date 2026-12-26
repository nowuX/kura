# Public API

> Part of the [Kura spec](README.md). Related: [accounts](accounts.md), [sharing](sharing.md), [frontend](frontend.md), [frontend-grid](frontend-grid.md), [frontend-screens](frontend-screens.md), [cli](cli.md), [ingest](ingest.md), [security](security.md).

The contracts shared by the web and `kura-cli`. Upload and existence check are in [ingest](ingest.md); the worker API is in [pipeline](pipeline.md).

## Conventions

- **Versioning**: everything lives under `/api/v1`. Changes within `/api/v1` are additive only. The OpenAPI spec (utoipa) is served at `/api/v1/openapi.json` and is the source of the TypeScript client. The only route outside `/api/v1` is `/health` ([architecture](architecture.md)). The spec requires authentication, like `GET /api/v1/server`, since it carries the exact version. Kura bundles no docs viewer: whoever writes scripts opens the spec in any OpenAPI viewer.
- **Authentication**: one token, read from the session cookie or `Authorization: Bearer` ([accounts](accounts.md)). Every route needs it except the public list in [security](security.md). A session cookie that is no longer valid gets `401` with the cookie cleared and `Clear-Site-Data: "cache"` ([security](security.md#sessions-and-authentication)). Cookie-authenticated state-changing requests, the session login and setup pass the CSRF `Origin` check ([security](security.md)).
- **Errors**: the HTTP status carries the class; the body says what went wrong:
  ```json
  { "errors": [{ "code": "user.name_taken", "field": "name", "message": "User name already exists" }] }
  ```
  - `code` is a stable identifier `<area>.<reason>` that the web translates ([frontend](frontend.md)); every code, with its status, is listed in [errors](errors.md). It is the only part clients may branch on.
  - `field` is present when the error belongs to one field or parameter, so the web can mark that field. `api` is the only source of validation rules.
  - `message` is English text for logs and the CLI. The web never shows it.
  - An unexpected error (`500`, a `panic` included) answers only `server.internal` with a generic message and a `request_id`; the details go to the log under that id. No `message` ever contains file paths, internal hosts or ports, SQL, stack traces or other users' data. The other `5xx` (`503`, `507`) keep their informative codes.
  - **Malformed requests** (bad JSON, a wrong type or unknown value, a malformed or missing parameter) answer `400 request.invalid`, with `field` naming the parameter or JSON field when there is one; axum's own rejections map to it, except the body limit, which keeps `413 request.body_too_large`. A malformed id in a path is `404`, like any id that does not exist; a malformed month is `400 request.invalid`, and a month with no assets an empty page.
  - **Length limits** on free text, checked by `api` (`400` with a code per field): file name 1024 bytes of UTF-8 (after decoding) (`asset.filename_too_long`; no real filesystem allows more than 255 units, and NTFS's 255 UTF-16 units are up to ~765 bytes), album name 200 characters (`album.name_too_long`), token or key name 255 characters (`token.name_too_long`; the CLI sends the hostname, up to 253), user name 64 and password 128 as in the [accounts](accounts.md#passwords-and-user-names). From 1.0: description 5000 characters, search query 500. Characters are counted as Unicode code points; the file name in bytes, since that is what limits the disk. User, album and token names are checked in this order: normalized to NFC; control characters (C0, C1) or bidirectional override characters refused (`<area>.name_invalid`); leading and trailing whitespace trimmed; empty refused (`<area>.name_invalid`); then the length. Refusing before trimming keeps a name with a control character at its end refused rather than silently cleaned. In file names those characters are replaced instead ([storage](storage.md#layout)).
  - **Request body limit**: 256 KiB for every request except uploads (`413 request.body_too_large`). The largest real bodies are a bulk action (1000 UUIDs, ~40 KB) and the existence check (1000 hashes, ~70 KB); axum's default is 2 MB.
  - Some codes carry extra data in the same entry: `server.internal` includes `request_id`; `asset.duplicate` and `asset.duplicate_in_trash` include `asset_id`, the existing asset, so the web can restore it or show it; `album.name_taken` includes `album_id` (1.0); `auth.too_many_attempts`, `auth.locked` and `auth.busy` include `retry_after`; `upload.offset_mismatch` includes `offset` (planned).

## Session and server

- **`POST /api/v1/auth/login`** with `{ user, password, kind, name }`:
  - `kind: "session"` (web): sets the session cookie and answers `204`; a user already at `sessions_per_user` loses the least recently used one ([accounts](accounts.md#tokens-and-sessions)). The server names the session from the `User-Agent` ("Firefox on Linux"), so it can be told apart under devices and keys.
  - `kind: "api_key"` (CLI): answers `201` with `{ secret }`, shown once. `name` labels the key (the CLI sends its hostname): required for this kind (`400 request.invalid` with field `name` when missing), with the token name rules, checked with the body before any wait or lock; a session ignores it. After the credentials, the [free-space reserve](ingest.md#upload-gates) (`507 server.storage_full`) and then `api_keys_per_user` (`409 token.limit_reached`). From 1.0 an optional `scope` (`full` by default, or `upload`, [accounts](accounts.md#tokens-and-sessions)); a session is always `full`.
  - With valid credentials but a pending forced password change (1.0), a session is created restricted to changing it, and an API key is refused with `403 auth.password_change_required` ([accounts](accounts.md#passwords-and-user-names)).
  - Wrong user name, wrong password and disabled user all answer the same `401 auth.invalid_credentials` in the same time, so the endpoint does not reveal which accounts exist.
  - [Failed sign-ins](accounts.md#failed-sign-ins) answer `429 auth.too_many_attempts` or `429 auth.locked` before any password check, and a saturated password-hashing semaphore `429 auth.busy` ([security](security.md)); each carries `retry_after` (seconds) in the error entry and in `Retry-After`. The proxy's rate limit stays in front.
- **`POST /api/v1/auth/logout`**: allowed with any scope; revokes the token that authenticated the request (session or key), clears the cookie and sends `Clear-Site-Data: "cache"` ([security](security.md)).
- **OIDC** (1.0, [oidc](oidc.md)): `GET /api/v1/auth/providers` (public) → `[{ id, name }]` for the login buttons. `GET /api/v1/auth/oidc/<id>/start?next=…` sets the flow cookie and redirects to the provider; `GET /api/v1/auth/oidc/<id>/callback` finishes a login or a link and always answers with a redirect, never JSON: a login goes to `next` or `/`, or to `/login?error=oidc_no_account | oidc_failed`; a link goes to `/account?linked=<id>` or `/account?error=oidc_identity_taken | oidc_already_linked | oidc_failed`, and so does a failed callback that has no valid flow cookie but a valid session. Request logs show the callback without its query string.
- **`GET /api/v1/setup`** (public): `{ needed }`, true only while the instance has no users. **`POST /api/v1/setup`** with `{ code, name, password }` creates the owner and signs it in; `404` once any user exists, `403 setup.invalid_code` (with `field: "code"`) for a wrong code, and it passes the CSRF `Origin` check like the session login. The order of checks is in [accounts](accounts.md#owner-and-setup).
- **`GET /api/v1/server`** (authenticated, so the exact version is not shown to anyone who asks): `{ version, max_upload_size, uploads_per_user, trash_retention_days }`. The web uses it to skip files above the limit before uploading, to keep its uploads in progress below `uploads_per_user` ([configuration](configuration.md#limits)) and to show "deleted in N days" in the trash; the CLI also checks the version ([CLI](cli.md#upload)).

## Account and tokens

- `GET /api/v1/me`: user name, whether it is the owner ([accounts](accounts.md#owner-and-setup)) and, from 1.0, `used_bytes`, `trash_bytes` and `quota_bytes` (null when unlimited, [data model](data-model.md#storage-use-10)), `must_change_password` and the scope of the token that made the request. The web uses it to decide which screens, account sections and admin entries to show.
- `POST /api/v1/me/password` with `{ current_password, new, revoke_keys }` → `204`: ends the caller's other sessions, and their API keys too when `revoke_keys` is true ([accounts](accounts.md)); the token that made the request stays, whatever its kind.
- `GET /api/v1/tokens` → `{ items }`: the caller's sessions and keys (id, name, kind, scope (1.0), created, last used, and which one made the request), last used first. Expired sessions are not listed.
- `POST /api/v1/tokens` with `{ name, current_password, scope }` (`scope` from 1.0, `full` by default): creates an API key and answers `201 { id, secret }`, the secret shown once. The current password is required, so a stolen session cannot turn itself into a key that never expires. At `api_keys_per_user` keys it answers `409 token.limit_reached`, as does an `api_key` login ([accounts](accounts.md#tokens-and-sessions)).
- OIDC links (1.0, [oidc](oidc.md)): `GET /api/v1/me` adds `oidc`, the caller's links (identity id, provider id, `label`, linked date and whether the provider is still configured). `POST /api/v1/me/oidc/<provider>/link` with `{ current_password }`, from a browser session only (`403 token.session_required` for an API key), answers `{ url }` and sets the flow cookie; `409 oidc.already_linked` when the caller already has a link for that provider, checked before the password; `404` for an unknown provider. `DELETE /api/v1/me/oidc/<identity id>` removes one link, with no password.
- `POST /api/v1/me/clear-sign-in-locks` (1.0) with `{ current_password }`: clears the [sign-in locks](accounts.md#failed-sign-ins) on the caller's name, from the [`sign_in_locked` notification](notifications.md#sign_in_locked).
- [Notifications](notifications.md) (1.0): `GET /api/v1/notifications` → `{ items, unread_count }`, `POST /api/v1/notifications/<id>/dismiss` and `POST /api/v1/notifications/read` with `{ ids }`.
- `DELETE /api/v1/tokens/<id>` → `204`: revokes one token; another user's or an unknown one is `404`. Revoking the current session is a logout (cookie cleared, `Clear-Site-Data` sent).
- `POST /api/v1/tokens/revoke-sessions` → `204`: ends every session except the current one. Keys are not touched.
- Every token these end or revoke closes its event streams at once ([events](events.md#stream)).

## Admin

Owner only (`403 user.owner_only` for anyone else); they back the admin panel. None of them acts on the owner's own account: its id answers `404`, like a user that does not exist. The order of checks of the re-authenticated ones is in [accounts](accounts.md#roles-and-re-authentication).

- `GET /api/v1/admin/users` → `{ items }`, each user with id, name, whether it is the owner, state (`active | disabled | deleting`), last use (`users.last_used_at`, [accounts](accounts.md#tokens-and-sessions); null before the first), `sign_in_locked` (any key of theirs is locked, [accounts](accounts.md#failed-sign-ins)) and, from 1.0, `must_change_password`, storage used, quota, photo and video counts (archived and trashed included, assets being purged not) and the providers of their OIDC links. Numbers only, never a photo. The owner comes first, then the others by name, ignoring case. `POST /api/v1/admin/users` with `{ name, password, current_password }` (the owner's own password, [re-authentication](accounts.md#roles-and-re-authentication)) → `201` with the user as in the list; a name stays taken while its user is `deleting` ([deletion](deletion.md#deleting-a-user)).
- `PATCH /api/v1/admin/users/<id>` with `{ disabled }` → `204`, and no change when the user is already in that state; enabling (`disabled: false`) always needs `current_password`. Disabling deletes the user's tokens and closes their event streams at once. From 1.0, `{ quota_bytes, current_password }` sets the user's quota (`null` removes it, and `0` or a negative value is `400 user.quota_invalid`). The owner has no quota. Lowering a quota below current use deletes nothing; it only blocks new uploads (`507 user.quota_exceeded`, [ingest](ingest.md#upload-gates)).
- `POST /api/v1/admin/users/<id>/unlock` with `{ current_password }`: clears every sign-in lock and wait on that user's name; `204` even when there was none, `409 user.deleting`.
- `POST /api/v1/admin/users/<id>/remove-oidc` (1.0): removes all of that user's OIDC links, with `{ current_password }`.
- `POST /api/v1/admin/users/<id>/password` with `{ password, revoke_keys, current_password }` → `204`: ends that user's sessions, and their API keys too when `revoke_keys` is true, and clears the sign-in locks on their name, as unlock does.
- `POST /api/v1/admin/users/<id>/delete` with `{ current_password }`: deletes the user and everything of theirs permanently, in the background; answers `202 { backup_path }`. With `?backup` (its presence is enough, whatever its value, like `?download`) it carries the path of the server-side backup, which is written in the background before the purge starts ([deletion](deletion.md#deleting-a-user)); without it the field is absent.
- Refused with an error: any action on a user in `deleting` (`409 user.deleting`, [deletion](deletion.md)).
- `GET /api/v1/admin/jobs`: counts per state (with the interactive share of the queue), workers (each id with an open claim or leased jobs: the free slots of its claim and its jobs in progress), leased jobs (job id, worker, running time in milliseconds) and failed jobs: their total and the 200 that failed last, by the time of their last failure (job id, file name, media type (photo or video), attempts, error), so a flood of failing files cannot make every poll heavy; and the [history](pipeline.md) of the last 8 days: each UTC hour in which anything ended, oldest first, with its photos and videos processed and its failed jobs. A job belongs to a content, so its file name and media type come from the content's oldest asset not being purged, whoever owns it; jobs of contents whose every asset is being purged are left out of the lists and the counts, as claims skip them, until the purge removes them. No asset ids or media links.
- `POST /api/v1/admin/jobs/retry` with `{ ids }` (up to 1000) or `{ all_failed: true }`, exactly one of the two (`400 request.invalid` otherwise) → `204`. Ids that are not failed jobs (already retried from another tab, done, unknown) are skipped.
- `POST /api/v1/admin/integrity` (1.0; read-only, so not re-authenticated) starts an [integrity check](maintenance.md#integrity-check-10) and answers `202`; `409 integrity.running` if one is running. `GET /api/v1/admin/integrity` → state (idle, running with files and bytes checked of the total, interrupted) and the last report.
- `POST /api/v1/admin/jobs/reprocess-all` with `{ current_password }`: queues the `codec` stage again for every content at bulk priority ("Reprocess everything" in the jobs panel), following the re-queue rules in the [pipeline](pipeline.md#reprocessing-everything) → `204` once queued.

## Assets

- **Upload**: `POST /api/v1/assets` with the file as its raw body ([ingest](ingest.md#upload-request)) → `201 { id, captured_at, width, height, type, duration, state }`: the local capture date-time, the display width and height, and the same `type`, `duration` and `state` as a bucket item. `thumbhash` (base64) and `v` are added once they exist; until then they are absent, in bucket items too.
- **Original**: `GET /api/v1/assets/<id>/original`, served inline (what `<video>` playback uses) with Range support; `?download` makes it a download. `ETag`, `Content-Type` and the download name follow the [media](media.md) rules.
- **Detail**: `GET /api/v1/assets/<id>` → what the viewer needs beyond the bucket item: preview `v` (`preview_v`, absent until it exists), file name, type, the favorite, archived and trashed flags for its buttons, and the local capture date-time, upload time and `trashed_at` (both instants, RFC 3339 in UTC with milliseconds), so a viewer opened from a link knows which month of its view to load. From 1.0 also the capture offset, `date_edited` and the description. The 1.0 info panel extends this response.
- **Thumbnail and preview**: `GET /api/v1/assets/<id>/thumb?v=<hash>` and `/preview?v=<hash>` ([media](media.md)).
- **Editing** (1.0, the asset's owner only, [data model](data-model.md#dates-and-time-zones), [description](data-model.md#contents-and-assets)): `PATCH /api/v1/assets/<id>` with `{ capture_date, description }`, either or both. `capture_date` is exactly `YYYY-MM-DDTHH:MM:SS`, optionally with `.sss`, then optionally `Z` or `±HH:MM` (`2024-06-15T14:30:00+02:00`, or `2024-06-15T14:30:00` when the zone is unknown); any other form, such as `+02`, is `400 asset.date_invalid`; `null` goes back to the file's date. `description` `""` or `null` removes it. Errors: `400 asset.date_invalid`, `asset.date_out_of_range`, `asset.description_too_long`, `asset.description_invalid`; someone else's asset or one in the trash is refused as for favorite and archive.
- **Bulk actions**: `POST /api/v1/assets/bulk` with `{ ids, action, album }`:
  - `action` is one of `favorite`, `unfavorite`, `archive`, `unarchive`, `trash`, `restore`, `purge`, `album_add`, `album_remove` (`album` is required for the last two and refused for the others, `400 request.invalid` with field `album`) and, from 1.0, `set_date` with `date` (same format as `capture_date`) and `shift_date` with `minutes` (positive or negative).
  - Up to 1000 ids per request, counted on the list as sent; a repeated id counts once for the action. All or nothing in one transaction: if any id is not allowed for that action, the request answers `404` without a code, like an asset the caller cannot see, and nothing changes. A trashed asset allows only `restore` and `purge`, and only a trashed one allows them. For an allowed action, setting a state an asset already has (favoriting a favorite) changes nothing. Success answers `204`, and so does an empty `ids`, which does nothing and checks nothing past the request's shape (not whether the album exists, nor the free-space reserve).
  - One request for any selection, so selecting 500 photos never means 500 requests.
- **Whole trash**: `POST /api/v1/trash/empty` acts on all of the caller's trashed assets, which can be more than the bulk limit, and answers `202`: the assets disappear at once and are deleted in the background, in batches ([deletion](deletion.md#trash-and-purge)).
- **ZIP download** (1.0), in two steps, so every error comes back to the page as JSON instead of replacing the app:
  - `POST /api/v1/downloads` with `{ ids }` (up to 1000) or `{ album }` (every asset of the album the caller can see) runs the checks below and answers `201 { id }`: a single-use ticket kept in memory (one `api`) for 60 s and bound to the token that created it. Any `full` token of the user can create one.
  - The web then opens `GET /api/v1/downloads/<id>` as a plain download link, so the browser streams the ZIP to disk with its own progress. It needs the same token (the session cookie goes along on that same-origin navigation); an unknown, used or expired ticket, or another token's, answers `404`.
  - Access is checked again before each entry, as SSE does for each event: a revoked token, a user no longer `active`, or an asset the caller can no longer see (unshared, left, trashed) drops the connection, so revoking access also stops a download in progress.
  - All or nothing, checked when the ticket is created and again when the stream starts: an asset the caller cannot see or one in the trash answers `404`; more than 1000 ids `400 download.too_many_assets`; no ids, or an album with no visible asset, `400 download.empty`. Repeated ids count once. Assets still processing or failed are included, since their originals exist.
  - Contents: only originals, flat, ordered by capture date. Entry names use the library key's portable sanitization (NFC; control, bidirectional override, separator and reserved characters and `..` to `_`; leading dots and trailing dots and spaces removed; Windows reserved names suffixed), then the detected-format extension rule of single downloads, then `_<n>` deduplication ignoring case, with the stem cut at a character boundary so stem, suffix and extension fit in 255 bytes. Each entry's time is its local capture date-time, clamped to the 1980–2107 range ZIP can hold. The archive is named after the album, sanitized the same way, or `kura-<YYYY-MM-DD>.zip` (UTC).
  - Format: no compression (photos and videos are already compressed), data descriptors so each CRC is computed while streaming and nothing is held in memory, ZIP64 per entry from the file's size and in the central directory when sizes, offsets or the entry count need it, and the UTF-8 name flag. Headers: `Content-Type: application/zip`, `Content-Disposition: attachment` (RFC 6266), `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Accel-Buffering: no` (nginx would otherwise buffer gigabytes to disk). No `Content-Length`.
  - No ZIP is ever written on the server: it exists only while it streams, so there is nothing to expire or clean up, and an interrupted download starts over.
  - At most `zip_downloads_per_user` ZIP downloads per user (2 by default, [configuration](configuration.md#limits)) stream at once, unused tickets included; another answers `429 download.busy`. A stream that sends less than 256 KiB in any 60 s window (a client that stopped reading) is closed, as uploads are cut, so slow readers cannot pile up open files and tasks in `api`.
  - A read error once streaming has started drops the connection instead of finishing a truncated archive. Never with an `upload` key or through public links.

## Albums

- `GET /api/v1/albums` → `{ items }`, last changed first (ties by id, newest first): each album with `id`, `name`, `owner` (`{ id, name }`), `item_count`, the capture date range as `first_captured_at` and `last_captured_at` (local date-times, as in bucket items; absent when the album shows no asset), `cover` (the newest asset that has a thumbnail: `asset_id` and thumbnail `v`; absent when no asset has one yet), `changed_at` (the last change, RFC 3339 in UTC, [data model](data-model.md#albums)) and `owned`. Counts, dates and cover leave out trashed assets. Albums shared with the caller (1.0) are included ([sharing](sharing.md#shared-albums-10)).
- `POST /api/v1/albums` with `{ name }` → `201` with the album as in the list; `PATCH /api/v1/albums/<id>` with `{ name }` → `204` (renaming to a variant of its own name, such as another case, is allowed; the same name changes nothing). Both fail with `409 album.name_taken` if another album of the owner already uses it (field `name`; from 1.0 the error carries that album's `album_id`, so `kura-cli upload --album` with an `upload` key finds it without listing albums); `DELETE /api/v1/albums/<id>` → `204` (the assets stay). Creating past the 1000 albums a user may own, or adding past the 100,000 album entries in total, answers `409 album.limit_reached` ([data model](data-model.md#albums)).
- `GET /api/v1/albums/<id>` → the album page header: `id`, `name`, `owner`, `item_count`, `first_captured_at` and `last_captured_at`, `owned`, as in the list. Its assets come from the timeline endpoints with `?album=<id>`.
- Adding and removing assets go through the bulk actions (`album_add`, `album_remove`), uploads into an album included ([ingest](ingest.md#upload-request)). An album holds only its owner's assets: adding anyone else's fails like favoriting it ([sharing](sharing.md#access-rule)). An album that does not exist or the caller cannot see, or an asset in the trash, fails the request whole with `404` like any refused bulk action; `album_add` below the [free-space reserve](ingest.md#upload-gates) answers `507 server.storage_full`, while `album_remove` always works.
- Only the owner renames, deletes, shares, adds to or removes from an album: a member (1.0) gets `403 album.not_owner`; someone who cannot see the album gets `404`.

## Sharing

1.0. The rules are in [sharing](sharing.md).

- `GET /api/v1/users` → id and name of every active user except the caller, for the share dialog. Any authenticated user.
- `GET /api/v1/albums/<id>/shares` (album owner) → each member with user id, name, state and the date shared.
- `POST /api/v1/albums/<id>/shares` with `{ user_id, current_password }` (album owner, [re-authenticated](accounts.md#roles-and-re-authentication)): idempotent; refused for oneself and for users who are not `active`.
- `DELETE /api/v1/albums/<id>/shares/<user_id>`: the owner removes a member, or a member removes themselves ("Leave album").
- `POST /api/v1/links` with `{ album }` or `{ asset }`, `allow_original` and `current_password` ([re-authenticated](accounts.md#roles-and-re-authentication)) → `201 { id, url }`. At `public_links_per_user` links it answers `409 link.limit_reached` ([sharing](sharing.md#public-links-10)).
- `GET /api/v1/links` → the caller's links: id, target (album id and name, or asset id and thumbnail `v`; an asset in the trash is marked and has no thumbnail), `allow_original`, creation date and `url`, so the owner can copy it again.
- `PATCH /api/v1/links/<id>` with `{ allow_original }`, plus `current_password` when it turns originals on. `DELETE /api/v1/links/<id>` revokes it.

## Public links

1.0, without an account: the token in the path is the only credential ([sharing](sharing.md#public-links-10)). Every route is a `GET` that sends no cookie, and invalid, revoked or out-of-scope requests all answer `404`.

- `GET /api/v1/public/<token>` → `kind` (`album | asset`), `allow_original`, and the album name or the asset (as in the detail below).
- `GET /api/v1/public/<token>/buckets` and `/buckets/<YYYY-MM>` (album links): like the [timeline](#timeline) endpoints, grouped by capture date; items carry no `favorite`, `archived` or file name.
- `GET /api/v1/public/<token>/assets/<id>` → id, local capture date-time, display width and height, type, `duration` (as in bucket items), ThumbHash, thumbnail and preview `v`, state, and the file name only with `allow_original`.
- `GET /api/v1/public/<token>/assets/<id>/thumb?v=<hash>`, `/preview?v=<hash>` and, with `allow_original`, `/original` (with `?download`): the link's access check, then the same media rules as the authenticated routes: stale `v` answers `302`, content-hash `ETag`, Range, detected `Content-Type`, `sandbox` and the download name rules ([media](media.md)).

## Timeline

- `GET /api/v1/timeline/buckets` → `{ items: [{ month, count }] }`, every month with its asset count, so the full scrollbar can be drawn at once.
- `GET /api/v1/timeline/buckets/<YYYY-MM>` → that month's assets, each with id, local capture date-time, display width and height, type, `duration` (a video's, in whole milliseconds; absent for photos and when unknown), ThumbHash, thumbnail `v`, state (`processing | ready | failed`), `favorite` and `archived` (albums mix both, so the selection bar needs it, and from 1.0 search and the `a` key too; both `false` for a member of a shared album (1.0), [sharing](sharing.md#access-rule)). The answer is `{ items, next_cursor }`: at most 1000 assets per page in the view's order, and `?cursor=<next_cursor>` returns the next page (`next_cursor` is null on the last one). The cursor is opaque to the web (the last item's sort value and id; one that is malformed or of another month is `400 request.invalid`), so pages stay stable while assets arrive, and a month of thousands of uploads (a first import fills one upload month) never comes back as one huge response.
- Capture-date views group by the stored local capture date; Recently added and Trash group by the UTC month of `uploaded_at` and of `trashed_at`. No time zone is sent. Inside those UTC months the web puts each item under its local day, so near a month boundary the same local day can show in two months. Archive and trash semantics are in the [data model](data-model.md#archive-and-trash).
- Every view is ordered newest first, months and assets alike, albums included. Capture-date views sort by the local date-time, milliseconds included ([data model](data-model.md#dates-and-time-zones)). Ties (equal times, or equal `trashed_at` after a bulk trash) are ordered by id, newest first, so the order is stable; album covers and ZIP entries follow the same order.
- **Recently added** is every asset not archived or trashed, ordered by `uploaded_at`, newest first, with ties ordered by id, which follows the same order.
- **Every grid view uses these two endpoints** with one filter, so the web has a single grid component and layout:

  | Filter | Shows | Grouped by |
  |---|---|---|
  | none | Timeline: not archived, not trashed | Capture date |
  | `?view=favorites` | Favorites, not archived, not trashed | Capture date |
  | `?view=archive` | Archived, not trashed | Capture date |
  | `?view=recent` | Recently added: every upload, newest first; not archived, not trashed; items add `uploaded_at` | Upload date |
  | `?view=trash` | Trashed; items add `trashed_at` | Deletion date, so what was deleted last comes first |
  | `?album=<id>` | The album's assets, archived or not, not trashed | Capture date |
  | `?view=search&…` | Search (1.0): the caller's own assets matching the [search filters](#search), not trashed | Capture date |
- **`album=`** cannot be combined with `view` (`400 request.invalid` with field `album`, as is a malformed id); an album the caller cannot see answers `404` ([sharing](sharing.md#access-rule)).

## Search

1.0. Search is one more timeline view, `?view=search` on both bucket endpoints, so results use the same grid, scrollbar and viewer. It cannot be combined with another `view` or with `album=` (`400 request.invalid`).

- **Scope**: only the caller's own assets, not trashed or being purged. Assets seen through shared albums are not searched: they appear only inside albums ([sharing](sharing.md)).
- **Filters**, combined with AND, each optional but at least one required (`400 search.empty_filter`):
  - `q`: text found anywhere in the file name or the description, ignoring case and accents ([data model](data-model.md#search-columns)). Up to 500 characters; control and bidirectional override characters are refused.
  - `type`: `photo` or `video`.
  - `from`, `to`: `YYYY-MM-DD` on the effective local capture date, both inclusive; either can be given alone, and `from` must not be after `to`.
  - `archived`: `true` only archived assets, `false` only those not archived; omitted, both.
  - `in_album`: `true` only assets in at least one album, `false` only those in none; omitted, both. An asset can only be in its owner's albums.
  - `favorite`: `true` or `false`, like `archived`.
  - Advanced, from columns that already exist:
    - `camera`: one camera name as returned by the cameras list, matched exactly (length-capped). An unknown camera finds nothing.
    - `size_min`, `size_max`: the original's size in bytes.
    - `format`: `jpeg`, `png`, `webp`, `heic`, `avif`, `mp4` or `mov`, the format detected at ingest.
    - `orientation`: `landscape`, `portrait` or `square`, from the display width and height (square when they are equal).
    - `duration_min`, `duration_max`: video duration in seconds; photos never match.
    - `uploaded_from`, `uploaded_to`: `YYYY-MM-DD` in UTC on the upload time, both inclusive. A range on the indexed `uploaded_at` ([data model](data-model.md#dates-and-time-zones)).
  - Every min/max or from/to pair accepts either bound alone, and the lower one must not exceed the upper one.
- The month endpoint applies the same filters, so a month outside the date range is empty. The result count is the sum of the month counts; there is no separate count.
- `GET /api/v1/search/cameras` → the distinct camera names among the caller's own non-trashed assets, for the camera picker (no counts). It goes through the caller's assets, never `contents` alone, which other users share.
- Errors: `400 search.query_too_long`, `search.query_invalid`, `search.invalid_filter` (a value that is not valid for its filter, named in `field`), `search.invalid_range`, `search.empty_filter`.
- Measured with 100,000 and 1,000,000 assets; extra indexes or FTS5 are added only if the measurement asks for them.
- Semantic and combined search ([planned](roadmap.md)) will use the same field and `/search` route, with results ordered by relevance instead of by month.

## Events (SSE)

- `GET /api/v1/events`: the event stream for the web, authenticated by the session cookie. Who receives what, the events and the limits are in [events](events.md).
