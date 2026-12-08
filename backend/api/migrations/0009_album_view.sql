-- The album view (design/api.md#timeline): an album's assets by capture date,
-- archived or not. A page reads the owner's assets of its month backwards
-- through this index and looks each one up in album_entries by asset and
-- album, so it reads at most its month whatever the album's size. The
-- timeline and archive pages name their own indexes, which this one matches too.
CREATE INDEX assets_not_trashed ON assets (user_id, captured_at, id, trashed_at, purging)
    WHERE trashed_at IS NULL AND purging = 0;
