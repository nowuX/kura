-- Users and their credentials (design/accounts.md). Ids are UUIDv7 as 16-byte
-- blobs; times are Unix milliseconds.

CREATE TABLE users (
    id BLOB PRIMARY KEY NOT NULL,
    -- The name as entered: NFC, trimmed.
    name TEXT NOT NULL,
    -- The name folded for comparison (NFC, Unicode case folding): unique.
    name_key TEXT NOT NULL UNIQUE,
    -- argon2id PHC string, carrying its own parameters.
    password_hash TEXT NOT NULL,
    is_owner INTEGER NOT NULL DEFAULT 0 CHECK (is_owner IN (0, 1)),
    state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'disabled', 'deleting')),
    created_at INTEGER NOT NULL
) STRICT;

-- There is at most one owner.
CREATE UNIQUE INDEX users_one_owner ON users (is_owner) WHERE is_owner = 1;

-- Sessions and API keys: a random secret stored only as its BLAKE3 hash.
CREATE TABLE tokens (
    id BLOB PRIMARY KEY NOT NULL,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('session', 'api_key')),
    secret_hash BLOB NOT NULL UNIQUE,
    -- Device or key label.
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    -- Sessions expire; API keys (NULL) live until revoked.
    expires_at INTEGER,
    CHECK ((kind = 'session') = (expires_at IS NOT NULL))
) STRICT;

CREATE INDEX tokens_by_user ON tokens (user_id, kind, last_used_at);
