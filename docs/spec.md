# Kura: specification

High performance self-hosted photo and video management solution.

License: **AGPL-3.0** (see [LICENSE](../LICENSE)).

**How to read this spec.** This page holds the principles and a map. Each topic lives in its own file under [`spec/`](spec/), short enough to read on its own: read this page first, then only the fragments your task needs. Decisions live here; research notes and benchmarks do not.

---

## Principles

- **Separate services**: `codec` and `ai` are workers that pull jobs from `api` over an internal HTTP API. `ai` (machine learning) is planned; until then the pipeline is `api` + `codec`.
- **Single writer**: only `api` touches the database. Workers are stateless.
- **No message broker**: the job queue is a table in the DB. Pipeline state has one source of truth, there is nothing to reconcile, and there is no Redis (see [pipeline](spec/pipeline.md)).
- **Versioned contracts**: the public API lives under `/api/v1` and the worker API under `/internal/v1`.
- **Immutable originals**: written on upload, deleted on purge, read-only the rest of the time.
- **Metadata lives apart**: every edit is stored in the database, never in the original files (the optional XMP sidecars of v1 are a separate copy).
- **Complete uploads only**: only fully uploaded files are processed. Until resumable uploads exist (planned), an interrupted upload is discarded.
- **Storage behind keys**: no code outside the storage layer knows about filesystem paths (see [storage](spec/storage.md)).
- **SQLite first**: all SQL lives in one repository module in `api` (concrete code over sqlx, no traits). No SQL outside it. When Postgres arrives (planned), a trait or enum is extracted at that boundary; no abstraction is paid for today.
- **Configuration split**: `kura.toml` holds infrastructure settings (paths, ports, limits, worker token, worker concurrency, bootstrap admin). Application settings (thumbnail quality, trash retention, and so on) are stored in the DB and edited in the admin panel's settings screen from v1; until then they keep their measured defaults. `kura.toml` settings never appear in the panel: they change by editing the file and restarting.
- **Process once per content**: two assets with the same bytes share all derived data and job results (see [data model](spec/data-model.md)).
- **Separable nodes**: the public entry point (the proxy, plus the optional media cache) and the backend can run on the same machine or on different ones.
- **Clients**: web and CLI.
- **Reference hardware**: a regular homelab (i7-1165G7, 16 GB, Iris Xe iGPU).

---

## Map

| Fragment | Read it for |
|---|---|
| [architecture](spec/architecture.md) | Services, who can read or write what, instance counts and concurrency, `kura.toml` keys, repository layout |
| [pipeline](spec/pipeline.md) | The job queue in the DB: enqueue, claim, leases, retries, priority, worker API, why not Redis |
| [deployment](spec/deployment.md) | Profiles A (one machine) and B (VPS + homelab over Tailscale), proxy examples, SPA serving, media URLs, container images |
| [security](spec/security.md) | MVP security baseline: cookies, CSRF, headers, published ports, Tailscale ACL |
| [backend](spec/backend.md) | Backend technology choices (axum, sqlx, libvips, ffmpeg…) |
| [api](spec/api.md) | Public API conventions and error format, login, server info, account and tokens, admin, albums, asset detail, original download, bulk actions, timeline endpoints and filters, SSE events |
| [frontend](spec/frontend.md) | Frontend technology choices, navigation and routes, preferences, session, browser support, i18n |
| [frontend-grid](spec/frontend-grid.md) | The photo grid shared by every grid screen (timeline layout, selection, touch, keyboard), upload, viewer |
| [frontend-screens](spec/frontend-screens.md) | Login, albums, library and trash, account, admin panel |
| [storage](spec/storage.md) | `Store` facade and `LocalStore`, container mounts, S3 notes, `/data` layout, filename and storage-label rules |
| [ingest](spec/ingest.md) | Upload request and flow, duplicates, processing placeholders, trash, purge and derived-file deletion, supported formats |
| [data-model](spec/data-model.md) | Contents vs assets, tokens and sessions, passwords, user names, roles, bootstrap admin, user deletion and backup, dates and time zones, ownership, archive and trash, albums, DB on local disk, migrations |
| [derived-images](spec/derived-images.md) | Thumbnail and preview sizes, formats and how they are generated |
| [cli](spec/cli.md) | `kura-cli` commands, upload and watch rules, credentials, distribution |
| [roadmap](spec/roadmap.md) | Phases (MVP, v1, planned, not planned) and every feature's phase |
| [edge](spec/edge.md) | Planned media cache for the frontend node |

---

## Glossary

- **HLS (HTTP Live Streaming):** the video is cut into segments of a few seconds at several qualities, listed in an `.m3u8` playlist. The player starts instantly, seeks anywhere and adapts quality to bandwidth. *On the fly* means segments are transcoded when requested instead of being stored.
- **Time buckets:** timeline grouping by month. The API first returns how many assets each month has, so the full scrollbar can be drawn and each month loaded when it scrolls into view.
- **ThumbHash:** a ~25-byte hash that decodes into a blurry version of the image, shown while the thumbnail loads.
