-- Favorite, archive and trash (design/data-model.md#archive-and-trash), and
-- purges in batches (design/deletion.md#trash-and-purge).

ALTER TABLE assets ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0 CHECK (favorite IN (0, 1));
ALTER TABLE assets ADD COLUMN archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1));
-- When it was moved to the trash, Unix milliseconds; NULL when it is not there.
ALTER TABLE assets ADD COLUMN trashed_at INTEGER;
-- Marked for purge: to every read and write it no longer exists, while the
-- background loop deletes its original and then its row.
ALTER TABLE assets ADD COLUMN purging INTEGER NOT NULL DEFAULT 0 CHECK (purging IN (0, 1));

-- One asset per user and content, among those not marked for purge, so a file
-- uploaded again right after emptying the trash is a new asset.
DROP INDEX assets_one_per_content;
CREATE UNIQUE INDEX assets_one_per_content ON assets (user_id, content_hash) WHERE purging = 0;

-- Each grid view in its order, read backwards, ties by id (design/api.md#timeline).
-- The columns of each predicate come last too, so the month counts are read
-- from the index alone.
DROP INDEX assets_by_capture_date;
CREATE INDEX assets_recent ON assets (user_id, uploaded_at, id, archived, trashed_at, purging)
    WHERE archived = 0 AND trashed_at IS NULL AND purging = 0;
CREATE INDEX assets_timeline ON assets (user_id, captured_at, id, archived, trashed_at, purging)
    WHERE archived = 0 AND trashed_at IS NULL AND purging = 0;
CREATE INDEX assets_favorites
    ON assets (user_id, captured_at, id, favorite, archived, trashed_at, purging)
    WHERE favorite = 1 AND archived = 0 AND trashed_at IS NULL AND purging = 0;
CREATE INDEX assets_archive ON assets (user_id, captured_at, id, archived, trashed_at, purging)
    WHERE archived = 1 AND trashed_at IS NULL AND purging = 0;
CREATE INDEX assets_trash ON assets (user_id, trashed_at, id, purging)
    WHERE trashed_at IS NOT NULL AND purging = 0;

-- The daily purge: trashed assets past the retention.
CREATE INDEX assets_by_trashed_at ON assets (trashed_at)
    WHERE trashed_at IS NOT NULL AND purging = 0;
-- The batches of a purge: the assets marked for it.
CREATE INDEX assets_purging ON assets (id) WHERE purging = 1;

-- A derived file is deleted only when no content references its key
-- (design/deletion.md#trash-and-purge).
CREATE INDEX contents_by_thumb_key ON contents (thumb_key) WHERE thumb_key IS NOT NULL;
CREATE INDEX contents_by_preview_key ON contents (preview_key) WHERE preview_key IS NOT NULL;
