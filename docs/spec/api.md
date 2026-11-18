# Public API

> Part of the [Kura spec](../spec.md). Related: [frontend](frontend.md), [frontend-grid](frontend-grid.md), [frontend-screens](frontend-screens.md), [cli](cli.md), [ingest](ingest.md), [security](security.md).

The contracts shared by the web and `kura-cli`. Upload and existence check are in [ingest](ingest.md); the worker API is in [pipeline](pipeline.md).

## Conventions

- **Versioning**: everything lives under `/api/v1`. Changes within v1 are additive only. The OpenAPI spec (utoipa) is served at `/api/v1/openapi.json` and is the source of the TypeScript client. The only routes outside `/api/v1` are the API docs page at `/api/docs`, which renders that spec, and `/health` ([architecture](architecture.md)).
- **Authentication**: one token, read from the session cookie or `Authorization: Bearer` ([data model](data-model.md)). Cookie-authenticated state-changing requests pass the CSRF `Origin` check ([security](security.md)).
- **Errors**: the HTTP status carries the class; the body says what went wrong:
  ```json
  { "errors": [{ "code": "user.name_taken", "field": "name", "message": "User name already exists" }] }
  ```
  - `code` is a stable identifier `<area>.<reason>` that the web translates ([frontend](frontend.md)). It is the only part clients may branch on.
  - `field` is present only for form validation errors, so the web can mark that field. `api` is the only source of validation rules.
  - `message` is English text for logs and the CLI. The web never shows it.
  - Some codes carry extra data in the same entry: `asset.duplicate` and `asset.duplicate_in_trash` include `asset_id`, the existing asset, so the web can restore it or show it.

## Session and server

- **`POST /api/v1/auth/login`** with `{ user, password, kind, name }`:
  - `kind: "session"` (web): sets the session cookie and answers `204`. The server names the session from the `User-Agent` ("Firefox on Linux"), so it can be told apart under devices and keys.
  - `kind: "api_key"` (CLI): answers `201` with `{ secret }`, shown once. `name` labels the key (the CLI sends its hostname).
  - Wrong user name, wrong password and disabled user all answer the same `401 auth.invalid_credentials`, so the endpoint does not reveal which accounts exist. Rate limited at the proxy ([security](security.md)).
- **`POST /api/v1/auth/logout`**: revokes the token that authenticated the request (session or key) and clears the cookie.
- **`GET /api/v1/server`** (authenticated, so the exact version is not shown to anyone who asks): `{ version, max_upload_size, trash_retention_days }`. The web uses it to skip files above the limit before uploading and to show "deleted in N days" in the trash; the CLI also checks the version ([CLI](cli.md#upload)).

## Account and tokens

- `GET /api/v1/me`: user name, role, whether it is the bootstrap admin, and whether it has a password (OIDC users, v1, do not). The web uses it to decide which account sections and admin entries to show.
- `POST /api/v1/me/password` with `{ current, new }`: ends the caller's other sessions; API keys keep working ([data model](data-model.md)). Refused for the bootstrap admin, whose password comes from `kura.toml`.
- `GET /api/v1/tokens`: the caller's sessions and keys (name, kind, created, last used, and which one made the request). Expired sessions are not listed.
- `POST /api/v1/tokens` with `{ name }`: creates an API key and returns its secret once.
- `DELETE /api/v1/tokens/<id>`: revokes one token. Revoking the current session is a logout.
- `POST /api/v1/tokens/revoke-sessions`: ends every session except the current one. Keys are not touched.

## Admin

Admin only; the same endpoints back the admin panel and `kura-cli admin`.

- `GET /api/v1/admin/users` → each user with name, role, state (`active | disabled | deleting`) and last use. `POST /api/v1/admin/users` with `{ name, password, role }`.
- `PATCH /api/v1/admin/users/<id>` with `{ disabled }` or `{ role }`.
- `POST /api/v1/admin/users/<id>/password` with `{ password }`: ends that user's sessions.
- `DELETE /api/v1/admin/users/<id>`: deletes the user and everything of theirs permanently, in the background; answers `202`. With `?backup` the response includes the path of the server-side backup, which is written in the background before the purge starts ([data model](data-model.md)).
- Refused with an error: any of these on the bootstrap admin or on a user in `deleting` (`user.deleting`), and disabling, deleting or demoting oneself ([data model](data-model.md)).
- `GET /api/v1/admin/jobs`: counts per state (with the interactive share of the queue), workers (slots, in use, last contact), leased jobs (worker, running time) and failed jobs (file name, type, attempts, error). No asset ids or media links.
- `POST /api/v1/admin/jobs/retry` with `{ ids }` or `{ all_failed: true }`.
- `POST /api/v1/admin/jobs/reprocess-all`: queues the `codec` stage again for every content at bulk priority (`kura-cli admin reprocess --all`, and from v1 the settings screen after a format change).

## Assets

- **Original**: `GET /api/v1/assets/<id>/original`, with Range support and the content hash as `ETag` ([deployment](deployment.md)). Served inline, which is what `<video>` playback uses. With `?download` it adds `Content-Disposition: attachment` with the original file name (RFC 6266, UTF-8 encoded), which is what the download button uses.
- **Detail**: `GET /api/v1/assets/<id>` → what the viewer needs beyond the bucket item: preview `v`, file name, type, the favorite, archived and trashed flags for its buttons, and the local capture date-time, upload time and `trashed_at`, so a viewer opened from a link knows which month of its view to load. The v1 info panel extends this response.
- **Thumbnail and preview**: `GET /api/v1/assets/<id>/thumb?v=<hash>` and `/preview?v=<hash>` ([deployment](deployment.md)).
- **Bulk actions**: `POST /api/v1/assets/bulk` with `{ ids, action, album }`:
  - `action` is one of `favorite`, `unfavorite`, `archive`, `unarchive`, `trash`, `restore`, `purge` (only for assets already in the trash), `album_add`, `album_remove` (`album` only for the last two).
  - Up to 1000 ids per request. All or nothing in one transaction: if any id is not allowed for that action, the request fails and nothing changes.
  - One request for any selection, so selecting 500 photos never means 500 requests.
- **Whole trash**: `POST /api/v1/trash/empty` and `POST /api/v1/trash/restore` act on all of the caller's trashed assets, which can be more than the bulk limit.

## Albums

- `GET /api/v1/albums` → each album with id, name, owner, item count, capture date range, cover (asset id and thumbnail `v`, or none when empty) and last change. Albums shared with the caller (v1) are included.
- `POST /api/v1/albums` with `{ name }`; `PATCH /api/v1/albums/<id>` with `{ name }` (both fail with `album.name_taken` if the owner already uses it); `DELETE /api/v1/albums/<id>` (the assets stay).
- `GET /api/v1/albums/<id>` → the album page header: name, owner, item count, date range. Its assets come from the timeline endpoints with `?album=<id>`.
- Adding and removing assets go through the bulk actions (`album_add`, `album_remove`) or an upload with `album=<id>` ([ingest](ingest.md#ingest)).

## Timeline

- `GET /api/v1/timeline/buckets` → every month with its asset count, so the full scrollbar can be drawn at once.
- `GET /api/v1/timeline/buckets/<YYYY-MM>` → that month's assets, each with id, local capture date-time, display width and height, type, video duration, ThumbHash, thumbnail `v`, state (`processing | ready | failed`) and `favorite`.
- Grouping uses the stored local capture date, so no time zone is sent. Archive and trash semantics are in the [data model](data-model.md).
- Every view is ordered newest first, months and assets alike, albums included.
- **Every grid view uses these two endpoints** with one filter, so the web has a single grid component and layout:

  | Filter | Shows | Grouped by |
  |---|---|---|
  | none | Timeline: not archived, not trashed | Capture date |
  | `?view=favorites` | Favorites, not archived, not trashed | Capture date |
  | `?view=archive` | Archived, not trashed | Capture date |
  | `?view=recent` | Not archived, not trashed | Upload date |
  | `?view=trash` | Trashed; items add `trashed_at` | Deletion date, so what was deleted last comes first |
  | `?album=<id>` | The album's assets, not trashed | Capture date |

## Events (SSE)

- `GET /api/v1/events`, authenticated by the session cookie (`EventSource` cannot send headers; same origin, so the cookie goes along).
- A user only receives events about assets they can see.
- **Events are hints, not data**; the web refetches and never builds state from the payload:
  - `asset.created`, `asset.updated` (ready, failed, new `v`, flags) and `asset.removed` (trashed, purged), each with the asset id and every bucket month it belongs to: `capture_month`, `upload_month` and, when trashed, `trashed_month`. Each view refetches the month its own grouping uses, so recent and trash stay correct. On created and removed the web also refetches the month list, since the counts change.
  - `album.changed` with the album id, when assets are added or removed or the album is renamed (for example by `kura-cli upload --album` or another device), so an open album and the album list update.
- During bulk imports `api` batches events (for example once per second), so 10,000 CLI uploads do not cause 10,000 refetches.
- **No replay**: after a reconnect the web invalidates every query instead of asking for missed events, so `api` keeps no event buffer.
- `api` sends a `:keepalive` comment every ~30 s, since proxies close idle connections, and `X-Accel-Buffering: no`, since nginx would otherwise buffer the stream.
