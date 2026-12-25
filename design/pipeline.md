# Pipeline and job queue

> Part of the [Kura spec](README.md). Related: [architecture](architecture.md), [data-model](data-model.md), [security](security.md).

```mermaid
sequenceDiagram
    autonumber
    participant C as Client (web / CLI)
    participant A as api
    participant K as codec
    participant I as ai

    C->>A: POST /api/v1/assets (file stream)
    A->>A: staging/<uuid> + BLAKE3
    A->>A: format check, dedup, date, store in library/
    A->>A: insert asset + codec job (one transaction)
    K->>A: POST /internal/v1/jobs/claim (long-poll)
    A-->>K: job {content, key, lease}
    K->>K: metadata, thumbnails, ThumbHash (in memory)
    K->>A: POST /internal/v1/jobs/<id>/result (metadata + derived files)
    A->>A: write derived/, persist result, delete job
    A-->>C: SSE: asset ready
    opt machine learning (planned)
        I->>A: claim (long-poll)
        A-->>I: job {preview_key, lease}
        I->>A: result {CLIP embedding}
        A->>A: persist in sqlite-vec
    end
```

**The queue is a table, not a broker.** Pending work lives in a `jobs` table that only `api` writes; workers pull from `api` over HTTP.
- **Enqueue**: the job row is inserted in the same transaction that creates the asset (or persists the previous stage's result), so a job can never be lost or orphaned.
- **Stage state lives only in `jobs`**: one row per content and stage, unique on `(content_hash, stage)`. The row also records `user_id`, the user whose upload created or last queued it again (none for regenerations and `reprocess-all`), which claims take turns on; a content several users upload is still one row. Stages are `codec` (metadata, thumbnails and ThumbHash, all from one decode) and, once ML exists, `clip`. A `queued` or `leased` row means pending, a `failed` row holds the last error, and no row plus a stored result means done. `contents` only holds results, never a status, so there is no second state to drift.
- **Asset state** (`processing | ready | failed` in the API) follows from that: `ready` whenever a result is stored, even while a regeneration is pending or after it fails, so the current thumbnail keeps showing until the new one arrives and a failed regeneration only shows in the jobs panel; otherwise `processing` while the row is pending and `failed` once it has failed.

A job row's life (one row per content and stage):

```mermaid
stateDiagram-v2
    state "result stored, no row" as done
    [*] --> queued: inserted with the asset, or by a regeneration
    queued --> leased: claimed by a worker
    leased --> done: result accepted
    leased --> queued: released when codec shuts down, no attempt counted
    leased --> queued: failed or lease expired, with attempts left, after a growing delay
    leased --> failed: failed or lease expired, with no attempts left
    leased --> queued: regeneration, the old result gets 409
    failed --> queued: retry from the jobs panel, or a regeneration
    done --> queued: regeneration
```

- **Claim**: `POST /internal/v1/jobs/claim` with the worker id (host name plus a random suffix generated at start) and its number of free slots. The id is at most 128 characters of `[A-Za-z0-9._-]` and the slots at most 64 (`400` otherwise), and each worker id holds one claim at a time (another one while it waits answers `429`). The stages it may claim come from its token, never from the request. `api` answers with up to that many jobs, or holds the request (long-poll) until one is enqueued. Each job carries the job deadline and `max_image_pixels`, so both come from `api`'s `kura.toml`; the encoder settings are fixed by the release ([derived-images](derived-images.md)). A claim is one `UPDATE … RETURNING` ordered by priority, then taking turns between users, then age, so one user's backlog (or a batch of files that each run to the job deadline) holds at most their share of the slots; since only `api` writes the DB, claims never compete.
- **Priority**: comes from the credential, never from the client: uploads authenticated by a session (web) are interactive; uploads with an API key (CLI), imports and regenerations are bulk. Interactive jobs are claimed first, so a large import never blocks an upload from a phone, and the turns between users at each claim keep one user's thousands of files dropped in the web from holding up another user's phone.
- **Lease**: a claimed job carries a lease token and an expiry. The worker extends the lease while it works (long videos), and a sweep in `api` returns expired jobs to the queue. A lease lasts 60 s and the worker extends it every 20 s, so its length does not depend on the job's: it bounds how long a dead worker's jobs wait.
- **Job deadline**: each job has a maximum run time, `job_deadline` ([configuration](configuration.md#limits)), sent with the job; its default is six times the measured worst real case, with the release's derived image settings. A crafted file can keep ffmpeg or libvips busy without ever hitting the memory limit, and since the worker keeps extending the lease, it would hold a slot forever; four such files would stop processing for everyone. When the deadline passes, `codec` kills the job's child process with `SIGKILL` (a decoder stuck inside libheif or libaom never checks a cancel flag, which is why libvips runs in a child too, [architecture](architecture.md#instances-and-concurrency)), stops extending the lease and reports the job as failed, which counts an attempt; the job's `TMPDIR` goes with it ([deployment](deployment.md)).
- **Retries**: a failed or expired job is retried with growing delays: each failure and each expired lease counts an attempt, a job gets three, and the second waits one minute and the third four. A file that hits its child's memory limit fails on its own ([architecture](architecture.md#instances-and-concurrency)) and uses up its attempts while the other jobs go on. After the maximum attempts the row stays as `failed` with its error and the time of that last failure (`failed_at`, which orders the jobs panel's list); the jobs panel lists those rows, and retry puts the row back in the queue. A regeneration inserts the row only if none exists; an existing row is queued again instead, so the unique `(content_hash, stage)` constraint always holds. Queued again means as new: attempts and backoff reset, interactive priority kept if the row had it; a leased row loses its lease, so its result gets `409` and is discarded without counting an attempt.
- **Results**: `POST /internal/v1/jobs/<id>/result` (or `/fail`) with the lease token. `api` accepts it only if that lease is still active and the data disk's actual free space is above the free-space reserve (`min_free_space`, [ingest](ingest.md#upload-gates), without subtracting uploads in progress), validates the payload, and persists it in its own transaction; the worker gets its answer only after it commits, so a crash before the commit just means the job runs again. Results are not batched: with WAL and `synchronous = NORMAL` a commit does not wait for the disk ([data model](data-model.md#connections)), so batching would add latency and logic until a measurement asks for it. An expired lease gets `409` and the worker discards its result. Below the reserve a result gets `503` and the worker retries it later (the lease is checked first, so a result whose lease is lost still gets `409` and is discarded), so a backlog of derived files can never eat the space that keeps SQLite writing; `api` logs a warning and the owner sees it in the `low_disk_space` [notification](notifications.md#states) (1.0), which then says processing is paused.
  - Text read from the file for display (`contents.camera`, [data model](data-model.md#search-columns), and from 1.0 lens and exposure) gets control and bidirectional override characters replaced and is cut to 128 characters by `api` before it is stored, whatever `codec` sends.
  - A `/fail` error is free text built from ffmpeg or libvips output, which can echo bytes from the file (tags, stream names), so `api` cuts it to 1 KiB and replaces control and bidirectional override characters with `_`, as for file names ([storage](storage.md#layout)).
  - **The result carries the derived files themselves** (a multipart request: the JSON payload plus one part per file, ~320 KB for a photo with the release's derived image settings, capped by a body limit sized from the largest file those settings can produce). It must contain exactly the parts its stage produces, one thumbnail and one preview for `codec`, each within its own size cap (2 MiB and 8 MiB; the largest measured, of pure noise, are 1.3 and 6.1 MiB); a missing, repeated or extra part rejects the result.
  - **`codec` has no write access to the disk**: `api` passes each part to `Store::put_derived`, which writes it to `staging/`, computes its BLAKE3 and links it under the key `api` builds itself (`derived/<kind>/<h[0..2]>/<h>.<ext>`). The extension must belong to a known encoder (`webp`, `avif`), and the served `Content-Type` comes from that same list. So even a compromised `codec` can never place a file, or a symlink to the DB or to `kura.toml`, where `api` would serve it, nor touch another user's derived files.
- **Idempotent work**: derived files are named after their own hash, so a job processed twice produces the same key; `Store::put_derived` treats an existing key as success ([storage](storage.md)). `api` writes them only when it accepts the result, so a rejected result (expired lease, purged content) leaves nothing behind.
- **Background loop**: lease sweep, daily purge, batched purges, user deletion, the daily DB pass ([maintenance](maintenance.md)) and, from 1.0, the integrity check and the `low_disk_space` check run in `api`'s background loop. Each pass runs in its own task, so a `panic` is logged and the next pass runs normally; the loop never stops silently while `api` keeps serving requests.
- **If `api` is down**, workers retry claims and pending results with backoff. Nothing is lost: an unaccepted result's job simply runs again.
- **Shutdown**: on `SIGTERM` (`docker compose stop`, `up -d`, an upgrade) `codec` stops claiming, kills its jobs' child processes and releases each job with `POST /internal/v1/jobs/<id>/release` and its lease token: the row goes back to `queued` at once, with no attempt counted and no backoff, so an upgrade during a large import costs nothing. On `SIGTERM` `api` closes its public port, ends SSE streams and open claims, stops starting background passes, lets short requests finish and keeps accepting releases on the worker socket for a few seconds; uploads and ZIP downloads in progress are cut, as on any dropped connection. Compose stops `codec` before `api` (`depends_on`), all within Docker's grace period (10 s); if `api` is already gone, the leases simply expire.
- **Liveness**: a worker is alive while it holds an open claim or a leased job, so there is no heartbeat and no list of workers to keep. The jobs panel shows each worker id that has either, with the free slots of its open claim and its leased jobs. At most 64 claims are open at once and another answers `429`, so a compromised `codec` cannot hold requests without bound. Workers run no HTTP server and expose no `/health`: a crash ends the process and Docker restarts it (`restart: unless-stopped`), its jobs come back when their leases expire, and a worker that stops claiming drops off the panel; a stuck job stands out by its running time until the job deadline ends it.
- **Config**: `api` serves the worker API on a Unix socket (`[workers] socket`), never on a port, with one token per worker kind (`[workers.codec] token_file`, and `[workers.ai]` once ML exists), each bound to its stages, so a compromised `codec` cannot claim `clip` jobs or submit embeddings. Each worker's `kura.toml` has the socket path (`api_socket`) and its kind's token. `api` refuses to start if a worker token is shorter than 32 random bytes (64 hex characters; the docs generate it with `openssl rand -hex 32`) and compares tokens in constant time. Job and result types live in `common`.
- Workers only need the worker API and read-only storage (`codec` reads `library/`, `ai` will read previews in `derived/`); none of them writes to the disk, so they can move to another machine once the worker API also listens on TCP (several `codec` instances, [planned](roadmap.md#in-the-roadmap)). A CLIP embedding is about 2 KB.
- **Why not Redis**: with Redis, pipeline state would live in two places (queue and DB) and need reconciliation, Redis's AOF can lose about a second of writes on a crash, and it is one more service with a password and a volume. More importantly, `codec` parses untrusted uploads, so it is the service most exposed to an exploit: with Redis credentials it could write results for any asset, while the worker API only accepts results for jobs leased to that worker. That limits what it can write, not what it can read: a compromised `codec` still reads every original through its `library/` mount and could return one encoded as a derived file of its own job ([accepted risks](security.md)). Queues in the database are a proven pattern (Rails 8 ships Solid Queue by default, running ~20 M jobs/day at 37signals), and Kura's case is simpler because a single process claims jobs. Redis would only be reconsidered with several `api` instances, which needs Postgres first.

## Reprocessing everything

"Reprocess everything" (`POST /api/v1/admin/jobs/reprocess-all`, [API](api.md#admin)) queues the `codec` stage again for every content that has an asset not being purged; contents whose every asset is being purged are left to the purge. It is one statement in one write transaction: a content without a row gets one at bulk priority and with no user, and an existing row is queued again as new, following the re-queue rules above (it keeps its priority and user; a leased row loses its lease). It adds rows, so below the [free-space reserve](ingest.md#upload-gates) it answers `507 server.storage_full`. With 100,000 contents it may hold the writer for at most 2 s, measured on the reference hardware; it is split into batches only if it takes longer. The asset stays `ready` while its content is processed again, and each accepted result switches the content to its new derived files, whose old ones go through the reference check of [derived-file deletion](deletion.md#trash-and-purge).
