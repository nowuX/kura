-- The job queue (design/pipeline.md), the only pipeline state: one row per
-- content and stage. A queued or leased row is pending, a failed row holds the
-- last error, and no row (with a stored result) means done. Times are Unix
-- milliseconds.
--
-- content_hash has no foreign key: purging a content deletes its rows in the
-- same transaction.

CREATE TABLE jobs (
    id BLOB PRIMARY KEY NOT NULL,
    -- BLAKE3 of the content's bytes.
    content_hash BLOB NOT NULL CHECK (length(content_hash) = 32),
    stage TEXT NOT NULL CHECK (stage IN ('codec')),
    -- The user whose upload created or last queued it again; claims take turns
    -- between users. NULL for regenerations.
    user_id BLOB REFERENCES users (id) ON DELETE SET NULL,
    priority TEXT NOT NULL CHECK (priority IN ('interactive', 'bulk')),
    state TEXT NOT NULL CHECK (state IN ('queued', 'leased', 'failed')),
    -- Failed or expired attempts since it was last queued as new.
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    -- Its age for claims: when it was queued as new.
    queued_at INTEGER NOT NULL,
    -- A queued row is not claimed before this time (the retry delay).
    run_after INTEGER NOT NULL,
    -- The lease of a leased row: the claiming worker, the BLAKE3 of the
    -- claim's lease token, when it was claimed and when the lease ends.
    worker_id TEXT,
    lease_hash BLOB CHECK (lease_hash IS NULL OR length(lease_hash) = 32),
    leased_at INTEGER,
    lease_expires_at INTEGER,
    -- The last failure.
    error TEXT,
    UNIQUE (content_hash, stage),
    CHECK ((state = 'leased') = (worker_id IS NOT NULL)),
    CHECK ((state = 'leased') = (lease_hash IS NOT NULL)),
    CHECK ((state = 'leased') = (leased_at IS NOT NULL)),
    CHECK ((state = 'leased') = (lease_expires_at IS NOT NULL)),
    CHECK (state <> 'failed' OR error IS NOT NULL)
) STRICT;

-- Claims: the queued rows of a stage that are due.
CREATE INDEX jobs_claimable ON jobs (stage, run_after) WHERE state = 'queued';
-- The lease sweep and the per-user count of leased rows.
CREATE INDEX jobs_leased ON jobs (lease_expires_at, user_id) WHERE state = 'leased';
