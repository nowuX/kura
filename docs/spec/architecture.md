# Architecture

> Part of the [Kura spec](../spec.md). Related: [pipeline](pipeline.md), [deployment](deployment.md), [security](security.md).

## Components

```mermaid
flowchart LR
    browser["Browser"]
    cli["kura-cli"]

    subgraph FE["Frontend node"]
        proxy["Reverse proxy<br/>(TLS)"]
    end

    subgraph BE["Backend node"]
        api["api<br/>(axum, also serves the SPA)"]
        codec["codec<br/>(worker)"]
        ai["ai<br/>(worker, planned)"]
        db[("SQLite<br/>(+ sqlite-vec, planned)")]
        lib[("library/<br/>originals")]
        der[("derived/<br/>thumbnails, previews")]
    end

    browser -->|HTTPS| proxy
    cli -->|HTTPS| proxy
    proxy -->|HTTP| api

    api <-->|single writer| db
    codec -->|"claim jobs, post results<br/>(internal HTTP)"| api
    ai -->|"claim jobs, post results<br/>(internal HTTP)"| api

    api -->|rw| lib
    api -->|"rw (serve and purge)"| der
    codec -.->|ro| lib
    codec -->|rw| der
    ai -.->|ro| der
```

| Service | `library/` | `derived/` | DB | Worker API |
|---|---|---|---|---|
| `api` | **rw** (ingest and purge) | rw (serve and purge) | ✅ only one | serves it (internal port) |
| `codec` | ro | rw | ❌ | client |
| `ai` (planned) | — | ro (reads previews) | ❌ | client |

## Instances and concurrency

| Service | Instances | Concurrency |
|---|---|---|
| `api` | **Exactly one**: SQLite allows a single writer, and the job queue lives in it | Async, many requests at once. Writes results in batches, one transaction per batch |
| `codec` | **One**. Several instances (even on other machines, claiming from the same `api`) are planned | `concurrency` in `kura.toml` (default: physical cores, 4 on the reference hardware). Images and videos share the same slots |
| `ai` (planned) | One | One job at a time. ONNX Runtime already spreads each inference over several cores; batching several images per inference comes before parallel jobs |

`codec` details:
- One pool for images and videos. Without transcoding, a video job is `ffprobe` (header only) plus one frame extracted by seeking through the file's index, then the same libvips work as a photo, so its cost does not grow with the video's length. To be confirmed by measuring 4K HEVC phone videos on the reference hardware when implementing.
- Separate video slots arrive with transcoding (planned), whose jobs take minutes and do grow with length.
- Each job runs libvips with 1 thread and ffmpeg with `-threads 1`. N parallel jobs with N threads each would oversubscribe the CPU.
- It claims only as many jobs as it has free slots.
- A job is finished only when `api` accepts its result. If `codec` dies mid-job, the lease expires and the job is queued again.

- Only `api` exposes `/health` (for the proxy and Docker). Workers have none; their liveness is shown in the jobs panel ([pipeline](pipeline.md)).

## Configuration (`kura.toml`)

Infrastructure only; application settings live in the DB and the admin panel. Each binary reads its own file:

| Binary | Keys |
|---|---|
| `api` | `public_url`, `listen` (public HTTP address), `trusted_proxies`, `data_dir`, `max_upload_size`, `[workers] listen` and `token_file`, `[bootstrap_admin] user` and `password` / `password_file` |
| `codec` | `api_url` (worker API), `token_file`, `data_dir`, `concurrency` |
| `edge` (planned) | `[edge] api`, `dir`, `max_size` ([edge](edge.md)) |

Defaults and limits not fixed here are set when implementing, from measurements.

## Repository layout

| Path | Kind | Responsibility |
|---|---|---|
| `backend/common` | lib | Domain types, public API request and response types (so `api` and `cli` compile against the same structs), signature-based format detection, metadata reader (EXIF and MP4/MOV dates, shared by `api` and `codec`), job and result types, worker API client, `Store` facade (local backend on `tokio::fs`), library key builder, config, errors, logging setup. No DB dependencies |
| `backend/api` | bin | REST + OpenAPI, auth, ingest, repository module (all SQL), access control, job queue and worker API, orchestration, media serving, SSE, purge |
| `backend/codec` | bin | Metadata (`common` reader + ffprobe), thumbnails and previews (from a frame for videos), ThumbHash. No transcoding |
| `backend/ai` | bin | Planned: CLIP embeddings for semantic search and near-duplicates. Not in the skeleton: the crate is created when ML work starts. Until then nothing in the build, Compose or queue refers to it |
| `cli/` | bin | `kura-cli` (see [CLI](cli.md)). Depends only on `common` |
| `frontend/spa` | SPA | Vite + React + TanStack. Its build is copied into the `api` image |
| `frontend/edge` | bin | Planned: Rust crate in the Cargo workspace (depends on `common`). Media cache for frontend nodes that opt in ([roadmap](roadmap.md)) |
