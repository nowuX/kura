-- Albums (design/data-model.md#albums): each belongs to a user and holds only
-- that user's own assets. Ids are UUIDv7; times are Unix milliseconds.

CREATE TABLE albums (
    id BLOB PRIMARY KEY NOT NULL,
    user_id BLOB NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- The name as entered: NFC, trimmed.
    name TEXT NOT NULL,
    -- The name folded for comparison (NFC, Unicode case folding).
    name_key TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    -- The last change: set on creation, moved when assets are added or
    -- removed or the name changes; the album list is ordered by it.
    changed_at INTEGER NOT NULL
) STRICT;

-- Names are unique per owner, ignoring case.
CREATE UNIQUE INDEX albums_one_name_per_owner ON albums (user_id, name_key);

-- Which assets each album holds. Adding an asset never copies its file.
CREATE TABLE album_entries (
    album_id BLOB NOT NULL REFERENCES albums (id) ON DELETE CASCADE,
    asset_id BLOB NOT NULL REFERENCES assets (id) ON DELETE CASCADE,
    added_at INTEGER NOT NULL,
    PRIMARY KEY (album_id, asset_id)
) STRICT, WITHOUT ROWID;

-- The albums of an asset, for the cascade when its row is deleted and for the
-- trigger below.
CREATE INDEX album_entries_by_asset ON album_entries (asset_id);

-- An asset leaves every album in the transaction that marks it for purge, so
-- its entries stop counting toward the entries cap at once, whichever purge
-- marks it (design/data-model.md#albums).
CREATE TRIGGER album_entries_leave_on_purge
AFTER UPDATE OF purging ON assets
WHEN NEW.purging = 1 AND OLD.purging = 0
BEGIN
    DELETE FROM album_entries WHERE asset_id = NEW.id;
END;
