# Deployment profiles

> Part of the [Kura spec](README.md). Related: [security](security.md), [architecture](architecture.md), [edge](edge.md).

There is one deployment stack, `deploy/backend`: `api` and `codec`, with `api` publishing its HTTP port. Kura ships no reverse proxy. `deploy/frontend` only appears with `edge` (planned).

**Proxy examples, not a bundled proxy.** Almost every homelab already runs a proxy holding ports 80/443, so a bundled one would clash or sit unused while Kura maintained its certificates, DNS-challenge providers and upgrades. Instead:
- The docs (`deploy/backend/README.md`) have ready-to-copy examples, in `deploy/backend/proxy`, for Caddy (automatic certificates, three lines), Traefik (file provider) and nginx.
- Every example covers what Kura needs: a long read timeout for uploads, HTTP/2 (so many open tabs never run out of connections), login rate limiting, the `X-Forwarded-*` headers, and adding every proxy on the path to `trusted_proxies`, with a warning that a wrong value makes every client look like the proxy, so one person's failed sign-ins would lock everyone ([security](security.md)). Caddy has no rate limiting of its own, so its example leaves it out and names the module that adds it.
- No proxy may hold back `/api/v1/events`: it neither buffers nor compresses it, and lets it stay open with 30 s between messages ([events](events.md#stream)). The examples do so. Cloudflare quick tunnels (`trycloudflare.com`) do not carry it, so the web would not update by itself behind one; the docs say so.
- `api` sees a proxy on the same machine, outside Docker, at the gateway of the Compose network, so that network has a fixed subnet (`172.16.57.0/24`) and the example `trusted_proxies` is its gateway. A proxy in a container joins that network with a fixed address. The port is published on loopback only, unless the owner sets the LAN or Tailscale IPv4 (`KURA_BIND_IP`) for a proxy on another machine.
- Without any proxy, a LAN or tailnet instance runs over `http://` as Profile C (below), with its limits.
- With OIDC (1.0), `api` needs outbound HTTPS to each provider's issuer, and each provider gets the redirect URI `<public_url>/api/v1/auth/oidc/<id>/callback` ([oidc](oidc.md)).

**Kura speaks plain HTTP.** `api` exposes an HTTP port. TLS, public hostnames and certificates belong to the reverse proxy in front of it (Traefik, Caddy, nginx…).

**One origin for the browser.** The browser always talks to a single hostname, for example `https://photos.example.com`, and the proxy forwards everything to `api`, which serves both the SPA and `/api`. Same origin means no CORS and simple cookies. Any other hostname (such as an internal one for the backend) is only seen by proxies. Profile C adds at most a second address for the home network (`lan_url`).

**Profile A: single machine**

```mermaid
flowchart LR
    browser["Browser / CLI"] -->|"HTTPS<br/>photos.example.com"| proxy
    subgraph M1["Homelab"]
        proxy["Reverse proxy<br/>(TLS)"] -->|HTTP| api["api<br/>(SPA + /api)"]
        workers["codec"] -->|internal HTTP| api
        api --- data[("SQLite · /data")]
    end
```
- The proxy decides whether the instance is private (LAN or tailnet only) or public. Kura does not change either way.

**Profile B: two machines** (1.0)

```mermaid
flowchart LR
    browser["Browser / CLI"] -->|"HTTPS<br/>photos.example.com"| proxy1
    subgraph M1["Machine 1 (VPS)"]
        proxy1["Reverse proxy<br/>(TLS)"]
    end
    subgraph M2["Machine 2 (isolated homelab)"]
        proxy2["Homelab proxy (optional)<br/>photos.proxy.example.com"] --> api["api<br/>(SPA + /api)"]
        workers["codec"] -->|internal HTTP| api
        api --- data[("SQLite · /data")]
    end
    proxy1 -->|"HTTP over Tailscale"| proxy2
```
- The database, storage and workers stay on the backend node. The frontend node only runs the proxy (plus `edge` if it caches media).
- Both machines join a Tailscale network. Tailscale traverses NAT, so the homelab needs no inbound ports. Plain WireGuard (or a self-hosted Headscale) works the same way.
- Without `edge` (planned) the VPS runs nothing from Kura: its existing proxy gets one rule that forwards every request either straight to `api`'s port on the homelab's Tailscale IP, or to a homelab proxy with an internal hostname (for example `photos.proxy.example.com`, resolving to the homelab's Tailscale IP). The browser never uses that hostname.

**Profile C: one machine, plain HTTP**

```mermaid
flowchart LR
    home["Browser / CLI at home"] -->|"HTTP<br/>lan_url (192.168.1.10)"| api
    away["Browser / CLI away"] -->|"HTTP inside Tailscale<br/>public_url (100.x.y.z)"| api
    subgraph M1["Homelab"]
        api["api<br/>(SPA + /api)"]
        workers["codec"] -->|internal HTTP| api
        api --- data[("SQLite · /data")]
    end
```
- No reverse proxy and no TLS: `public_url` is `http://` and not loopback (`localhost`, a `.localhost` name, `127.0.0.0/8` or `[::1]`). Every Profile C rule follows from that, whatever the topology, so a Profile A proxy without TLS counts as Profile C too. That setup is discouraged: with `trusted_proxies` empty (below), every client has the proxy's IP, and one client's wrong passwords lock the others out. Either the proxy holds a certificate or `api` is published directly. Profile A stays the recommended setup; `tailscale serve` gives HTTPS with no proxy to maintain, which makes it a Profile A.
- **Two addresses at most**: `public_url` is the Tailscale address, reachable from anywhere in the tailnet and used in every URL Kura shows (public links included), and the optional `lan_url` (`kura.toml`, [configuration](configuration.md#kuratoml)) is the address on the home network. `lan_url` is only for Profile C: it must be `http://` and differ from `public_url`, and may use another port; `api` refuses to start otherwise. Both pass the `Origin` check. Cookies belong to a host, so each address has its own session: the user signs in once on each, and both appear under devices and keys. Away from home only Tailscale works: the LAN address is not reachable, and `api` refuses everything else (below).
- **Hosts**: each address is a private or Tailscale IP (`192.168.1.10`, `100.x.y.z`), a single-label name (`http://kura:8080`) or a `.local` name; `api` refuses to start on anything else, `localhost` as `lan_url` included, since no other device can open it. Chrome asks before opening `http://` public hostnames, including `*.ts.net`, and exempts these ([Chromium](https://chromium.googlesource.com/chromium/src/+/main/docs/security/ask-before-http/ask-before-http-adoption-guide.md)).
- **Trusted networks only**: `api` closes, before reading a byte, every connection whose peer address is not loopback, private (`10/8`, `172.16/12`, `192.168/16`), link-local (`169.254/16`) or Tailscale (`100.64.0.0/10`), and logs a warning with that address, so the owner learns that the port is open or why a device cannot connect. A port forwarded on the router by mistake, or by UPnP, then never receives a password, a session or a key in clear from the internet. It is a safety net, not the boundary: Docker's userland proxy (Docker Desktop, rootless Docker) shows every client as the bridge's private address, and so does a port published on every address, since Docker then also listens on IPv6 and forwards it to the IPv4 container. So the Compose file publishes the port only on the LAN IPv4 and the Tailscale IPv4 (`ports: ["192.168.1.10:8080:8080", "100.x.y.z:8080:8080"]`): `KURA_BIND_IP` in `.env` is one address, and the optional `compose.lan.yaml`, turned on with `COMPOSE_FILE` in `.env`, adds the second one, `KURA_LAN_IP`, on the same `KURA_PORT`. Docker does not start a container whose address the machine does not have yet, as can happen with Tailscale after a reboot, so the docs have the owner allow it (`net.ipv4.ip_nonlocal_bind`). The docs name the setups where the filter cannot see the real client.
- **No proxy, no forwarded headers**: `trusted_proxies` must be empty, and `api` refuses to start otherwise, so a LAN client cannot claim another IP to get around the [failed sign-in](accounts.md#failed-sign-ins) locks.
- **OIDC is refused** (1.0): `api` does not start with `[[oidc]]` providers, since the authorization code and the session would travel in clear and most providers refuse an `http://` redirect URI ([oidc](oidc.md#providers)).
- **What travels in clear**: on the LAN, passwords (sign-in, setup, changes and every re-authentication), the setup code, session cookies, API keys, public link tokens, originals with their location and the SPA itself, which anyone on the network could read or alter. Inside Tailscale, WireGuard encrypts all of it, but the browser still treats the page as insecure.
- **Other apps on the same address**: browsers keep cookies per host, not per port, so every app on that IP (`:3000`, `:8096`…) receives Kura's session cookie and can plant one of its own, which would sign the browser into another account where uploads would land. An address reused by another container or device also receives the cookies browsers kept for it. Do not run untrusted apps on Kura's IP, or give Kura its own name (`http://kura:8080`, `kura.local`), which gets its own cookies even on a shared IP.
- **What does not work without HTTPS** ([security](security.md#profile-c-plain-http)):
  - `Clear-Site-Data` is ignored, so logging out does not clear cached thumbnails and previews from a shared computer.
  - Browsers speak only HTTP/1.1 without TLS, six connections per host shared by uploads, thumbnails, video and events: hidden tabs already close their stream ([events](events.md#in-the-web)), and the web uploads fewer files at once ([frontend-grid](frontend-grid.md)).
  - Clipboard, `crypto.subtle`, `crypto.randomUUID` and service workers need a secure context; the web works without them ([frontend](frontend.md)).
  - Browsers mark the login as not secure, some password managers do not fill it, and downloads may show a warning.
  - The installable PWA and the E2EE library (planned) need HTTPS; how the planned Android app treats Profile C is decided with its design ([roadmap](roadmap.md)).

**Rules for every profile**
- `api` serves the SPA: the build is copied into the `api` image (multi-stage Docker build), at `web_dir` ([configuration](configuration.md#kuratoml)), and served with tower-http `ServeDir`. Without a build there, `api` logs a warning at start and answers those paths with `404`. Paths outside `/api` and `/health` that match no file fall back to `index.html` for client-side routes, except under `/assets/`, where a missing file is a `404`: a page must never receive HTML in place of a script. Hashed assets carry `Cache-Control: public, max-age=31536000, immutable`, and `index.html` and every other file carry `no-cache`, so a new release is picked up on the next load and the bundle otherwise never crosses the network twice. The SPA build stage also writes a `.br` and a `.gz` copy of each file (`brotli`, `gzip -k`), which `ServeDir` sends to browsers that accept them.
- `api` compresses its own JSON responses (tower-http `CompressionLayer`, gzip, only on the JSON API routes and above 1 KiB; never media, ZIP downloads, SSE or the responses that carry secrets, `/auth/*`, `/tokens` and `/links`, so no compression side channel can reach a token): Profile C has no proxy, proxies do not compress JSON unless configured to, and a month of thousands of assets is megabytes of repetitive JSON.
- The SPA only talks to `/api` (relative path, same origin).
- `api`'s public port listens only on IPv4 (the worker API is a Unix socket); Kura does not serve over IPv6. In profiles A and B the proxy may accept clients over IPv6 and passes their address in `X-Forwarded-For`, so the per-IP limits still group IPv6 client addresses ([failed sign-ins](accounts.md#failed-sign-ins)).
- Media URLs, caching, `ETag`s and the order of checks on media routes are in [media](media.md).
- Authentication uses one kind of credential, a token ([accounts](accounts.md)): the web carries it in a session cookie, the CLI as an API key in `Authorization: Bearer`.
- Every proxy on the path needs a long read timeout so large uploads are not cut off (Traefik: `respondingTimeouts.readTimeout`, 60 s by default). In profile B that means both proxies. Likewise no proxy may cap the total time of a response, since a ZIP download (1.0) can stream for a long time.
- **Backups**: back up all of `/data`. It can be copied while `api` runs: originals appear whole and never change, and `db/backups/kura-latest.sqlite` is a consistent copy of the DB from the last daily pass that wrote it ([maintenance](maintenance.md#daily-db-copy)). A copy of `db/kura.sqlite` and its `-wal` file taken while `api` writes can be corrupt or miss recent changes, so a live backup restores from `kura-latest.sqlite`, losing what changed after that pass; a backup taken with `api` stopped (`docker compose stop api`) holds the current DB as well.
  - To restore, with `api` stopped, put the copy in place as `db/kura.sqlite` and remove `kura.sqlite-wal` and `kura.sqlite-shm`. Originals uploaded after that copy have no row; the integrity check (1.0) lists them. Restoring from the admin panel is [planned](roadmap.md#in-the-roadmap).
  - The backup of a [deleted user](deletion.md#deleting-a-user) is in `/data/exports/<user id>-<date>/` as `api` sees it, which is `./data/exports/…` next to the example `compose.yaml`. Its originals take no extra space until the user's are purged; deleting the folder frees it.

**Container images**

One Dockerfile, `deploy/backend/Dockerfile`, builds every image, a target each, and the files of `kura-cli`'s release in another ([CLI](cli.md#distribution)). The Rust toolchain is the one `rust-toolchain.toml` pins, whatever the version of the base image.

Each release publishes `ghcr.io/nowux/kura-api` and `ghcr.io/nowux/kura-codec`, tagged as the release in git (`v0.1.0`), which must be the version of the code. They are the very images CI tested. A published tag is never changed and there is no `latest`. `compose.yaml` pulls both at one version, `KURA_VERSION` in `.env`, since `api` and `codec` are always the same release; `.env` holds only what Compose needs (that version, where the port is published and which Compose files apply). `compose.build.yaml`, on top of it, builds them from the source instead: for development, the tests and a modified Kura. The deployment needs only the `deploy/backend` folder.

Every image is glibc-based on Debian 13 (trixie). No Alpine: musl's allocator is markedly slower under multi-threaded allocation and a Rust allocator swap only fixes Rust code, Debian packages libvips, libheif and ffmpeg for `codec`, and ONNX Runtime and OpenVINO only support glibc officially, so `ai` would need glibc anyway. One base family for all images, each published for amd64. Every push runs the whole Compose test suite against them, and a release publishes those same images only when it passed. Images for arm64 (single-board computers and ARM servers), under the same tag and with the same tests on native runners, are (planned).

| Image | Build stage | Runtime base | Why |
|---|---|---|---|
| `api` | `rust:*-trixie` | `gcr.io/distroless/cc-debian13`, nonroot | Only glibc and CA certificates: no shell or package manager. sqlx bundles SQLite into the binary. Also carries the SPA build |
| `codec` | `rust:*-trixie` | `debian:trixie-slim` + libvips (with libheif and its plugins, each installed by name: aom to encode AVIF and, from 1.0, dav1d to decode it and libde265 for HEIC; keeping only `vips-heif.so` under `vips-modules-*`) + ffmpeg | Needs the C libraries and the ffmpeg/ffprobe binaries. Trixie ships libvips ≥ 8.16 and ffmpeg 7.1 |
| `ai` (planned) | `rust:*-trixie` | `debian:trixie-slim` | ONNX Runtime and OpenVINO need glibc |
| `edge` (planned) | `rust:*-trixie` | `gcr.io/distroless/cc-debian13`, nonroot | Same as `api` |
| SPA build | `node:*-alpine` | — | Build-only stage; its static output is copied into the `api` image, so musl does not matter here |

- Distroless has no shell or `curl`, so `api`'s Docker healthcheck is a subcommand of the binary itself (`api healthcheck`, which calls its own `/health`). The owner's password recovery is another one (`api reset-owner-password`, [accounts](accounts.md#owner-and-setup)).
- `codec` takes Debian's `ffmpeg` package, although it pulls many dependencies and prebuilt static `ffmpeg`/`ffprobe` builds are smaller: they bundle dozens of libraries without their notices, which every artifact must carry ([licensing](licensing.md)), and Debian's package gets its security fixes with each rebuild.
- **Container hardening** (MVP), since `codec` decodes untrusted files with C libraries and is the service most exposed to an exploit:
  - `codec` runs with `network_mode: none`: it has no network at all, so a compromised `codec` has no channel to send files out and cannot reach `api`'s public port, where it could sign in with its attacker's own key and upload other users' originals into that library. It reaches the worker API only through `api`'s Unix socket (`[workers] socket`, [configuration](configuration.md#kuratoml)) in a small `tmpfs` volume (`size=1m,uid=65532,gid=65532,mode=0700`, owned by the shared uid) that `api` mounts read-write and every worker read-only, so it gives `codec` no disk to write to or fill, and no worker can replace the socket with one of its own (connecting to a socket works on a read-only mount). `api` removes a stale socket with `unlink` and creates the new one under a `umask` that leaves it mode `0600`, never changing it by path afterwards, so only the shared uid can open it.
  - Every Kura container gets `cap_drop: [ALL]`, `no-new-privileges` and a read-only root filesystem (`codec` adds a 256 MiB `tmpfs` for `/tmp`, where each job gets its own `TMPDIR`, removed when the job ends or is killed; a video's frame waits there for its decoder, at most 128 MiB, and four real 8K frames at once take 213 MiB; a larger frame fails its own job before it is written, and when crafted frames fill what is left, another job writing its frame at that moment loses an attempt and runs again). Core dumps are disabled (`ulimits: core: 0`), so a crashing decoder never fills a disk with them.
  - `codec` has a memory limit, 4 GiB (four 200 MP photos at once take 2.8, or up to 1.8 each in AVIF (1.0), and four 8K videos about 2; only several of the costliest kinds at once go past it), with no swap on top of it, so a file that exhausts memory ends a child process of `codec`, normally its own ([architecture](architecture.md#instances-and-concurrency)), never the host or `api`.
- Every Kura container runs as the **same non-root uid/gid** (65532 by default, distroless's `nonroot`; configurable with `user:` in Compose). `codec` must be able to read the originals `api` writes; only `api` writes to `/data`. The owner creates the data folder and `library/` inside it, and gives them to that uid, before the first start, since Docker would create them as root.
