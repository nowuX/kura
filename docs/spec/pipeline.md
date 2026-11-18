# Pipeline and job queue

> Part of the [Kura spec](../spec.md). Related: [architecture](architecture.md), [data-model](data-model.md), [security](security.md).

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
    K->>K: metadata, thumbnails, ThumbHash into derived/
    K->>A: POST /internal/v1/jobs/<id>/result
    A->>A: persist result, delete job
    opt machine learning (planned)
        I->>A: claim (long-poll)
        A-->>I: job {preview_key, lease}
        I->>A: result {CLIP embedding}
        A->>A: persist in sqlite-vec
    end
    A-->>C: SSE: asset ready
```

**The queue is a table, not a broker.** Pending work lives in a `jobs` table that only `api` writes; workers pull from `api` over HTTP.
- **Enqueue**: the job row is inserted in the same transaction that creates the asset (or persists the previous stage's result), so a job can never be lost or orphaned.
- **Stage state lives only in `jobs`**: one row per content and stage, unique on `(content_hash, stage)`. Stages are `codec` (metadata, thumbnails and ThumbHash, all from one decode) and, once ML exists, `clip`. A `queued` or `leased` row means pending, a `failed` row holds the last error, and no row plus a stored result means done. `contents` only holds results, never a status, so there is no second state to drift.
- **Asset state** (`processing | ready | failed` in the API) follows from that: `ready` whenever a result is stored, even while a regeneration is pending or after it fails, so the current thumbnail keeps showing until the new one arrives and a failed regeneration only shows in the jobs panel; otherwise `processing` while the row is pending and `failed` once it has failed.
- **Claim**: `POST /internal/v1/jobs/claim` with the worker id (host name plus a random suffix generated at start), the stages it handles and its number of free slots. `api` answers with up to that many jobs, or holds the request (long-poll) until one is enqueued. A claim is one `UPDATE … RETURNING` ordered by priority then age; since only `api` writes the DB, claims never compete.
- **Priority**: comes from the credential, never from the client: uploads authenticated by a session (web) are interactive; uploads with an API key (CLI), imports and regenerations are bulk. Interactive jobs are claimed first, so a large import never blocks an upload from a phone.
- **Lease**: a claimed job carries a lease token and an expiry. The worker extends the lease while it works (long videos), and a sweep in `api` returns expired jobs to the queue. The lease length is set when implementing, from measured job times.
- **Retries**: a failed or expired job is retried with growing delays. After the maximum attempts the row stays as `failed` with its error; the jobs panel lists those rows, and retry puts the row back in the queue. A regeneration inserts the row only if none exists; an existing pending or failed row is queued again instead, so the unique `(content_hash, stage)` constraint always holds.
- **Results**: `POST /internal/v1/jobs/<id>/result` (or `/fail`) with the lease token. `api` accepts it only if that lease is still active, validates the payload, and persists it in a batch; the worker gets its answer only after that batch's transaction commits, so a crash before the commit just means the job runs again. An expired lease gets `409` and the worker discards its result.
- **Idempotent work**: derived files are named after their own hash, so processing a job twice writes the same key; `Store::put_derived` treats an existing key as success ([storage](storage.md)).
- **If `api` is down**, workers retry claims and pending results with backoff. Nothing is lost: an unaccepted result's job simply runs again.
- **Liveness**: `api` knows each worker from its claim and lease calls and shows the last contact in the jobs panel, so there is no separate heartbeat. Workers run no HTTP server and expose no `/health`: a crash ends the process and Docker restarts it (`restart: unless-stopped`), its jobs come back when their leases expire, and a hung worker shows up in the panel as out of contact.
- **Config**: `api` binds the worker API on its own internal address (`[workers] listen`) with a shared token (`token_file`). Each worker's `kura.toml` has the internal `api_url` and the same token. Job and result types live in `common`.
- Workers only need the worker API and storage access, so they can move to another machine. A CLIP embedding is about 2 KB.
- **Why not Redis**: with Redis, pipeline state would live in two places (queue and DB) and need reconciliation, Redis's AOF can lose about a second of writes on a crash, and it is one more service with a password and a volume. More importantly, `codec` parses untrusted uploads, so it is the service most exposed to an exploit: with Redis credentials it could write results for any asset, while the worker API only accepts results for jobs leased to that worker. Queues in the database are a proven pattern (Rails 8 ships Solid Queue by default, running ~20 M jobs/day at 37signals), and Kura's case is simpler because a single process claims jobs. Redis would only be reconsidered with several `api` instances, which needs Postgres first.
