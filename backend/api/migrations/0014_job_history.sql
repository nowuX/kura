-- What ended in each hour, for the jobs panel's chart (design/pipeline.md).
-- Totals only, of no user or file. Finished jobs left no row, so it starts empty.
CREATE TABLE job_history (
    -- The start of the UTC hour, Unix milliseconds.
    hour INTEGER PRIMARY KEY NOT NULL CHECK (hour % 3600000 = 0),
    -- Accepted results, reprocessing included.
    photos INTEGER NOT NULL CHECK (photos >= 0),
    videos INTEGER NOT NULL CHECK (videos >= 0),
    -- Jobs left with no attempts.
    failed INTEGER NOT NULL CHECK (failed >= 0)
) STRICT;
