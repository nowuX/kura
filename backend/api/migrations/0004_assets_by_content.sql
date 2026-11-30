-- A job's original is found by its content (design/pipeline.md).
CREATE INDEX assets_by_content ON assets (content_hash);
