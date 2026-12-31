# Architecture

> Part of the [Kura spec](README.md). Related: [pipeline](pipeline.md), [deployment](deployment.md), [security](security.md).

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
    api -->|"rw (write results, serve, purge)"| der
    codec -.->|ro| lib
    ai -.->|ro| der
```

| Service | `library/` | `derived/` | DB | Worker API |
|---|---|---|---|---|
| `api` | **rw** (ingest and purge) | rw (writes the files workers send, serves, purges) | ✅ only one | serves it (Unix socket) |
| `codec` | ro | — (sends derived files in its results) | ❌ | client |
| `ai` (planned) | — | ro (reads previews) | ❌ | client |

## Instances and concurrency

| Service | Instances | Concurrency |
|---|---|---|
| `api` | **Exactly one**: SQLite allows a single writer, and the job queue lives in it | Async, many requests at once. One short transaction per accepted result ([pipeline](pipeline.md)) |
| `codec` | **One**. Several instances (even on other machines, claiming from the same `api`) are planned | `concurrency` in `kura.toml` (default: physical cores, 4 on the reference hardware). Images and videos share the same slots |
| `ai` (planned) | One | One job at a time. ONNX Runtime already spreads each inference over several cores; batching several images per inference comes before parallel jobs |

`codec` details:
- One pool for images and videos. Without transcoding, a video job is `ffprobe` (header only) plus one frame extracted by seeking through the file's index, then the same libvips work as a photo, so its cost does not grow with the video's length: on the [reference hardware](README.md), extracting the frame of a 30 s 4K60 HEVC phone video and that of a 10-minute one both take about 1.4 s.
- Separate video slots arrive with transcoding (planned), whose jobs take minutes and do grow with length.
- Before decoding, `codec` checks the dimensions against `max_image_pixels` (sent with the job) again, as a second barrier after the check at ingest (for a video, also the dimensions of every video stream ffprobe reports, the largest counting, before ffmpeg runs: ffmpeg may decode a stream whose handler is not `vide`, which the reader does not count), and decodes with the decoder of the detected format only ([security](security.md)).
- Each job runs in child processes: libvips in a `codec decode` subprocess of the same binary, with 1 thread (for HEIF and AVIF (1.0) libheif adds a few of its own, more on a CPU with more cores, which libvips cannot limit), and ffprobe and ffmpeg with `-threads 1`. N parallel jobs with N threads each would oversubscribe the CPU. A child has its own `TMPDIR` and process group (`setpgid`), and is always killed as a group (`SIGKILL` to the group), so no process it starts outlives the job. Each child starts with a raised `oom_score_adj` (+500, which needs no capability), so the kernel's OOM killer never picks `codec` itself, and with an address-space limit (`RLIMIT_AS`: 2 GiB for `codec decode`, whose largest original, a 200 MP progressive JPEG, takes 1.9, and from 1.0 2.5 GiB, since a 200 MP AVIF or a 10-bit 200 MP HEIC takes 2.0; a 10-bit AVIF coded in one piece near the pixel cap needs 3 and does not fit, and then only its own job fails; 512 MiB for `ffprobe`, which reads any header in 263 MiB at most; 3 GiB for `ffmpeg`, since an 8-bit 200 MP frame decoded and encoded again takes up to 2.4 GiB, and an 8K HEVC one 0.94), so a runaway decode fails with `ENOMEM` on its own before the container's memory limit is reached, with one memory arena (`MALLOC_ARENA_MAX=1`), so the address space a file takes does not grow with the cores of the machine, and with a file-size limit (`RLIMIT_FSIZE`: 0 for all three, since libvips writes no temporary file for the supported formats and `ffprobe` and `ffmpeg` write only to their pipes), so one decode cannot fill the shared `/tmp` and fail the other jobs. If that limit is still hit, the OOM killer takes the largest child, usually the culprit; an innocent job killed that way loses an attempt and runs again.
- It claims only as many jobs as it has free slots.
- A job is finished only when `api` accepts its result. If `codec` dies mid-job, the lease expires and the job is queued again.

- Only `api` exposes `/health` (for the proxy and Docker). It is unauthenticated and answers only `200` or `503`, with no version or details. Workers have none; their liveness is shown in the jobs panel ([pipeline](pipeline.md)).

## Configuration

Every `kura.toml` key and the `[limits]` are in [configuration](configuration.md).

## Repository layout

| Path | Kind | Responsibility |
|---|---|---|
| `backend/common` | lib | Domain types, the public API request and response types the CLI uses (so `api` and `cli` compile against the same structs; the others stay in `api`), signature-based format detection, metadata reader (EXIF, MP4/MOV atoms and, from 1.0, HEIF/AVIF boxes: capture date, display geometry and decoder dimensions at ingest in `api`, full metadata in `codec`), job and result types, worker API client, `Store` facade (local backend on `tokio::fs`), library key builder, config, errors, logging setup. No DB dependencies. What only a Unix server needs (sockets, disk space, signals) is behind its `server` feature, on by default and left out of the CLI's build |
| `backend/api` | bin | REST + OpenAPI, auth, ingest, repository module (all SQL), access control, job queue and worker API, orchestration, media serving, SSE, purge |
| `backend/codec` | bin | Metadata (`common` reader + ffprobe), thumbnails and previews (from a frame for videos), ThumbHash. No transcoding |
| `backend/ai` | bin | Planned: CLIP embeddings for semantic search and near-duplicates. Not in the skeleton: the crate is created when ML work starts. Until then nothing in the build, Compose or queue refers to it |
| `cli/` | bin | `kura-cli` (see [CLI](cli.md)). Depends only on `common` |
| `frontend/spa` | SPA | Vite + React + TanStack. Its build is copied into the `api` image |
| `deploy/backend` | — | The images, Compose, example configs and proxy examples ([deployment](deployment.md)) |
| `frontend/edge` | bin | Planned: Rust crate in the Cargo workspace (depends on `common`). Media cache for frontend nodes that opt in ([roadmap](roadmap.md)) |
