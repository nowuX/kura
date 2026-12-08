# Configuration

> Part of the [Kura spec](README.md). Related: [architecture](architecture.md), [accounts](accounts.md), [deployment](deployment.md), [derived-images](derived-images.md), [deletion](deletion.md).

Where every tunable value lives. Each one lives in exactly one place, `kura.toml`, read at start. Everything else is [fixed on purpose](#fixed-on-purpose). Per-user quotas (1.0) are not in it: they are data, which the owner sets per user from the admin panel ([data model](data-model.md#storage-use-10)).

## `kura.toml`

Each binary reads its own file once, at start, from `/etc/kura/kura.toml` or the path given with `--config <path>`; a change takes a restart. A malformed value, a value outside its range or an unknown key makes the binary refuse to start, naming the key (an IPv6 `listen` address included), so a typo never falls back to a default unnoticed. Sizes accept `KiB`/`MiB`/`GiB`/`TiB`, and durations `s`, `m` and `h` (`90s`, `15m`, `2h`).

| Binary | Keys |
|---|---|
| `api` | `public_url`, `lan_url` ([Profile C](deployment.md) only: the address on the home network), `listen` (public HTTP address, IPv4), `trusted_proxies`, `data_dir`, `web_dir` (folder of the SPA build, [deployment](deployment.md)), `max_upload_size`, `min_free_space`, `max_image_pixels`, `trash_retention_days` (30 by default, 1–3650, applied at the next daily purge to everything already in the trash, [deletion](deletion.md#trash-and-purge)), the [`[limits]`](#limits), `[workers] socket` (path of the worker API's Unix socket, in a volume shared with the workers, [deployment](deployment.md)) and a `token_file` per worker kind, and from 1.0 `[[oidc]]` providers (`id`, `name`, `issuer`, `client_id`, `client_secret_file`, [oidc](oidc.md)) |
| `codec` | `api_socket` (the worker API's Unix socket), `token_file`, `data_dir`, `concurrency` (`max_image_pixels` comes from `api` with each job) |
| `edge` (planned) | `[edge] api`, `dir`, `max_size` ([edge](edge.md)) |

- Required: `public_url` and every `token_file`. Defaults: `listen` `0.0.0.0:8080`, `data_dir` `/data`, `web_dir` `/usr/share/kura/web`, `[workers] socket` and `api_socket` `/run/kura/workers.sock`, `trusted_proxies` empty, `concurrency` the physical CPU cores. `concurrency` ranges from 1 to 64, the most slots a claim may ask for ([pipeline](pipeline.md)).
- `public_url` is an `http` or `https` origin only: scheme, host and optional port. A duration is one whole number and one unit (`90s`, not `1m30s`).
- A size is one whole number and one unit (`512MiB`, never bare bytes). `max_upload_size` ranges from 1 MiB to 1 TiB and `min_free_space` from `0MiB` to 1 TiB; `max_image_pixels` is a plain number of pixels, from 1,000,000 to 1,000,000,000.
- Defaults not given here are set when implementing, from measurements on the [reference hardware](README.md). `max_upload_size` defaults to `10GiB` (a 9.8 GiB video streams to the disk with 6 MiB of `api` memory, so only the disk and the network bound it), `min_free_space` to `2GiB` (room for SQLite to keep writing: a DB of 100,000 assets takes 107 MB, so a million-asset one and its WAL fit with room to spare) and `max_image_pixels` to 200,000,000 (the largest original measured, a 200 MP JPEG).

## Limits

`[limits]` in `api`'s `kura.toml`. Every key is optional: a missing one means the release default, so a better default in a new release reaches every instance that never set it.

| Key | Default | Range | What it bounds |
|---|---|---|---|
| `albums_per_user` | 1000 | 1–100,000 | Albums a user owns ([data model](data-model.md#albums)) |
| `album_entries_per_user` | 100,000 | 1–10,000,000 | Entries across a user's own albums; an asset in two albums counts twice ([data model](data-model.md#albums)) |
| `sessions_per_user` | 10 | 1–100 | Active sessions; a new sign-in ends the least recently used one ([accounts](accounts.md#tokens-and-sessions)) |
| `session_lifetime_days` | 30 | 1–365 | Days without use before a session expires; every use restarts the count ([accounts](accounts.md#tokens-and-sessions)) |
| `api_keys_per_user` | 50 | 1–1000 | API keys; one more answers `409 token.limit_reached` ([accounts](accounts.md#tokens-and-sessions)) |
| `public_links_per_user` (1.0) | 500 | 1–10,000 | Public links; one more answers `409 link.limit_reached` ([sharing](sharing.md#public-links-10)) |
| `uploads_per_user` | 16 | 1–64 | Uploads in progress at once ([ingest](ingest.md#upload-gates)); `GET /api/v1/server` returns it, so the web and the CLI stay below it |
| `zip_downloads_per_user` (1.0) | 2 | 1–16 | ZIP downloads streaming at once, unused tickets included ([API](api.md#assets)) |
| `sse_streams_per_user` | 20 | 1–100 | Open event streams; another closes the oldest ([events](events.md)) |
| `job_deadline` | 2m | 1m–6h | Maximum run time of a `codec` job, sent with each job ([pipeline](pipeline.md)) |

- Lowering a limit deletes nothing: it only refuses what would go past it. Sessions over a lower `sessions_per_user` end, least recently used first, at the user's next sign-in; a shorter `session_lifetime_days` applies to every session from its next use.
- The `job_deadline` default is six times the measured worst real case on the [reference hardware](README.md), with the release's derived image settings: four 200 MP progressive JPEGs at once take 19 s each. Videos cost less: four 8K HEVC videos at once take 14 s each, and four 4K60 HEVC phone videos 2.5 s, whatever their length. Hardware more than six times slower raises it.

```toml
[limits]
albums_per_user = 2000
session_lifetime_days = 14
job_deadline = "20m"
```

## Fixed on purpose

These values are documented where they apply and are not configurable:

- **Security limits**: [failed sign-ins](accounts.md#failed-sign-ins) and [re-authentication](accounts.md#roles-and-re-authentication) waits and locks, password rules and the argon2id parameters, token and setup code sizes, OIDC call bounds ([oidc](oidc.md)), the worker claim limits and worker token rules ([pipeline](pipeline.md)), and the minimum progress of uploads and ZIP downloads. A setting to relax one of them would reopen what it closes.
- **API contract**: the request body limit, ids and hashes per request and the length limits ([API conventions](api.md#conventions)). The web and the CLI rely on them.
- **Derived images**: format, quality and size of thumbnails and previews ([derived-images](derived-images.md)). A release that improves them applies to new uploads, and "Reprocess everything" rebuilds the rest.
- **Internal behaviour**: the notification cap ([notifications](notifications.md)), the jobs panel list, migration snapshots, the daily DB copy, the SSE keepalive and the admin screens' polling. Nothing gains from tuning them.
- A default still set by measuring becomes a fixed value of the release unless it is listed above.
