# Media cache on the frontend node (`edge`, planned)

> Part of the [Kura spec](../spec.md). Related: [deployment](deployment.md), [derived-images](derived-images.md), [roadmap](roadmap.md).

Not a runtime toggle but a deployment choice:

- **Default**: the frontend node runs only the proxy. No Kura binary there; every request goes through the tunnel to `api` and only the browser caches.
- **With cache**: the frontend node also runs `edge` (`frontend/edge`), a Rust binary in the Cargo workspace (axum, sharing `common`), as an optional Compose profile in `deploy/frontend`. The proxy sends the thumbnail and preview routes to `edge` and everything else (SPA, API, uploads, originals, video) straight through the tunnel to `api`. `edge` reads `[edge]` in the frontend node's `kura.toml` (see the capacity bullet below).
- The SPA does not change: same URLs either way. Originals and video always go straight to `api`.
- **Every media request is a conditional request to `api`.** `edge` forwards the client's credentials (cookie or API key) and, if it holds the file, adds `If-None-Match: "<derived_hash>"`. `api` checks access first, then that `v` is current, and only then the precondition ([order on media routes](media.md#etags-and-the-order-of-checks); RFC 9110 §13.2.1: a non-2xx response ignores preconditions):
  - `304 Not Modified` (~0.3 KB): access granted and `v` is current, and `edge` has the file → served from the VPS disk, with `Cache-Control` and `ETag` taken from the `304` and `Content-Type` from the file's extension (kept in the index). If the client itself sent a matching `If-None-Match`, `edge` answers `304` instead of the file.
  - `200` with the body: access granted, cache miss → `edge` streams it to the client while writing a temp file and computing its BLAKE3. The file is renamed into the cache only if its hash equals `v`; otherwise (a truncated or corrupt stream) it is discarded, so a hash-named file in the cache is always correct.
  - `401` / `403`: returned to the client. The cached file is never served without a `2xx`/`304` from `api`.
  - `404` (gone, or not visible to this caller: `api` does not tell them apart): passed through to the client. The cached copy is kept, since other users may still see it, and it is never served without a `2xx`/`304`; files nobody requests any more leave through LRU eviction, so purges need no notification channel.
  - `302` (stale `v`): passed through to the client; nothing is deleted. Its `Location` is relative, so it never points at the internal `api` address.
  - Any other status (`5xx`, `429`, …): passed through, never cached. Only a `200` whose hash checks out enters the cache.
- One round trip per request, hit or miss, and permissions are always fresh. `api` needs no extra endpoint: its media routes set content-hash `ETag`s and answer `If-None-Match` after the access and `v` checks ([media](media.md)).
- The cache key is the derived file's hash, never the user: those bytes never change (a changed image gets a new hash and URL), and access is checked per request. Two users with the same content share one cached file. `edge` ignores `Cache-Control: private` because it is part of Kura, not a generic shared cache.
- Disk layout `<dir>/<kind>/<h[0..2]>/<h>.<ext>`. Concurrent misses for the same file share one download, never one authorization: each request still makes its own conditional request to `api` with its own credentials and `If-None-Match: "<v>"`. While a download for that hash is in flight, a `304` (access granted, hash current) lets the request wait for the download and serve it; a `401`/`403` is returned as is. Otherwise a user without access could receive a file fetched with another user's cookie.
- **Capacity limit.** `max_size` caps the disk the cache may use:
  ```toml
  [edge]
  api = "http://100.64.0.10:8080"   # api over Tailscale (or the homelab proxy)
  dir = "/cache"
  max_size = "20GiB"                # required: edge refuses to start without it
  ```
  - `max_size` has no default because only whoever runs the VPS knows its disk. Sizes accept `KiB`/`MiB`/`GiB`/`TiB`.
  - Sizing: with the release's [derived image](derived-images.md) settings a cached asset weighs ~46 KB (thumb) + ~277 KB (preview) ≈ 0.32 MB, so 10,000 assets fully cached take ~3.2 GB. A smaller limit still works: the cache keeps the most recently viewed files and the rest go through the tunnel.
  - Eviction: `edge` keeps an in-memory index (hash → extension, size, last access). When the total goes over `max_size`, it deletes the least recently used files until it is back under 90% of the limit, so it does not evict on every write.
  - Disk full: if a write fails for lack of space (`ENOSPC`), `edge` deletes the temp file, streams the response without caching it and logs a warning. It never crashes and requests keep working. It does not shrink its cache to make room for other programs: `max_size` is the budget it was given.
  - A file is stored only if it fits within the limit after eviction; otherwise it is streamed without caching.
  - On start, `edge` rebuilds the index by scanning `dir`, using each file's modification time as its last access. A hit refreshes that time at most once per hour, so the order survives restarts without a write per request. Leftover temp files from a crash are deleted during that scan.
  - Lowering `max_size` and restarting shrinks the cache on start.
- If `api` is unreachable, `edge` cannot check access, so it never serves from disk, cached or not. It answers `503` with `Cache-Control: no-store` (so the browser never keeps an error under an immutable URL), and the frontend falls back to the ThumbHash as in every other case.
- `edge` only sees the proxy, not the client: it accepts connections only from the proxy on the internal network and forwards the proxy's `X-Forwarded-*` headers unchanged. `api` lists `edge` in `trusted_proxies`.
- Why not Traefik `forwardAuth` + a cache: Traefik's open-source edition has no HTTP cache (only plugins such as Souin, or the commercial Hub), so a cache service is needed anyway. A miss would also take two round trips (authorization, then fetch) and an extra authorization endpoint in `api`.
