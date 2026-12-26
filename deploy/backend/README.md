# Deploying Kura

One machine with Docker (Compose 2.24 or newer, Docker 25 or newer), behind your own
reverse proxy, which holds the certificate. `api` serves the web and the API on one HTTP
port; `codec` makes the thumbnails and previews, with no network at all.

## Set up

Only this folder is needed, not the whole repository:

```sh
mkdir kura && cd kura
curl -fsSL https://github.com/nowuX/kura/archive/refs/tags/v0.5.1.tar.gz \
  | tar -xz --strip-components=3 kura-0.5.1/deploy/backend
cp example.env .env
cp api/kura.example.toml api/kura.toml
cp codec/kura.example.toml codec/kura.toml
mkdir -p data/library secrets
chmod 700 data
(umask 077 && openssl rand -hex 32 > secrets/codec_token)
sudo chown -R 65532:65532 data secrets/codec_token
```

Then edit:

- `api/kura.toml`: `public_url`, and `trusted_proxies` ([below](#reverse-proxy)).
- `codec/kura.toml`: `concurrency`, or remove that line for the default.
- `.env`: where the port is published, if not on this machine only.

And start it. The log has the setup code and the address to open:

```sh
docker compose up --detach
docker compose logs api
```

- `data/` must be on a local disk: the database refuses a network share. To keep it
  elsewhere, change `./data` in both services of `compose.yaml`; `library/`, `staging/`,
  `derived/` and `exports/` must stay in the same filesystem, none of them a mount of its own.
- A forgotten owner password: `docker compose exec api api reset-owner-password`.

## Upgrade

Change `KURA_VERSION` in `.env`, then `docker compose up --detach`. The database is migrated
at start, after a snapshot in `data/db/backups/`; downgrades are not supported. The images
are never changed after their release: security fixes come with the next one.

## Back up

Back up all of `data/`, copied with `sudo`. It can be copied while Kura runs: originals never
change once written, and every day `api` writes a whole, consistent copy of the database to
`data/db/backups/kura-latest.sqlite`. The log warns when a day's copy is skipped because it would
leave less than `min_free_space` free; the previous copy stays. The database itself
(`data/db/kura.sqlite` and its `-wal` file) can be corrupt in a copy taken while `api` writes,
so a backup taken that way restores from `kura-latest.sqlite` and loses what changed after it.
A backup taken with Kura stopped (`docker compose stop`, then `docker compose start`) holds the
current database as well.

To restore a backup taken while Kura ran, put `data/` back, then put the daily copy in place of
the database with `api` stopped:

```sh
docker compose stop api
sudo cp -p data/db/backups/kura-latest.sqlite data/db/kura.sqlite
sudo rm -f data/db/kura.sqlite-wal data/db/kura.sqlite-shm
docker compose start api
```

Originals uploaded after that copy have no row in it, and Kura does not show them.

## Backups of deleted users

Deleting a user with a backup leaves it in `data/exports/<user id>-<date>/`, which the web and
the log show as `/data/exports/…`: their originals in `library/`, and `user.json` with their
albums, favorites and dates. `user.json` is written last, so without it the backup is not
complete. One that fails, for example with the disk full, is tried again every minute, and until
it is complete nothing of the user is deleted; `docker compose logs api` says why.

Kura never reads or deletes a backup. While it is there, the user's photos and videos still take
their space. To free it, once the user is gone from the list of users, copy the folder elsewhere if
you want to keep it, and delete it:

```sh
sudo ls data/exports
sudo rm -r data/exports/<user id>-<date>
```

## Reverse proxy

Examples to copy: [Caddy](proxy/Caddyfile), [Traefik](proxy/traefik.yml) and
[nginx](proxy/nginx.conf). Any other proxy needs the same:

- **Forward everything** on one host name to `api`, over plain HTTP.
- **Uploads without a short limit**: no maximum body size, and a long read timeout. No limit
  on the total time of a response either.
- **HTTP/2** to the browser, so many open tabs never run out of connections.
- **Events as they come**: never buffer or compress `/api/v1/events`, and let it stay open
  with 30 s between messages. Cloudflare quick tunnels (`trycloudflare.com`) do not carry
  it, so the web would not update by itself; use a named tunnel or another proxy.
- **A rate limit on `/api/v1/auth/login`**. Caddy has none of its own:
  [caddy-ratelimit](https://github.com/mholt/caddy-ratelimit) adds it.
- **`X-Forwarded-For`** with the client's address, and `X-Forwarded-Proto`.

`trusted_proxies` lists the address `api` sees each proxy at. **A wrong value makes every
client look like the proxy, so one person's failed sign-ins would lock everyone.** Check it:
the `client=` of each request in `docker compose logs api` must be the device that made it.

| The proxy is | It forwards to | `trusted_proxies` |
|---|---|---|
| On this machine, outside Docker | `http://127.0.0.1:8080` | `["172.16.57.1"]`, the gateway of the subnet in `compose.yaml` |
| A container on this machine | `http://kura-api-1:8080`, joining the network `kura_default` with the fixed address `172.16.57.10` | `["172.16.57.10"]` |
| On another machine | `http://<LAN or Tailscale IP>:8080`, set as `KURA_BIND_IP` | The other machine's address |

With a chain of proxies, list every one of them. For a proxy in a container, add to its own
Compose file:

```yaml
services:
  proxy:
    networks:
      kura_default:
        ipv4_address: 172.16.57.10

networks:
  kura_default:
    external: true
```

Never publish the port on every address (`KURA_BIND_IP=0.0.0.0`): Docker would open it past the
machine's firewall.

## Build from source

In `deploy/backend` of a checkout of the repository, set up as above without the download,
and add this line to `.env`, which builds the images instead of pulling them:

```sh
COMPOSE_FILE=compose.yaml:compose.build.yaml
```

A modified Kura that others use must link to its own source: add `KURA_SOURCE_URL=https://…`.
To take the current Debian packages in `codec`, `docker compose build --no-cache` and then
`docker compose up --detach`.

## Licenses

Each image has the licenses of what it includes in `/usr/share/doc/kura`: Kura's, its
dependencies' (`THIRD-PARTY-LICENSES`) and Rust's standard library's. Debian packages (in
`codec`: libvips, ffmpeg and their libraries) have theirs in `/usr/share/doc/<package>/copyright`,
and their source is at [snapshot.debian.org](https://snapshot.debian.org/).
