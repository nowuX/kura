# Media cache on the frontend node (`edge`, planned)

> Part of the [Kura spec](../spec.md). Related: [deployment](deployment.md), [derived-images](derived-images.md), [roadmap](roadmap.md).

Not a runtime toggle but a deployment choice:

- **Default**: the frontend node runs only the proxy. No Kura binary there; every request goes through the tunnel to `api` and only the browser caches.
- **With cache**: the frontend node also runs `edge` (`frontend/edge`), a Rust binary in the Cargo workspace (axum, sharing `common`), as an optional Compose profile in `deploy/frontend`. The proxy sends the thumbnail and preview routes to `edge` and everything else (SPA, API, uploads, originals, video) straight through the tunnel to `api`. `edge` reads `[edge]` in the frontend node's `kura.toml` (see the capacity bullet below).
- The SPA does not change: same URLs either way. Originals and video always go straight to `api`.
- **Every media request is a conditional request to `api`.** `edge` forwards the client's credentials (cookie or API key) and, if it holds the file, adds `If-None-Match: "<derived_hash>"`. `api` checks access first, then that `v` is current, and only then the precondition ([order on media routes](media.md#etags-and-the-order-of-checks); RFC 9110 §13.2.1: a non-2xx response ignores preconditions):
  - `304 Not Modified` (~0.3 KB): access granted and `v` is current, and `edge` has the file → served from the VPS disk, with `Cache-Control` and `ETag` taken from the `304` and `Content-Type` from the file's extension (kept in the index). If the client itself sent a matching `If-None-Match`, `edge` answers `304` instead of the file.
  - `200` with the body: access granted, cache miss → `edge` reads the whole body into memory and computes its BLAKE3: derived files are a few hundred KB, and neither WebP nor AVIF shows before it is complete, so streaming would show nothing sooner. A body over the per-kind size cap `api` applies to results (shared through `common`) is cut there. Only when the hash equals `v` does `edge` write the file to a temp file renamed into the cache, free the buffer and its permit, and serve the client from disk like a hit (from memory only when the file is not stored, below), so a slow reader holds neither; otherwise (a truncated or corrupt body) it answers `502` with `Cache-Control: no-store` and keeps nothing, so neither the client nor the cache ever gets wrong bytes and a hash-named file in the cache is always correct.
  - `401` / `403`: returned to the client. The cached file is never served without a `2xx`/`304` from `api`.
  - `404` (gone, or not visible to this caller: `api` does not tell them apart): passed through to the client. The cached copy is kept, since other users may still see it, and it is never served without a `2xx`/`304`; files nobody requests any more leave through LRU eviction, so purges need no notification channel.
  - `302` (stale `v`): passed through to the client; nothing is deleted. Its `Location` is relative, so it never points at the internal `api` address.
  - Any other status (`5xx`, `429`, …): passed through, never cached. Only a `200` whose hash checks out enters the cache.
- One round trip per request, hit or miss, and permissions are always fresh. `api` needs no extra endpoint: its media routes set content-hash `ETag`s and answer `If-None-Match` after the access and `v` checks ([media](media.md)).
- The cache key is the derived file's hash, never the user: those bytes never change (a changed image gets a new hash and URL), and access is checked per request. Two users with the same content share one cached file. `edge` ignores `Cache-Control: private` because it is part of Kura, not a generic shared cache.
- Disk layout `<dir>/<kind>/<h[0..2]>/<h>.<ext>`, temp files in `<dir>/tmp/`. Concurrent misses for the same file share one download, never one authorization: each request still makes its own conditional request to `api` with its own credentials and `If-None-Match: "<v>"`. A download counts as in flight only once `api` has answered its request `200`. While one is, a `304` (access granted, hash current) lets the request wait for it and serve the file; if that download fails, the waiting request repeats its own request to `api` once, without `If-None-Match`, as a miss of its own. A `401`/`403` is returned as is. Otherwise a user without access could receive a file fetched with another user's cookie.
- **Memory bound**: at most a fixed number of misses, set from a memory budget, are buffered at once; a miss beyond it is passed through to the client as it arrives, neither verified nor cached, so a burst of distinct misses cannot run `edge` out of memory. Hits stream from disk.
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
  - Disk full: if a write fails for lack of space (`ENOSPC`), `edge` deletes the temp file, answers from memory without caching and logs a warning. It never crashes and requests keep working. It does not shrink its cache to make room for other programs: `max_size` is the budget it was given.
  - A file is stored only if it fits within the limit after eviction; otherwise it is answered without caching.
  - On start, `edge` rebuilds the index by scanning `dir`, using each file's modification time as its last access. A hit refreshes that time at most once per hour, so the order survives restarts without a write per request. Leftover temp files from a crash are deleted during that scan.
  - Lowering `max_size` and restarting shrinks the cache on start.
- If `api` is unreachable, `edge` cannot check access, so it never serves from disk, cached or not. It answers `503` with `Cache-Control: no-store` (so the browser never keeps an error under an immutable URL), and the frontend falls back to the ThumbHash as in every other case.
- `edge` only sees the proxy, not the client: it accepts connections only from the proxy on the internal network and forwards the proxy's `X-Forwarded-*` headers unchanged. `api` lists `edge` in `trusted_proxies`.
- **Headers and logs**: `edge` sends what `api` sends on these routes: the headers of every response and of media ([security](security.md#http-headers-and-media), [media](media.md#headers)) and, on public link routes, `Referrer-Policy: no-referrer` and `X-Robots-Tag: noindex`. Its logs follow `api`'s rules: no credentials, and public link paths redacted ([security](security.md#runtime-and-build)).
- **Dependencies**: beyond what `api` already builds (axum, tokio, `common` with `blake3`), only the `lru` crate.
  - Requests to `api` use `hyper-util`'s client (`client::legacy::Client` over `HttpConnector`, already in the tree through axum). It takes and returns the same `http` types as axum, so headers pass through unchanged, and it never follows redirects, so a `302` reaches the client as is. `api` is plain HTTP inside Tailscale, so there is no TLS client.
  - The index is an `lru::LruCache` behind a `std::sync::Mutex`, never held across an `await`; a running byte total drives eviction with `pop_lru`.
  - Concurrent misses for one hash share a `tokio::sync::watch` channel in a map keyed by hash, and a `tokio::sync::Semaphore` bounds the buffered misses.
  - Files are written with `tokio::fs` to `<dir>/tmp/<uuid>` and renamed into place, and a hit streams from disk with `tokio-util`'s `ReaderStream` (already in the tree through tower-http); `edge` sets every response header itself.
- Why not Traefik `forwardAuth` + a cache: Traefik's open-source edition has no HTTP cache (only plugins such as Souin, or the commercial Hub), so a cache service is needed anyway. A miss would also take two round trips (authorization, then fetch) and an extra authorization endpoint in `api`.
