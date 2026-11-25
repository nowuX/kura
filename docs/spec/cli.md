# CLI (`kura-cli`)

> Part of the [Kura spec](../spec.md). Related: [accounts](accounts.md), [ingest](ingest.md), [security](security.md), [data-model](data-model.md).

The binary is named `kura-cli`, so it is never confused with the project as a whole. One-shot client: each command talks to the API and exits (except `upload --watch`).

## Commands

| Command | What it does |
|---|---|
| `kura-cli login <url> [--key] [--scope full\|upload]` | Asks for user name and password, creates an `api_key` token named after this machine's hostname and stores only that token (never the password). It uses the same login endpoint as the web ([API](api.md#session-and-server)). `--key` pastes a key created in the web UI instead; the key is checked against the server before it is saved. `--scope upload` (1.0) creates a key that can only upload ([accounts](accounts.md#tokens-and-sessions)); it cannot be combined with `--key`. Logging in again revokes the previously stored key |
| `kura-cli logout` | Revokes the stored key on the server and deletes the local credentials |
| `kura-cli upload <path>… [--recursive --album X --ignore G --concurrency N --dry-run]` | Hashes locally, asks which files are missing and uploads only those ([upload](#upload)) |
| `kura-cli upload <dir> --watch [--poll <seconds>]` | Watches the folder in the foreground and uploads new files ([watch](#watch)). Takes the same flags as `upload`. Run it as a systemd service to keep it permanent |
| `kura-cli status` | Server version and logged-in user, with their storage use, quota and the key's scope (1.0) ([API](api.md#account-and-tokens)) |

There are no admin commands: users, jobs and the integrity check (1.0) are managed in the web's admin panel ([screens](frontend-screens.md)), and a script can call the same [API](api.md#admin) with an API key. Logged in as the owner, `kura-cli` works like any account, uploads included.

The password for `login` is read from the terminal without echo. Scripts use an API key through `KURA_API_KEY` instead ([credentials](#credentials)).

## Upload

- **Server check first**: the CLI reads `GET /api/v1/server` ([API](api.md#session-and-server)) and skips files above the limit up front instead of uploading them to get a `413`.
- **Versions**: the CLI and the server share one version number. `/api/v1` is the compatibility contract, so any v1 server works; if the server is older than the CLI, it prints a warning, since an endpoint added later may be missing. A future `/api/v2` server simply answers `404`.
- **Files considered**: `<path>` is one or more files or folders (so the shell's `kura-cli upload *.jpg` works), always literal: the CLI never expands globs itself, only `--ignore` takes them. A named file is uploaded as is. In folders, hidden files and directories (names starting with `.`) are skipped and symlinks are not followed, `--ignore` takes a glob relative to each folder and can be repeated, and without `--recursive` only the top level is read. `--watch` takes a single folder. The folder structure is not kept: the library layout is fixed by capture date ([layout](storage.md#layout)).
- **Time zone**: each upload carries the system's IANA zone (`TZ` respected) as `tz`, so videos and files without EXIF get the right local date ([ingest](ingest.md#upload-request)); a NAS or container without a zone uploads with `+00:00`.
- **Format check locally**: the CLI uses the same signature detection from `common` that `api` uses, so unsupported formats are skipped without uploading them.
- **Existence check**: files are hashed with BLAKE3 and the hashes are sent to `POST /api/v1/assets/exists` ([ingest](ingest.md#upload-request)). Only `missing` files are uploaded; `in_trash` ones are reported, not uploaded.
- **`--album X`**: uses the user's album with that name, matched ignoring case like the uniqueness rule (names are unique per owner, [data model](data-model.md#albums)), or creates it. Missing files are uploaded, then added together with the files already `present` through bulk `album_add`, in batches of 1000 ([ingest](ingest.md#upload-request)); `in_trash` ones are not added (trashed assets appear nowhere). With an `upload` key the album must not be shared or have public links (1.0, [accounts](accounts.md#tokens-and-sessions)); feeding a shared album needs a `full` key.
- **`--dry-run`**: hashes the files and runs the existence check, then prints what it would upload. It uploads nothing and creates no album.
- **Parallel uploads**: `--concurrency N` files at a time, at most the server's `uploads_per_user`, read from `GET /api/v1/server`. The default is set by measuring at implementation time. A `429 asset.too_many_uploads` (another device of the same user is uploading too, or the files in progress add up to twice `max_upload_size`) is retried with backoff.
- **Server answers**: `400 asset.hash_mismatch` makes the CLI hash the file again (it may have changed on disk) and retry; if it fails again the file counts as failed, never silently skipped. `409 asset.duplicate` (another upload of the same file won the race after the existence check) counts as already present. `415` and `413` (for example a CLI and server of different versions) count as skipped. Neither counts as failed. `507 server.storage_full` stops the run (every remaining file would get the same answer) and counts the rest as failed; so does `507 user.quota_exceeded` (1.0), with its own message. With `--watch`, both wait and retry with backoff instead of exiting.
- **Resuming is running it again**: there are no resumable uploads (only complete uploads are accepted), and the existence check makes a rerun skip what is already on the server. Network errors are retried with backoff and jitter. The HTTP client has connect and idle timeouts but no total timeout, so a large video on a slow link is never cut off (the proxy examples use a long read timeout for the same reason, see [deployment](deployment.md)).
- **Result**: a summary at the end (uploaded, already present, skipped, failed). The exit code is `1` if any file failed, `0` otherwise.
- **No local hash cache** in the MVP: every run re-hashes every file, and the disk is the bottleneck, not BLAKE3. A cache keyed by path, size and mtime is planned only if measurements show it is needed for large libraries ([roadmap](roadmap.md)).

## Watch

- On start it does a full pass like a normal `upload`, so files added while it was stopped are uploaded.
- A new or changed file is hashed only after its size and mtime have not changed for a few seconds, since it may still be being copied.
- A changed file is a new content, so it is uploaded as a new asset and the previous version stays on the server (originals are immutable).
- Deletions and renames are ignored: the CLI never deletes anything on the server.
- If the server is unreachable it keeps retrying with backoff and jitter instead of exiting. A skipped file (unsupported format, too large) is not retried until it changes.
- File events (inotify, FSEvents) do not report changes made by another machine on a network share (NFS, SMB). There, `--poll <seconds>` rescans the folder at that interval instead of waiting for events.

## Output

- Every string that comes from the server (file names, user and album names, error `message`s) is printed with control and bidirectional override characters escaped (`\x1b`, `\u202e`). The server already cleans what it stores, but the CLI is the last step before a terminal, so a missed field can never turn into terminal escape sequences (spoofed output, clipboard writes through OSC 52) on the user's screen. A `500 server.internal` prints its `request_id`, to find the details in the server log.

## Credentials

- Stored in `config.toml` (server URL and key) in the platform's config directory (`~/.config/kura-cli/` on Linux), with mode `0600` on Unix. One server per config.
- The environment variables `KURA_URL` and `KURA_API_KEY` override the file, for CI. There is no official CLI container image. For a permanent `--watch`, a user unit (`systemctl --user`) reading the config file is preferred: an environment variable in a unit is visible to anyone who runs `systemctl show`.
- TLS uses rustls with the system's root certificates. `http://` URLs are allowed (Tailscale, LAN) with a warning. The HTTP client follows no redirects: no endpoint the CLI uses redirects, so a redirect (for example a proxy sending `http://` to `https://`) stops the command and names its target, to fix the configured URL, and the key is never sent anywhere else.

## Distribution

Static binaries for Linux (x86_64 and aarch64, musl: the CLI has no C dependencies), macOS and Windows, plus `cargo install --git` (`common` is not published to crates.io).
