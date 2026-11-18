# Deployment profiles

> Part of the [Kura spec](../spec.md). Related: [security](security.md), [architecture](architecture.md), [edge](edge.md).

There is one deployment stack, `deploy/backend`: `api` and `codec`, with `api` publishing its HTTP port. Kura ships no reverse proxy. `deploy/frontend` only appears with `edge` (planned).

**Proxy examples, not a bundled proxy.** Almost every homelab already runs a proxy holding ports 80/443, so a bundled one would clash or sit unused while Kura maintained its certificates, DNS-challenge providers and upgrades. Instead:
- The `api` service in the Compose file carries Traefik labels. They are inert without Traefik and picked up automatically with it.
- The docs have ready-to-copy examples for Caddy (automatic certificates, three lines), Traefik (file provider) and nginx.
- Every example covers what Kura needs: a long read timeout for uploads, login rate limiting, the `X-Forwarded-*` headers, and adding the proxy to `trusted_proxies`.
- Without any proxy, a LAN-only instance can be used over `http://` (with the warning in [security](security.md)).

**Kura speaks plain HTTP.** `api` exposes an HTTP port. TLS, public hostnames and certificates belong to the admin's reverse proxy in front of it (Traefik, Caddy, nginx…).

**One origin for the browser.** The browser always talks to a single hostname, for example `https://photos.example.com`, and the proxy forwards everything to `api`, which serves both the SPA and `/api`. Same origin means no CORS and simple cookies. Any other hostname (such as an internal one for the backend) is only seen by proxies.

**Profile A: single machine**

```mermaid
flowchart LR
    browser["Browser / CLI"] -->|"HTTPS<br/>photos.example.com"| proxy
    subgraph M1["Homelab"]
        proxy["Reverse proxy<br/>(TLS)"] -->|HTTP| api["api<br/>(SPA + /api)"]
        workers["codec · ai"] -->|internal HTTP| api
        api --- data[("SQLite · /data")]
    end
```
- The proxy decides whether the instance is private (LAN or tailnet only) or public. Kura does not change either way.

**Profile B: two machines**

```mermaid
flowchart LR
    browser["Browser / CLI"] -->|"HTTPS<br/>photos.example.com"| proxy1
    subgraph M1["Machine 1 (VPS)"]
        proxy1["Reverse proxy<br/>(TLS)"]
    end
    subgraph M2["Machine 2 (isolated homelab)"]
        proxy2["Homelab proxy (optional)<br/>photos.proxy.example.com"] --> api["api<br/>(SPA + /api)"]
        workers["codec · ai"] -->|internal HTTP| api
        api --- data[("SQLite · /data")]
    end
    proxy1 -->|"HTTP over Tailscale"| proxy2
```
- The database, storage and workers stay on the backend node. The frontend node only runs the proxy (plus `edge` if it caches media).
- Both machines join a Tailscale network. Tailscale traverses NAT, so the homelab needs no inbound ports. Plain WireGuard (or a self-hosted Headscale) works the same way.
- In the MVP the VPS runs nothing from Kura: its existing proxy gets one rule that forwards every request either straight to `api`'s port on the homelab's Tailscale IP, or to a homelab proxy with an internal hostname (for example `photos.proxy.example.com`, resolving to the homelab's Tailscale IP). The browser never uses that hostname.

**Rules for both profiles**
- `api` serves the SPA: the build is copied into the `api` image (multi-stage Docker build) and served with tower-http `ServeDir`. Paths outside `/api` and `/health` that match no file fall back to `index.html` for client-side routes. Hashed assets carry `Cache-Control: public, max-age=31536000, immutable`, and `index.html` carries `no-cache`, so a new release is picked up on the next load and the bundle otherwise never crosses the network twice.
- The SPA only talks to `/api` (relative path, same origin).
- **Media URLs never go stale.** A thumbnail or preview URL carries the asset id (for access control) and the hash of the derived file's own bytes: `/api/v1/assets/<id>/thumb?v=<derived_hash>`. Any change to the image (an edit, a regeneration with other settings) produces a new file and therefore a new URL, so no cache can show an outdated version. Responses carry `Cache-Control: private, immutable` (see [security](security.md)). This holds with or without `edge`: without it the browser cache is the only cache and a new URL is simply a miss; with it, `edge` keys its cache on the same hash.
- **Media `ETag`s are content hashes.** Media routes set `ETag: "<hash>"` themselves: the derived file's hash for thumbnails and previews, the content's BLAKE3 for originals. They evaluate `If-None-Match` **after** the access check (a match returns `304`), then hand Range handling to `ServeFile` with that header removed, because tower-http's own `ETag` comes from size and modification time.
- **Stale or missing `v`**: if `v` is not the asset's current derived hash (for example right after a regeneration, before the SSE event arrives), `api` answers `302` to the current URL with `Cache-Control: no-store`. New bytes are never served under an old URL, so "same URL, same bytes" always holds. The `Location` is relative (`/api/v1/assets/<id>/thumb?v=<hash>`), so it stays correct behind any proxy or `edge`.
- **Order on media routes**: access check → `v` is current (otherwise `302`) → `If-None-Match`. So a `304` always means "this caller may see this asset and the hash it holds is the asset's current one"; a `v` taken from another asset can never match.
- Thumbnails and previews are regenerated by `kura-cli admin reprocess` or, from v1, after a settings change. When the new file is ready, an SSE event makes open clients reload that asset and pick up the new URL.
- If a thumbnail cannot be loaded (backend unreachable), the frontend shows the asset's ThumbHash, which it already has from the timeline data, and retries when the connection returns.
- Authentication uses one kind of credential, a token ([data model](data-model.md)): the web carries it in a session cookie, the CLI as an API key in `Authorization: Bearer`.
- Every proxy on the path needs a long read timeout so large uploads are not cut off (Traefik: `respondingTimeouts.readTimeout`, 60 s by default). In profile B that means both proxies.

**Container images**

Every image is glibc-based on Debian 13 (trixie). No Alpine: musl's allocator is markedly slower under multi-threaded allocation, which is exactly `codec`'s load (parallel libvips jobs, and libvips is C, so a Rust allocator swap would not cover it), and ONNX Runtime and OpenVINO only support glibc officially, so `ai` would need glibc anyway. One base family for all images.

| Image | Build stage | Runtime base | Why |
|---|---|---|---|
| `api` | `rust:*-trixie` | `gcr.io/distroless/cc-debian13`, nonroot | Only glibc and CA certificates: no shell or package manager. sqlx bundles SQLite into the binary. Also carries the SPA build |
| `codec` | `rust:*-trixie` | `debian:trixie-slim` + libvips (with libheif/aom) + ffmpeg | Needs the C libraries and the ffmpeg/ffprobe binaries. Trixie ships libvips ≥ 8.16 and ffmpeg 7.1 |
| `ai` (planned) | `rust:*-trixie` | `debian:trixie-slim` | ONNX Runtime and OpenVINO need glibc |
| `edge` (planned) | `rust:*-trixie` | `gcr.io/distroless/cc-debian13`, nonroot | Same as `api` |
| SPA build | `node:*-alpine` | — | Build-only stage; its static output is copied into the `api` image, so musl does not matter here |

- Distroless has no shell or `curl`, so `api`'s Docker healthcheck is a subcommand of the binary itself (`api healthcheck`, which calls its own `/health`).
- `codec` image size: Debian's `ffmpeg` package pulls many dependencies. When the image is built, its size is measured against static `ffmpeg`/`ffprobe` binaries, and the smaller one that passes the tests is kept.
- Every Kura container runs as the **same non-root uid/gid** (65532 by default, distroless's `nonroot`; configurable with `user:` in Compose). `codec` creates the `derived/` folders, and deleting a file needs write permission on its folder, so `api` could not purge derived files written under another uid.
