# Roadmap

> Part of the [Kura spec](README.md). Related: [edge](edge.md), [architecture](architecture.md).

| Phase | Meaning |
|---|---|
| **0.1 to 0.6** | Alpha: one release per phase, each a complete flow that ends in its exit end-to-end tests. 0.6 is the **MVP**, the first usable release: one person or a family can upload, browse and organize their photos and videos. Unmarked behavior in the fragments is MVP scope |
| **0.7 to 0.13** | Beta: the same rule, up to the first complete release. Committed scope |
| **1.0** | The first complete release: no new features, only closing what the beta left open. The fragments mark everything from 0.7 to 1.0 "(1.0)" |
| **In the roadmap** | Will be built after 1.0, in the order of its groups, since each one builds on the ones before. The architecture must not block it. The fragments mark it "(planned)" |
| **Not on the roadmap** | Ideas that could be reconsidered, but nothing is built for them. The architecture does not account for them |

Every phase keeps the end-to-end tests of the earlier ones green: a phase is done when its own exit tests and all earlier ones pass.

## Alpha: up to the MVP

**0.1 Walking skeleton**
- Owner and first-run setup with a one-time code from the server log ([accounts](accounts.md#owner-and-setup)), sign-in, sign-out and sessions, security baseline ([security](security.md)), except failed sign-in protection (0.5)
- Web ingest of JPEG, PNG and WebP into the fixed library layout ([layout](storage.md#layout)): `Content-Length` enforced (`411`, `asset.empty`, the stream cut past it, [upload gates](ingest.md#upload-gates)), any other format refused by its signature (`415`), and a second upload of the same bytes answered `409 asset.duplicate` by the unique index ([duplicates](ingest.md#duplicates)). The other upload gates come in 0.2, and `GET /api/v1/server` returns only `version` until each other field arrives with its key (0.2, 0.3)
- The DB is created with incremental auto-vacuum ([maintenance](maintenance.md)); the daily pass comes in 0.3
- Metadata reader and capture-date resolution ([ingest](ingest.md#metadata-reader)); fuzzing the reader in `common` with `cargo-fuzz`, in the tests
- `Store` facade with the `local` backend (`tokio::fs`)
- Job queue in the DB (the only pipeline state): leases, retries, priority (interactive uploads before bulk imports), and `codec`
- Thumbnails, previews and ThumbHash
- Virtualized timeline (justified rows, days grouped inline, see [frontend-grid](frontend-grid.md)), viewer, asset events over SSE ([events](events.md))
- i18n (`es`, `en`) from the first string; responsive UI (usable on phones), dark/light mode
- Deployment profile A, with each release's images published for amd64 ([deployment](deployment.md))
- `cargo-deny` in the build: dependency licenses ([licensing](licensing.md)) and RustSec advisories ([security](security.md)). License compliance also covers the pnpm license check, generated `THIRD-PARTY-LICENSES` in every artifact, "Source code" link in the web ([licensing](licensing.md))
- End-to-end tests with Playwright, and CI running every test on each change
- Exit tests: setup → sign in → upload a JPEG → its placeholder, then its thumbnail → open the viewer → sign out; a photo without EXIF takes its date from its `mtime`

**0.2 Video and robust uploads**
- MP4 and MOV, with their metadata and a frame for the thumbnail; playback of the original video with Range
- Download the original file
- The existence check; duplicates (`409`, since 0.1) shown as already present and unsupported formats (`415`, since 0.1) skipped, in the web
- Upload gates: size limits, uploads in progress per user, free-space reserve, stalled uploads, pixel cap ([ingest](ingest.md#upload-gates))
- Test file corpus (camera brands, odd EXIF, videos)
- Exit tests: upload a video and play it; a duplicate shows as "already present"; an unsupported or too large file is skipped

**0.3 Organize**
- Favorites, archive, trash (restore, empty, purge in batches and daily)
- "Recently added" view: every asset not archived or trashed, by upload time, newest first ([API](api.md#timeline))
- Multi-select, with Shift to select a range, and bulk actions
- Basic keyboard shortcuts (arrows, Esc, select, delete)
- Deleted data leaves the DB without pausing anything: `secure_delete`, the incremental vacuum steps and a daily checkpoint ([maintenance](maintenance.md))
- Daily consistent DB copy (`db/backups/kura-latest.sqlite`), so a backup of `/data` taken while `api` runs holds a usable DB ([maintenance](maintenance.md#daily-db-copy))
- Exit tests: favorite → archive → trash → restore → empty the trash; a Shift range across months; browsing, selecting and trashing with the keyboard only

**0.4 Albums**
- Manual albums: create, rename, delete, add and remove assets, cover, limits
- Uploading from an album page adds the files to it (bulk `album_add` after each upload, [ingest](ingest.md#upload-request))
- Exit tests: create an album → add assets from the timeline → drop files on the album (a duplicate is added too) → delete the album and the assets stay

**0.5 Multi-user and administration**
- Basic multi-user: the owner creates users
- Admin panel: users and jobs screens, with a live view of the queue and its speed, and a chart of what was processed in the last 7 days ([frontend-screens](frontend-screens.md)); disabling a user, and deleting one with a backup ([deletion](deletion.md))
- Failed sign-in protection: short growing waits and locks per user name and IP, a per-IP limit and unlock by the owner ([accounts](accounts.md#failed-sign-ins))
- Re-authentication ([accounts](accounts.md#roles-and-re-authentication))
- Account page (password, preferences, devices) and API keys, created there or by an `api_key` login, which `kura-cli` uses from 0.6 ([accounts](accounts.md#tokens-and-sessions), [API](api.md#session-and-server))
- Exit tests: the owner creates B, B signs in and sees only their library; three wrong passwords → locked → the owner unlocks; deleting B with a backup shows its path; each re-authenticated action asks for the password; disabling a user does not

**0.6 CLI and deployment: the MVP**
- CLI ingest: `kura-cli` login, logout, upload (`--watch`, `--album`) and status ([CLI](cli.md)); uploads accept the client's optional BLAKE3 as `hash` (the CLI sends it), refused with `400 asset.hash_mismatch` when it differs ([ingest](ingest.md#upload-request))
- Deployment profile C: one machine over plain HTTP, on a LAN and over Tailscale, with its limits ([deployment](deployment.md))
- The OpenAPI spec served at `/api/v1/openapi.json`, behind login, for scripts; no docs viewer is bundled ([API](api.md#conventions))
- Exit tests: `kura-cli upload` of a folder → the web shows it; running it again uploads nothing; `--watch` picks up a new file; a Profile C instance works over plain HTTP on the LAN

## Beta: up to 1.0

**0.7 HEIC/HEIF and AVIF**
- HEIC/HEIF photos (iPhones save HEIC by default) and AVIF: detected by their `ftyp` brands, compatible ones included, the pixel cap from the primary item's `ispe` (grid images included), display size from `ispe` with `clap`, `irot` and `imir`, the capture date from the Exif item, decoded by libvips `heifload` (libheif, with libde265 for HEVC and dav1d for AV1), and the metadata reader's fuzzing extended to them ([ingest](ingest.md#formats))
- Exit tests: upload an iPhone HEIC and an AVIF → their thumbnails and EXIF dates; a HEIC whose grid exceeds the pixel cap is rejected

**0.8 Benchmark against Immich**
- A script in `bench/` fills a folder with test photos, spins up isolated Kura and Immich environments, and measures the time until 1, 10, 100 and 1000 images are uploaded and processed on each.

**0.9 Viewer and metadata**
- Info panel in the viewer: date, file name, dimensions, file size, camera, lens and exposure ([frontend-grid](frontend-grid.md))
- Editing the capture date and time (one asset or in bulk: set or shift) and a description, stored in the DB ([data model](data-model.md#dates-and-time-zones), [description](data-model.md#contents-and-assets))
- Full set of keyboard shortcuts: favorite, archive, add to album, download, edit date, restore, info panel, video play, range selection and a `?` help dialog, each doing what its button does; can be turned off (`/` joins with search in 0.10) ([frontend-grid](frontend-grid.md))
- Timeline density zoom: pinch, Ctrl + wheel or a slider changes how many photos fit per row ([frontend-grid](frontend-grid.md))
- Album list sorting: last changed, name or item count, ascending or descending ([frontend-screens](frontend-screens.md))
- Exit tests: shift the date of a selection and see it move in the timeline; "Use the file's date" restores it; a description survives a reload; every key in the `?` dialog does what its button does

**0.10 Search and ZIP downloads**
- Search filters: text in the file name and description, photo/video, capture date, favorite, archived, in an album; advanced: camera, file size, format, orientation, video duration, upload date ([API](api.md#search)); `/` focuses search
- Download a selection or an album as a ZIP built while it streams (never held in memory) ([API](api.md#assets)). Entry names use the same portable sanitization as library keys (no `..`, separators or control characters), deduplicated with `_<n>` ignoring case, plus the detected-format extension rule of single downloads ([API](api.md#assets)), so the owner of a shared album cannot plant `../../.bashrc` or an executable extension in a member's ZIP
- Exit tests: each filter narrows the results; a ZIP of an album holds every asset with safe, unique names

**0.11 Account security**
- In-app notifications: a bell with events in a table (new sign-in, security changes) and the sign-in lock with "Was this you?" ([notifications](notifications.md))
- Forced password change on the first login after the owner creates the user or resets their password, so the owner never keeps knowing anyone's password ([accounts](accounts.md#passwords-and-user-names))
- API key scopes: `full` or `upload` (MVP keys stay `full`) ([accounts](accounts.md#tokens-and-sessions))
- OIDC sign-in as an extra method next to the password: providers in `kura.toml`, identities bound to `issuer + sub` and linked by each user from their account, never creating users ([oidc](oidc.md))
- Exit tests: a new session leaves a notice; a reset password must be changed on the next sign-in; an `upload` key cannot read the library; linking an OIDC identity and signing in with it

**0.12 Sharing**
- Shared albums, with their `album_shared` notification, and public links (thumbnails and previews only; originals only when the link allows it) ([sharing](sharing.md))
- Exit tests: share an album with B → B gets the notice and sees it read-only; unsharing removes both; a public link works signed out and stops working once deleted

**0.13 Instance operations**
- Per-user quotas, set by the owner; nothing is deleted when one is exceeded, new uploads are refused ([ingest](ingest.md#upload-gates))
- Usage statistics: each user's storage use in their account, and per user (used, quota, photos, videos) with totals in the admin Users tab
- Periodic integrity check, read-only, every 30 days and on demand by the owner (BLAKE3 re-hash, originals without a DB row or rows without their original, missing derived files; reports and deletes nothing, `exports/` is never touched) ([maintenance](maintenance.md#integrity-check-10))
- The notification states for quota, low disk space and integrity findings ([notifications](notifications.md#states))
- Deployment profile B documented
- Exit tests: a user over quota gets `507` and the notice; the integrity check reports a missing original and deletes nothing

**1.0 Close**
- No new features. Every "set by measuring" value of the features up to 1.0 gets its measured value.
- Upgrading from the last 0.x release is tested, with its DB snapshot ([data model](data-model.md)).
- The whole end-to-end suite passes, and the documentation is complete.

## In the roadmap

After 1.0, built group by group in this order.

**1. Base**
- Resumable chunked uploads: Kura's own offset-based protocol, sessions in memory, the MVP ingest split so finalize is shared ([ingest](ingest.md#resumable-uploads-planned))
- Restoring the daily DB copy from the admin panel ([maintenance](maintenance.md#daily-db-copy))
- Pausing and resuming jobs from the jobs panel
- Images for arm64 too (single-board computers and ARM servers), built on native arm64 runners in CI, with the end-to-end tests passing on them ([deployment](deployment.md))
- argon2id time per check measured on a Raspberry Pi class board, given in the docs next to the reference hardware's ([accounts](accounts.md#passwords-and-user-names))
- Full account export: each user downloads their own library ("Export my library" in the account page) as one ZIP streamed like a [ZIP download](api.md#assets), never written on the server, so there is nothing to expire or clean up and an interrupted export starts over. Only the user's own assets, not trashed ones nor those seen through shared albums.
  - Folders follow the library layout without the user id (`<YYYY>/<YYYY-MM-DD>/<name>.<ext>`), so the export looks like the server's `library/`.
  - Next to each asset with an edited date or a description, an XMP sidecar (`<name>.<ext>.xmp`, the digiKam and darktable naming) generated at that moment from the DB, carrying the edited date (`exif:DateTimeOriginal`, `photoshop:DateCreated`, `xmp:CreateDate`) and the description (`dc:description`). Sidecars exist only inside the ZIP, never kept in sync on the server.
  - At the root, `kura.json` with albums, favorites, archived flags, dates and descriptions, in the same versioned format as the deletion backup's `user.json` ([deletion](deletion.md)), so one importer can read both.
  - `full` scope only.
- "On this day": a row of cards above the timeline ("1 year ago", "3 years ago") with photos taken on today's day and month in earlier years, opening the viewer on them. Hidden when there are none. A plain query on the local capture date (the browser sends today's date), no ML or curation, unlike smart memories, which are not on the roadmap

**2. Machine learning**
- Machine learning (`ai` service): CLIP semantic search and near-duplicates (pairs of CLIP embeddings closer than a threshold, the same approach Immich uses; no separate perceptual hash). Models (hundreds of MB to over 1 GB) live in a `models/` volume: downloaded once when the owner enables ML or, on an isolated homelab, copied into that folder by hand (no command), and checksum-verified before loading
- Face recognition (check model licenses)
- People shared across users (needs face recognition)
- Combined search: people, date and text in one query. Like semantic search, it uses the search field and `/search`, with results ordered by relevance
- OCR
- ML indexing that throttles itself under load

**3. Video**
- H.264 video version (hardware transcoding), on-the-fly HLS. Brings separate video slots in `codec`, since transcoding time grows with video length
- MKV videos (rejected as unsupported until then)
- Animated video thumbnails
- Several `codec` instances, on the same or other machines, claiming from the same `api` (a remote one reaches the worker API over Tailscale, so the worker API also listens on TCP then)

**4. Clients**
- `kura-cli` for Linux on arm64, macOS and Windows, with its tests run on each in CI ([CLI](cli.md#distribution))
- Installable PWA (needs HTTPS: not in Profile C)
- Native Android app (Android blocks plain HTTP by default; how it treats Profile C is decided with its design), with automatic backup, "free up space" (delete what is already backed up) and syncing server deletions to the phone
- Google Takeout import (`kura-cli import takeout <parts…>`), reading the archives in place, never extracting them to disk:
  - ZIP only: its central directory lets the CLI jump to each file and decompress it while uploading (ZIP64 for the 50 GB parts). A `.tgz` has no index, so the CLI asks for the export again as ZIP.
  - All parts at once: Google spreads a photo and its JSON across different parts, so the CLI first reads every part's central directory (fast, nothing decompressed), pairs each file with its JSON, then uploads.
  - The existence check needs the BLAKE3 before uploading: photos (up to ~100 MB) are read once into memory, hashed and uploaded from there; larger videos are read twice, once to hash and once to upload.
  - From the JSON: `photoTakenTime` is sent as the upload's `mtime`, the capture date's third source after EXIF and video, so photos Google stripped of EXIF keep their date with no API change; `description` becomes the description, `favorited` and `archived` the flags; trashed items are skipped; album folders become albums, and the same photo in a year folder and an album folder is uploaded once thanks to the hash. `geoData` is ignored until location editing exists.
  - Pairing handles Google's naming: `.supplemental-metadata.json` (since late 2024) and the older `.json`, names truncated (`.supplemental-metada.json`), the counter moved before `.json` (`IMG.jpg(1)` ↔ `IMG.jpg.supplemental-metadata(1).json`), `-edited` copies sharing the original's JSON, and the video half of a Live Photo having none.
- Local hash cache in the CLI (path, size, mtime → BLAKE3), only if measurements show re-hashing is too slow for large libraries ([CLI](cli.md#upload))

**5. Security**
- `codec` without the `library/` mount: `api` sends each job's original over the worker API, so a compromised `codec` only sees what it processes from then on. Evaluated by measuring the cost for large videos ([security](security.md))
- Security hardening: deep file validation (the file must actually decode, beyond the signature check done at ingest)
- Per-user E2EE library, with ML and processing on the client (needs HTTPS: not in Profile C)
- Locked folder with a PIN (a kind of library, which brings the `libraries` table, [data model](data-model.md#libraries-and-ownership))
- Profile B variant with TLS passthrough: TLS ends on the homelab, so the VPS never sees clear text. Incompatible with `edge`, which needs to read the responses it caches

**6. Scale and storage**
- S3 storage backend (`object_store`, behind the `s3` Cargo feature)
- Postgres + pgvector adapter: the repository module becomes a trait or enum with a second implementation, with its own SQL and migrations
- Storage extensions: extra read-only folders for the `local` backend
- Configurable path template for `library/` (only affects new files). Until then the layout in [storage](storage.md#layout) is fixed
- Observability beyond logs: OpenTelemetry traces and Prometheus metrics, sent only to endpoints configured in `kura.toml` (this is not telemetry, see the [principles](README.md#principles))
- **Media cache on the frontend node (`edge`)**: an optional cache for thumbnails and previews on the VPS, chosen at deployment time. Design in [edge](edge.md).

**7. Sharing and editing**
- Roles in shared albums (viewer, contributor, admin)
- Public links with expiry, password and a custom slug
- Sharing a whole library with another user (read access; not a shared family space)
- Non-destructive image edits, as in Immich: an ordered list of operations per asset stored in the DB (crop first, rotation at any angle, mirror; later exposure and filters), and the original never changes. Videos are not editable.
  - The editor previews with CSS only while editing; on save `codec` renders per-asset derived files with the edits (new hash, new URL), so every client sees the same image. Only the edited thumbnail and preview are stored, since they are viewed constantly.
  - Downloads offer the edited version or the original. The edited one is rendered only when asked for, never stored: `api` queues an interactive-priority render job, `codec` renders it at full resolution in the original's format with the original's EXIF (orientation and dimensions corrected), and `api` forwards the result to the client as it arrives, without writing it to disk, like a [ZIP download](api.md#assets). So there is nothing to keep, cache or clean up; downloading again renders again. The render result needs its own body limit, sized for a full-resolution image.
  - To solve when designed: jobs are unique per content and these are per asset, derived-file cleanup must also check assets, and a crop changes the display size and the ThumbHash
- Manual stacks (shares `asset_relations` with RAW + JPEG and bursts)
- Formats: RAW (re-evaluate exiftool for RAW and maker notes), RAW + JPEG, bursts (needs an `asset_relations` table), Live/Motion Photos
- Offline reverse geocoding (GeoNames), and editing an asset's location with it: in 1.0 location is shown nowhere, so it is not editable yet. Geocoding adds place to combined search

## Not on the roadmap

Ideas that could be reconsidered; nothing is built for them.
- Folder view, iCloud import
- Shared family space
- Photofield-style semantic zoom
- Smart (rule-based) albums, ratings, slideshow
- Guest uploads through a link
- Frame previews on the video seek bar
- Email notifications (SMTP): password resets are done by the owner, and share notices live in the app
- Likes and comments, user groups, workflows and automations
- Birthday and smart memories, Explore page
- 360° photos, HDR photos and video (the original plays as is, so HDR video shows where the screen supports it)
- Map view of photos by GPS location, and map heatmap
- Chromecast/AirPlay (Safari offers AirPlay on `<video>` natively), desktop client, WebDAV, photo frame mode
