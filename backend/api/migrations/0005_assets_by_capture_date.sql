-- A user's assets in timeline order, read backwards (design/api.md).
CREATE INDEX assets_by_capture_date ON assets (user_id, captured_at, id);
