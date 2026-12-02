-- A video's duration in whole milliseconds, read at ingest; NULL for photos and
-- when unknown (design/data-model.md).
ALTER TABLE assets ADD COLUMN duration INTEGER CHECK (duration > 0);
