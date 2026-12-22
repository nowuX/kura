-- When each user last used their account, for the admin panel (design/api.md#admin).
-- It outlives their tokens, which disabling a user deletes. Unix milliseconds;
-- null before the first sign-in.
ALTER TABLE users ADD COLUMN last_used_at INTEGER;

UPDATE users
SET last_used_at = (SELECT MAX(tokens.last_used_at) FROM tokens WHERE tokens.user_id = users.id);
