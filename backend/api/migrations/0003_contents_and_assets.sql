-- Contents and assets (design/data-model.md). Times are Unix milliseconds
-- unless they are local date-times.

-- What depends only on the bytes, shared by every asset with those bytes. No
-- pipeline status: that lives in jobs.
CREATE TABLE contents (
    -- BLAKE3 of the original.
    hash BLOB PRIMARY KEY NOT NULL CHECK (length(hash) = 32),
    -- The format detected at ingest from the file's signature.
    format TEXT NOT NULL,
    -- The codec result, all NULL until one is stored (camera may stay NULL).
    thumb_key TEXT,
    preview_key TEXT,
    thumbhash BLOB,
    camera TEXT,
    CHECK ((thumb_key IS NULL) = (preview_key IS NULL)),
    CHECK ((thumb_key IS NULL) = (thumbhash IS NULL))
) STRICT;

-- What belongs to a user.
CREATE TABLE assets (
    id BLOB PRIMARY KEY NOT NULL,
    user_id BLOB NOT NULL REFERENCES users (id),
    content_hash BLOB NOT NULL REFERENCES contents (hash),
    -- Where the original is: library/…
    key TEXT NOT NULL UNIQUE,
    -- The name shown and used for downloads.
    file_name TEXT NOT NULL,
    -- The file name normalized for search; rewritten whenever the name is.
    search_text TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size > 0),
    -- Display size in pixels, after the EXIF orientation.
    width INTEGER NOT NULL CHECK (width > 0),
    height INTEGER NOT NULL CHECK (height > 0),
    -- The id's own millisecond, so ordering by id is upload order.
    uploaded_at INTEGER NOT NULL,
    -- Capture date: local 'YYYY-MM-DDTHH:MM:SS.sss', which sorts and groups as
    -- text, and the UTC offset in seconds when known. The effective one, then
    -- the one resolved at ingest.
    captured_at TEXT NOT NULL CHECK (length(captured_at) = 23),
    capture_offset INTEGER,
    captured_at_file TEXT NOT NULL CHECK (length(captured_at_file) = 23),
    capture_offset_file INTEGER
) STRICT;

-- One asset per user and content: a second upload of the same bytes is a duplicate.
CREATE UNIQUE INDEX assets_one_per_content ON assets (user_id, content_hash);
