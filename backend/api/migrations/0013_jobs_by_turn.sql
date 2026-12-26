-- Claims (design/pipeline.md): each user's queued jobs in the order they are
-- claimed, ties by rowid, so a claim reads the first ones of each user whatever
-- the length of the queue. DESC puts 'interactive' before 'bulk'.
CREATE INDEX jobs_by_turn ON jobs (stage, user_id, priority DESC, queued_at)
    WHERE state = 'queued';
