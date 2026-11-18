# CLI (`kura-cli`)

> Part of the [Kura spec](../spec.md). Related: [ingest](ingest.md), [security](security.md), [data-model](data-model.md).

The binary is named `kura-cli`, so it is never confused with the project as a whole. One-shot client: each command talks to the API and exits (except `upload --watch`).

## Commands

| Command | What it does |
|---|---|
| `kura-cli login <url> [--key]` | Asks for user name and password, creates an `api_key` token named after this machine's hostname and stores only that token (never the password). It uses the same login endpoint as the web ([API](api.md#session-and-server)). `--key` pastes a key created in the web UI instead, which is how OIDC users (v1, no password) log in; the key is checked against the server before it is saved. Logging in again revokes the previously stored key |
| `kura-cli logout` | Revokes the stored key on the server and deletes the local credentials |
| `kura-cli upload <dir> [--recursive --album X --ignore G --concurrency N --dry-run]` | Hashes locally, asks which files are missing and uploads only those ([upload](#upload)) |
| `kura-cli upload <dir> --watch [--poll <seconds>]` | Watches the folder in the foreground and uploads new files ([watch](#watch)). Takes the same flags as `upload`. Run it as a systemd service to keep it permanent |
| `kura-cli status` | Server version and logged-in user. Admins also get the job counts per state (`queued`, `leased`, `failed`) and the failed jobs ([API](api.md#admin)) |
| `kura-cli admin users list` | Users with role and state |
| `kura-cli admin users create <name> [--admin]` | Asks for the password |
| `kura-cli admin users disable \| enable <name>` | Disabling deletes all the user's tokens ([data model](data-model.md)) |
| `kura-cli admin users delete <name> [--backup]` | Deletes the user and everything of theirs permanently; `--backup` also writes a server-side backup before the purge and prints its path ([data model](data-model.md)) |
| `kura-cli admin users restore <dir> [--name <new>]` | v1: restores a backup written by `delete --backup`; `--name` when the original name is now taken |
| `kura-cli admin users reset-password <name>` | Asks for the new password and ends the user's sessions. Password resets are done by an admin (there is no email) |
| `kura-cli admin users promote \| demote <name>` | Changes the role between `user` and `admin` |
| `kura-cli admin reprocess [--failed \| --all]` | Queues the `codec` stage again for failed contents (`POST /api/v1/admin/jobs/retry`) or for all of them (`POST /api/v1/admin/jobs/reprocess-all`), at bulk priority |
| `kura-cli admin integrity` | v1: integrity report (BLAKE3 re-hash, orphaned or missing files in `library/` and `derived/`) |

Every `admin` command needs an admin account; the server enforces it, along with the rule that an admin cannot disable, delete or demote themselves ([data model](data-model.md)). `admin users delete` and `admin reprocess --all` ask for confirmation; `--yes` skips it for scripts. Deleting, disabling, demoting or resetting the password of the bootstrap admin is refused with an error: its password comes from `kura.toml` ([data model](data-model.md)).

Passwords (`login`, `admin users create`, `admin users reset-password`) are read from the terminal without echo, or from standard input with `--password-stdin` for scripts.

## Upload

- **Server check first**: the CLI reads `GET /api/v1/server` ([API](api.md#session-and-server)) and skips files above the limit up front instead of uploading them to get a `413`.
- **Versions**: the CLI and the server share one version number. `/api/v1` is the compatibility contract, so any v1 server works; if the server is older than the CLI, it prints a warning, since an endpoint added later may be missing. A future `/api/v2` server simply answers `404`.
- **Files considered**: hidden files and directories (names starting with `.`) are skipped and symlinks are not followed. `--ignore` takes a glob relative to `<dir>` and can be repeated. Without `--recursive`, only the top level of `<dir>` is read. The folder structure is not kept: the library layout is fixed by capture date ([layout](storage.md#layout)).
- **Format check locally**: the CLI uses the same signature detection from `common` that `api` uses, so unsupported formats are skipped without uploading them.
- **Existence check**: files are hashed with BLAKE3 and the hashes are sent to `POST /api/v1/assets/exists` ([ingest](ingest.md#ingest)). Only `missing` files are uploaded; `in_trash` ones are reported, not uploaded.
- **`--album X`**: uses the user's album with that name, matched ignoring case like the uniqueness rule (names are unique per owner, [data model](data-model.md)), or creates it. Missing files are uploaded with `?album=<id>` ([ingest](ingest.md#ingest)); files already `present` are added with one bulk `album_add` ([API](api.md#assets)); `in_trash` ones are not added (trashed assets appear nowhere).
- **`--dry-run`**: hashes the files and runs the existence check, then prints what it would upload. It uploads nothing and creates no album.
- **Parallel uploads**: `--concurrency N` files at a time. The default is set by measuring at implementation time.
- **Server answers**: `409 asset.duplicate` (another upload of the same file won the race after the existence check) counts as already present. `415` and `413` (for example a CLI and server of different versions) count as skipped. Neither counts as failed.
- **Resuming is running it again**: there are no resumable uploads (only complete uploads are accepted), and the existence check makes a rerun skip what is already on the server. Network errors are retried with backoff. The HTTP client has connect and idle timeouts but no total timeout, so a large video on a slow link is never cut off (the proxy examples use a long read timeout for the same reason, see [deployment](deployment.md)).
- **Result**: a summary at the end (uploaded, already present, skipped, failed). The exit code is `1` if any file failed, `0` otherwise.
- **No local hash cache** in the MVP: every run re-hashes every file, and the disk is the bottleneck, not BLAKE3. A cache keyed by path, size and mtime is planned only if measurements show it is needed for large libraries ([roadmap](roadmap.md)).

## Watch

- On start it does a full pass like a normal `upload`, so files added while it was stopped are uploaded.
- A new or changed file is hashed only after its size and mtime have not changed for a few seconds, since it may still be being copied.
- A changed file is a new content, so it is uploaded as a new asset and the previous version stays on the server (originals are immutable).
- Deletions and renames are ignored: the CLI never deletes anything on the server.
- If the server is unreachable it keeps retrying with backoff instead of exiting. A skipped file (unsupported format, too large) is not retried until it changes.
- File events (inotify, FSEvents) do not report changes made by another machine on a network share (NFS, SMB). There, `--poll <seconds>` rescans the folder at that interval instead of waiting for events.

## Credentials

- Stored in `config.toml` (server URL and key) in the platform's config directory (`~/.config/kura-cli/` on Linux), with mode `0600` on Unix. One server per config.
- The environment variables `KURA_URL` and `KURA_API_KEY` override the file, for CI. There is no official CLI container image. For a permanent `--watch`, a user unit (`systemctl --user`) reading the config file is preferred: an environment variable in a unit is visible to anyone who runs `systemctl show`.
- TLS uses rustls with the system's root certificates. `http://` URLs are allowed (Tailscale, LAN) with a warning.

## Distribution

Static binaries for Linux (x86_64 and aarch64, musl: the CLI has no C dependencies), macOS and Windows, plus `cargo install --git` (`common` is not published to crates.io).
