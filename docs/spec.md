# Kura: specification

High performance self-hosted photo and video management solution.

License: **AGPL-3.0** (see [LICENSE](../LICENSE)).

**How to read this spec.** This page holds the principles and a map. Each topic lives in its own file under [`spec/`](spec/), short enough to read on its own: read this page first, then only the fragments your task needs. Decisions live here; research notes and benchmarks do not.

---

## Principles

- **Separate services**: `codec` and `ai` are workers that pull jobs from `api` over an internal HTTP API. `ai` (machine learning) is planned; until then the pipeline is `api` + `codec`.
- **Single writer**: only the `api` binary writes the database: the service, plus its recovery subcommand ([accounts](spec/accounts.md#owner-and-setup)). Inside `api`, every write goes through one connection ([data model](spec/data-model.md#connections)). Workers are stateless.
- **No message broker**: the job queue is a table in the DB. Pipeline state has one source of truth, there is nothing to reconcile, and there is no Redis (see [pipeline](spec/pipeline.md)).
- **Versioned contracts**: the public API lives under `/api/v1` and the worker API under `/internal/v1`.
- **Immutable originals**: written on upload, deleted on purge, read-only the rest of the time.
- **Metadata lives apart**: every edit is stored in the database, never in the original files. XMP sidecars are generated only when exporting (planned), as a copy.
- **Complete uploads only**: only fully uploaded files are processed. Until resumable uploads exist (planned), an interrupted upload is discarded.
- **Storage behind keys**: no code outside the storage layer knows about filesystem paths (see [storage](spec/storage.md)).
- **SQLite first**: all SQL lives in one repository module in `api` (concrete code over sqlx, no traits). No SQL outside it. When Postgres arrives (planned), a trait or enum is extracted at that boundary; no abstraction is paid for today.
- **One configuration file**: `kura.toml` holds every tunable value (paths, the port, limits, worker tokens, worker concurrency, trash retention), and a change takes a restart. There is no settings screen and no settings table; everything else, thumbnail and preview settings included, is fixed by the release ([configuration](spec/configuration.md)).
- **Measured defaults**: tunables (limits, sizes, timeouts, concurrency) are measured on the reference hardware; the spec gives the measured value or says "set by measuring", never a value copied from another project.
- **Process once per content**: two assets with the same bytes share all derived data and job results (see [data model](spec/data-model.md#contents-and-assets)).
- **Separable nodes**: the public entry point (the proxy, plus the optional media cache) and the backend can run on the same machine or on different ones.
- **No external calls of its own**: no telemetry of any kind (usage analytics, crash reports, update checks). Kura calls out only to what `kura.toml` configures or the owner triggers (OIDC provider, model downloads).
- **Clients**: web and CLI.
- **Reference hardware**: a regular homelab (i7-1165G7, 16 GB, Iris Xe iGPU).

---

## Map

| Fragment | Read it for |
|---|---|
| [architecture](spec/architecture.md) | Services, who can read or write what, instance counts and concurrency, repository layout |
| [configuration](spec/configuration.md) | Every `kura.toml` key, the `[limits]` (per-user caps, session lifetime, job deadline) with defaults and ranges, and what is fixed on purpose |
| [pipeline](spec/pipeline.md) | The job queue in the DB: enqueue, claim, leases, retries, priority, worker API, why not Redis |
| [deployment](spec/deployment.md) | Profiles A (one machine), B (VPS + homelab over Tailscale, 1.0) and C (one machine over plain HTTP, LAN and Tailscale), proxy examples, SPA serving, backups, container images |
| [media](spec/media.md) | Serving originals, thumbnails and previews: URLs that never go stale, caching, content-hash `ETag`s, the order of checks, media headers, download names |
| [security](spec/security.md) | MVP security baseline: authentication by default and the public routes, cookies, CSRF, failed sign-ins, headers, password-hashing limits, pinned decoders, panic handling, log redaction, pinned build inputs, published ports, accepted risks; Profile B's Tailscale ACL (1.0) |
| [backend](spec/backend.md) | Backend technology choices (axum, sqlx, libvips, ffmpeg…) |
| [api](spec/api.md) | Public API conventions and error format, login, server info, account and tokens, notifications, OIDC, admin (users, jobs, integrity), albums, asset detail, original and ZIP download, bulk actions, timeline endpoints and filters, search, sharing and public link routes, the SSE route, first-run setup |
| [errors](spec/errors.md) | Every API error code with its status, when it is answered and where its rule lives; answers that carry no code |
| [frontend](spec/frontend.md) | Frontend technology choices, navigation and routes, preferences, session, browser support, i18n |
| [frontend-grid](spec/frontend-grid.md) | The photo grid shared by every grid screen (timeline layout, selection, touch, keyboard), upload, viewer |
| [frontend-screens](spec/frontend-screens.md) | Login, albums, sharing and shared links, search, library and trash, account, admin panel, first-run setup |
| [storage](spec/storage.md) | `Store` facade over the local disk, container mounts, S3 notes, `/data` layout, filename rules |
| [ingest](spec/ingest.md) | Upload request and flow, duplicates, processing placeholders, supported formats, upload gates and free-space reserve, metadata reader rules, resumable uploads (planned) |
| [sharing](spec/sharing.md) | Access rule, shared albums, public links (1.0) |
| [data-model](spec/data-model.md) | Contents vs assets, dates and time zones, libraries and ownership, search columns, storage use (1.0), archive and trash, albums, DB on local disk, connections, migrations |
| [accounts](spec/accounts.md) | Tokens and sessions, passwords and user names, failed sign-ins, roles, re-authentication, owner and first-run setup |
| [oidc](spec/oidc.md) | OIDC sign-in (1.0): identities bound to issuer + sub, providers in `kura.toml`, provider call bounds, the flow cookie, signing in, linking and unlinking |
| [events](spec/events.md) | SSE: the stream, per-event access checks, closing on revocation, limits, the event list, and how the web handles the connection |
| [notifications](spec/notifications.md) | In-app notifications (1.0): the bell, its API and SSE event, the sign-in lock alert, the events and states |
| [deletion](spec/deletion.md) | Trash, purge and derived-file deletion, deleting a user, the optional backup, what "permanently" means |
| [maintenance](spec/maintenance.md) | How deleted data leaves the DB without a pause (`secure_delete`, incremental auto-vacuum, the daily checkpoint), the daily DB copy and the integrity check (1.0) |
| [derived-images](spec/derived-images.md) | Thumbnail and preview sizes, formats and how they are generated |
| [cli](spec/cli.md) | `kura-cli` commands, upload and watch rules, credentials, distribution, output escaping |
| [roadmap](spec/roadmap.md) | Phases (alpha 0.1 to 0.6 with the MVP, beta 0.7 to 1.0, in the roadmap, not on the roadmap), each phase's exit tests and every feature's phase |
| [edge](spec/edge.md) | Planned media cache for the frontend node |
| [licensing](spec/licensing.md) | Allowed dependency licenses and how the build enforces them, third-party notices, the AGPL source link in the web |

---

## Glossary

- **HLS (HTTP Live Streaming):** the video is cut into segments of a few seconds at several qualities, listed in an `.m3u8` playlist. The player starts instantly, seeks anywhere and adapts quality to bandwidth. *On the fly* means segments are transcoded when requested instead of being stored.
- **Time buckets:** timeline grouping by month. The API first returns how many assets each month has, so the full scrollbar can be drawn and each month loaded when it scrolls into view.
- **ThumbHash:** a ~25-byte hash that decodes into a blurry version of the image, shown while the thumbnail loads.
