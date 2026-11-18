# Data model

> Part of the [Kura spec](../spec.md). Related: [storage](storage.md), [ingest](ingest.md), [security](security.md).

- **IDs**: UUIDv7.
- **Content vs. asset**:
  - `contents` (keyed by BLAKE3 hash) holds what depends only on the bytes: extracted metadata, CLIP embedding (planned), keys of its current derived files. No pipeline status: that lives in `jobs` ([pipeline](pipeline.md)).
  - `assets` holds what belongs to a user: library, key of the original, capture date, upload time, display width and height (read at ingest), video duration, favorite and archive flags, `trashed_at` (null when not trashed) and any edit. Many assets can point to one content.
  - User edits never touch `contents`. Per-asset derived files (for example after a non-destructive rotation) are planned.
- **Tokens**: sessions and API keys are the same thing, a random secret that identifies a user, so they share one `tokens` table: `user_id`, `kind` (`session | api_key`), `secret_hash`, `name` (device or key label), `created_at`, `last_used_at`, `expires_at` (null = never) and, from v1, `scopes`.
  - `api` reads the token from the session cookie **or** the `Authorization: Bearer` header, hashes it and looks it up: one authentication path for everything.
  - Secrets are 256-bit random values and only their BLAKE3 hash is stored, so a stolen DB yields no usable token (argon2id is for passwords, which have little entropy).
  - Sessions expire after 30 days without use, and every use restarts the count: someone who uses the app regularly never logs in again, while a forgotten device closes on its own. There is no "remember me" option. API keys live until revoked.
  - The CSRF `Origin` check applies by transport, not by kind: every request authenticated by cookie is checked, bearer requests are not (browsers never add that header on their own).
  - One "devices and keys" screen lists and revokes both. Changing the password ends every other session; disabling a user deletes all their tokens. OIDC logins and the future Android app create the same tokens.
- **Passwords**: 15 to 128 characters, with no composition rules (NIST SP 800-63B rev. 4: 15 is the minimum when the password is the only factor, and composition rules push people toward predictable passwords). The maximum keeps argon2id's cost bounded. The same rule applies when a user changes their password, when an admin creates a user or resets a password (`user.password_too_short`, `user.password_too_long`), and to the bootstrap admin's password in `kura.toml`.
- **No open registration**: only an admin creates users, from the web or with `kura-cli admin users`.
- **User names**: 1 to 64 characters, unique ignoring case (`user.name_taken`), no leading or trailing spaces. No character restrictions: the storage label already makes the name portable as a folder name ([storage](storage.md#layout)).
- **Roles**: a user is `user` or `admin`. Admins manage users, reset passwords (there is no email) and see the jobs panel; any admin can promote or demote others. Admins do not see other users' photos: the role grants no access to other libraries. An admin cannot disable, delete or demote themselves, so nobody locks themselves out by accident; another admin can.
- **Bootstrap admin**: `kura.toml` has a `[bootstrap_admin]` section with a user name and a password (or `password_file`, for Docker secrets).
  - On every start `api` makes sure that account exists. The file is the source of truth for its password: if it differs from the stored one, it is updated. Editing the file and restarting is the recovery path, so this password cannot be changed from the UI. If it breaks the password rule, `api` refuses to start and says why.
  - Otherwise it is a normal admin with its own library. It cannot be deleted, demoted or disabled, and its password cannot be reset by another admin: it is the instance's recovery path, and a reset would be overwritten from `kura.toml` on the next start.
- **Deleting a user** removes everything of theirs permanently: assets, originals in `library/`, albums and tokens. Nothing is transferred to another user.
  - Contents other users also have stay; only contents left without any asset are deleted, with the usual purge rule ([ingest](ingest.md)). Their assets disappear from other users' albums, as in any purge.
  - It runs in the background: the user is disabled at once (tokens deleted) and `api` purges in batches; the user's state is `deleting` until it ends (the states are `active | disabled | deleting`). Every action on a `deleting` user is refused (`user.deleting`); when the purge ends the user row is gone.
  - An upload already in progress when the user is deleted may still commit. The purge repeats until the library is empty, so that asset is purged too (and included in the backup, if one is being written).
  - **Optional backup** (on by default in the web): before purging, `api` writes `/data/exports/<storage label>-<date>/` (with a `_<n>` suffix if that folder already exists, for example a second user with the same label deleted the same day) with the contents below. The path is known in advance, so the delete request returns it at once; the backup is written in the background, and the purge starts only after it is complete.
    - `library/`: the user's originals as hard links, instant and with no extra space, since it sits in the same mount as `library/`. The space is freed only when the backup is deleted.
    - `user.json`, a versioned format: the user (name, role), every asset (file name, path inside the backup, content hash, capture date, upload time, favorite, archived, `trashed_at`, edits) and their albums with name and members.
    - Only the user's own data: their albums keep only their own assets, references to other users' assets are dropped, and derived files are left out (they are regenerated).
    - It stays on the server and is never served over HTTP, since admins do not see other users' photos. The admin copies or deletes it from the filesystem; the admin panel and the log show its path.
    - Its hard links have no DB rows, so the integrity check (v1) only scans `library/` and `derived/` and never touches `exports/`.
  - Restoring a backup is v1: `kura-cli admin users restore <dir> [--name <new>]` creates the user (with `--name` when the original name is now taken by another user), ingests the files through the normal flow (so `codec` regenerates derived files) and applies `user.json`. The versioned format lets a backup taken today be restored then.
- **Time zone**: there is no per-user setting. The frontend sends the browser's local date and time zone for anything relative to "now" ("on this day"), and the server never assumes one. Upload times are stored in UTC and shown in local time. A stored setting only becomes necessary for server-initiated features such as email.
- **Capture date**, in this order: EXIF `DateTimeOriginal` → video `creation_time` → `mtime` sent by the client → upload date. It is stored as **local date-time plus an optional UTC offset**, because many photos carry no time zone. The `<YYYY-MM-DD>` in the key and the timeline grouping both use the local date. `api` reads it with the shared metadata reader in `common`, which parses EXIF and, for videos, the MP4/MOV atoms in pure Rust: `com.apple.quicktime.creationdate` first (local time with its offset), then `mvhd.creation_time` (UTC, no zone). `api` runs on distroless, without ffprobe. `codec` extracts the rest with the same reader plus ffprobe.
- Fixing the date later does not move the file.
- **Ownership**: `libraries.owner_id`, assets belong to a library. Every permission check goes through a single access-control module in `api`.
- **One library per user**, created with the user and owned by them for good. Uploads always go to it.
- **Archive and trash**: an archived asset leaves the timeline but stays in albums, search and the Archive view. A trashed asset disappears everywhere except the Trash view, until it is restored or purged.
- **Albums** belong to a user and hold assets from any library that user can see. Adding a photo to an album never copies its file. Album sharing (v1) goes through the same access-control module.
  - Names are unique per owner, ignoring case: creating or renaming to a name the owner already uses fails with `album.name_taken`. Albums shared by others may repeat a name.
  - A trashed asset stays a member of its albums but is hidden there; restoring it brings it back. Purging it removes it from every album.
- **Prepared for planned features**: `libraries.kind: managed | external` and `libraries.encryption: none | e2ee`. Only `managed + none` is implemented.

**Database on local disk**
- The DB must live on a local filesystem, never on a network share (NFS, SMB/CIFS, sshfs…): SQLite's locking and WAL are not reliable over a network filesystem and can corrupt the database.
- `api` enforces it: on start it checks the filesystem type of the DB folder (`statfs`) and refuses to start on a network filesystem, naming the path and the detected type.

**Migrations**
- DB migrations run automatically on `api` startup, after taking a DB snapshot with `VACUUM INTO db/backups/kura-<schema version>.sqlite` (a consistent copy even with the DB in WAL mode). The last three snapshots are kept. Downgrades are not supported.
