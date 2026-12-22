-- When a failed job failed for the last time, Unix milliseconds; it orders the
-- jobs panel's list (design/pipeline.md).
ALTER TABLE jobs ADD COLUMN failed_at INTEGER CHECK (failed_at IS NULL OR state = 'failed');

-- The rows that failed before did not store it: the closest time they have is
-- when their last attempt was due.
UPDATE jobs SET failed_at = run_after WHERE state = 'failed';

-- The jobs panel: the jobs that failed last.
CREATE INDEX jobs_failed ON jobs (failed_at, id) WHERE state = 'failed';
