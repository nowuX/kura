# Backend technologies

> Part of the [Kura spec](README.md). Related: [architecture](architecture.md), [storage](storage.md), [pipeline](pipeline.md).

| Area | Technology | Notes |
|---|---|---|
| Language | Rust | Cargo workspace |
| HTTP | axum + tower-http | `ServeFile` for Range, body limits. Media `ETag`s are set by `api` itself, not by tower-http ([media](media.md)) |
| OpenAPI | utoipa | Source of the TS client |
| DB | sqlx on SQLite (WAL), no ORM | Hand-written SQL checked at compile time (`query!`, offline data from `cargo sqlx prepare` committed). Migrations as `.sql` files run by `sqlx::migrate!`. Dynamic queries (filters) with `QueryBuilder`. One writer connection and a read-only pool ([data model](data-model.md#connections)). All SQL lives in the repository module; the Postgres adapter later brings its own SQL and migrations at that boundary |
| Vectors (planned) | sqlite-vec | Queried only from the repository module, like all SQL |
| Queue | `jobs` table in the DB | Pulled by workers over the internal worker API, with leases, retries and priority ([pipeline](pipeline.md)). No Redis |
| UI events | SSE from `api` | Invalidation hints for the web ([events](events.md)) |
| Auth | One `tokens` table (sessions and API keys) + argon2id for passwords | Tokens stored as BLAKE3 hashes ([accounts](accounts.md)) |
| IDs | UUIDv7 | Time-ordered |
| Hash | BLAKE3 | Computed while the upload streams in |
| Metadata | Pure-Rust metadata reader in `common`: an EXIF crate (picked when coding) plus MP4/MOV atom parsing and, from 1.0, HEIF/AVIF box parsing | One reader for `api` (capture date, display geometry and decoder dimensions for the pixel cap, [ingest](ingest.md#upload-flow)) and `codec` (everything else). No exiftool, no Perl. Revisit exiftool when RAW formats arrive |
| Images | libvips (+ libheif, encoding AVIF with aom and, from 1.0, decoding AVIF with dav1d and HEIC with libde265) | Thumbnails and previews, see [derived images](derived-images.md) |
| Video | ffprobe + ffmpeg | Metadata and a frame for the thumbnail |
| ML (planned) | ort (ONNX Runtime) + OpenVINO EP | Multilingual CLIP model |
| Observability | tracing | Structured logs to stdout (read with `docker logs`). OpenTelemetry and Prometheus metrics are planned |
| Reverse proxy | Any (examples for Caddy, Traefik v3 and nginx) | TLS and hostnames live outside Kura ([deployment](deployment.md)) |
| Static files | `api` (tower-http `ServeDir`) | Serves the SPA build; no separate web server |
