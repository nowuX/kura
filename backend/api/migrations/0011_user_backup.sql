-- Where the backup of a user being deleted goes (design/deletion.md#deleting-a-user),
-- exports/<user id>-<date>: set when the deletion is requested, so a restart
-- resumes into the same folder. Null without a backup.
ALTER TABLE users ADD COLUMN backup_key TEXT;
