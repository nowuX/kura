# Roadmap

> Part of the [Kura spec](../spec.md). Related: [edge](edge.md), [architecture](architecture.md).

| Phase | Meaning |
|---|---|
| **MVP** | Minimum viable product: the first usable release. One person or a family can upload, browse and organize their photos and videos. Built first |
| **v1** | The first complete release, built right after the MVP. Committed scope |
| **Planned, high priority** | Comes right after the basics work, before the rest of the planned items |
| **Planned** | Will be built, with no phase or date yet. The architecture must not block it, and some already have structure in place (`libraries.kind`, `libraries.encryption`) |
| **To review** | Found in the research, not discussed yet. No decision |
| **Not planned** | Decided against. The architecture does not account for it |

**MVP**
- Web and CLI ingest, fixed library layout ([layout](storage.md#layout)), hash-based dedup, rejection of unsupported formats
- `Store` facade with the `local` backend (`tokio::fs`)
- Metadata, thumbnails and ThumbHash for MVP formats
- Playback of the original video with Range
- Job queue in the DB (the only pipeline state): leases, retries, priority (interactive uploads before bulk imports)
- Virtualized timeline (justified rows, days grouped inline, see [frontend-grid](frontend-grid.md)), viewer, favorites, archive, trash
- Manual albums, basic multi-user
- Admin panel: users and jobs screens ([frontend-screens](frontend-screens.md)). No settings screen yet: application settings keep their measured defaults
- Bootstrap admin, security baseline ([security](security.md))
- i18n (`es`, `en`)
- Download the original file
- Responsive UI (usable on phones), dark/light mode
- Basic keyboard shortcuts (arrows, Esc, select, delete)
- Multi-select, with Shift to select a range
- "Recently added" view (timeline sorted by upload time)
- API docs page at `/api/docs`, generated from the OpenAPI spec served at `/api/v1/openapi.json`. The docs viewer is bundled in the `api` image (the CSP allows no external origins)
- Deployment profile A

**v1**
- Public links without GPS (coordinates stripped on share), shared albums
- Periodic integrity check (BLAKE3 re-hash, orphaned or missing files in `library/` and `derived/`; `exports/` is never touched)
- Per-user quotas
- OIDC, optional XMP export to `sidecars/`. A failed sidecar write (for example on a read-only mount) is reported in the jobs panel, never ignored
- Deployment profile B documented
- Download several files as a ZIP built while it streams (never held in memory)
- Search filters: photo/video, date, camera, file name
- Editing date, time, description and location (stored in the DB)
- API keys with limited scopes (MVP keys have full access)
- Usage statistics per user and per server
- Admin settings screen: trash retention, format, quality and size of thumbnails and previews (a change offers to regenerate everything), quotas and usage statistics ([frontend-screens](frontend-screens.md))
- Full set of keyboard shortcuts
- Restoring a deleted user's backup (`kura-cli admin users restore <dir> [--name <new>]`, [data model](data-model.md))
- Album list sorting: last changed, name or item count, ascending or descending ([frontend-screens](frontend-screens.md))
- Forced password change on the first login after an admin creates the user or resets their password, so the admin never keeps knowing anyone's password
- Info panel in the viewer: date, file name, dimensions, file size, camera, lens and exposure ([frontend-grid](frontend-grid.md))
- Timeline density zoom: pinch, Ctrl + wheel or a slider changes how many photos fit per row ([frontend-grid](frontend-grid.md))

**Planned, high priority**
- **Benchmark against Immich** in `bench/`: a script fills a folder with test photos, spins up isolated Kura and Immich environments, and measures the time until 1, 10, 100 and 1000 images are uploaded and processed on each.

**Planned**
- Machine learning (`ai` service): CLIP semantic search and near-duplicates (pairs of CLIP embeddings closer than a threshold, the same approach Immich uses; no separate perceptual hash). Models (hundreds of MB to over 1 GB) live in a `models/` volume: downloaded once when the admin enables ML, or imported offline (`kura-cli admin models import <dir>`) on an isolated homelab, and checksum-verified before loading
- S3 storage backend (`object_store`, behind the `s3` Cargo feature)
- Formats: HEIC/HEIF, AVIF, RAW (re-evaluate exiftool for RAW and maker notes), Live/Motion Photos, RAW + JPEG, bursts (needs an `asset_relations` table)
- Test file corpus (camera brands, odd EXIF, videos)
- H.264 video version (hardware transcoding), on-the-fly HLS. Brings separate video slots in `codec`, since transcoding time grows with video length
- Automatic DB backup, and restore from the admin panel
- Pausing and resuming jobs from the jobs panel
- Security hardening: login rate limiting in `api`, deep file validation (the file must actually decode, beyond the signature check done at ingest), libvips size limits against decompression bombs, codec without network access
- Face recognition (check model licenses)
- Resumable chunked uploads
- Per-user E2EE library, with ML and processing on the client
- Storage extensions: extra read-only folders for the `local` backend
- Configurable path template for `library/` (only affects new files). Until then the layout in [storage](storage.md#layout) is fixed
- Postgres + pgvector adapter: the repository module becomes a trait or enum with a second implementation, with its own SQL and migrations
- Offline reverse geocoding (GeoNames)
- Google Takeout import (`kura-cli import takeout`)
- Installable PWA
- "On this day": a row of cards above the timeline ("1 year ago", "3 years ago") with photos taken on today's day and month in earlier years, opening the viewer on them. Hidden when there are none. A plain query on the local capture date (the browser sends today's date), no ML or curation, unlike the smart memories ruled out below
- **Media cache on the frontend node (`edge`)**: an optional cache for thumbnails and previews on the VPS, chosen at deployment time. Design in [edge](edge.md).
- Multi-arch Docker images (amd64/arm64) and CI
- Observability beyond logs: OpenTelemetry traces and Prometheus metrics, sent only to endpoints the admin runs (this is not the telemetry ruled out below)
- Several `codec` instances, on the same or other machines, claiming from the same `api` (a remote one reaches the worker API over Tailscale)
- Local hash cache in the CLI (path, size, mtime → BLAKE3), only if measurements show re-hashing is too slow for large libraries ([CLI](cli.md#upload))
- Native Android app, with automatic backup, "free up space" (delete what is already backed up) and syncing server deletions to the phone
- OCR
- Public links with expiry, password and a custom slug
- Roles in shared albums (viewer, contributor, admin)
- Combined search: people, place, date and text in one query
- People shared across users (needs face recognition)
- MKV videos (rejected as unsupported until then)
- Animated video thumbnails
- Basic edit adjustments (exposure, filters), on top of non-destructive edits
- ML indexing that throttles itself under load
- Non-destructive edits (rotate, crop): the edit is stored as parameters, the original never changes, and `codec` renders new derived files (new hash, new URL)
- Manual stacks (shares `asset_relations` with RAW + JPEG and bursts)
- Locked folder with a PIN (a `libraries.kind`)
- Sharing a whole library with another user (read access; not a shared family space)
- OIDC role sync
- Full account export (originals and metadata)
- Profile B variant with TLS passthrough: TLS ends on the homelab, so the VPS never sees clear text. Incompatible with `edge`, which needs to read the responses it caches

**Not planned**
- Folder view, iCloud import
- Telemetry of any kind: usage analytics, crash reports, update checks. Kura makes no external calls except the ones the admin configures or triggers (OIDC provider, model downloads)
- Shared family space
- Photofield-style semantic zoom
- Hard links between users' copies of the same content: each user owns a real copy of their original; only processing is shared ([data model](data-model.md))
- Smart (rule-based) albums, ratings, slideshow
- Guest uploads through a link
- Frame previews on the video seek bar
- Email notifications (SMTP): password resets are done by the admin, and share notices live in the app
- Likes and comments, user groups, workflows and automations
- Birthday and smart memories, Explore page
- 360° photos, HDR photos and video (the original plays as is, so HDR video shows where the screen supports it)
- Map view of photos by GPS location, and map heatmap
- Chromecast/AirPlay (Safari offers AirPlay on `<video>` natively), desktop client, WebDAV, photo frame mode
