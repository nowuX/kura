# Deploying Kura

One machine with Docker (Compose 2.24 or newer, Docker 25 or newer). `api` serves the web and
the API on one HTTP port; `codec` makes the thumbnails and previews, with no network at all.

Browsers reach it in one of two ways:

- **Behind your own [reverse proxy](#reverse-proxy)**, which holds the certificate. Recommended,
  and the only way to open Kura to the internet.
- **[Without a proxy](#without-a-proxy)**, over plain HTTP, only at home and over Tailscale. It needs
  no domain, but at home nothing is encrypted.

## Set up

Only this folder is needed, not the whole repository:

```sh
mkdir kura && cd kura
curl -fsSL https://github.com/nowuX/kura/archive/refs/tags/v0.6.0.tar.gz \
  | tar -xz --strip-components=3 kura-0.6.0/deploy/backend
cp example.env .env
cp api/kura.example.toml api/kura.toml
cp codec/kura.example.toml codec/kura.toml
mkdir -p data/library secrets
chmod 700 data
(umask 077 && openssl rand -hex 32 > secrets/codec_token)
sudo chown -R 65532:65532 data secrets/codec_token
```

Then edit:

- `api/kura.toml`: `public_url`, and `trusted_proxies` for [a proxy](#reverse-proxy), or `lan_url`
  [without one](#without-a-proxy).
- `codec/kura.toml`: `concurrency`, or remove that line for the default.
- `.env`: where the port is published, if not on this machine only. Without a proxy, it must be set.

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

From 0.5 or older, an instance whose `public_url` is `http://` has [changes to
make](#upgrading-an-instance-on-plain-http) first.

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

## Without a proxy

Kura then runs over plain HTTP, on one or two addresses of this machine. Set up as above, with:

| Kura is used | `api/kura.toml` | `.env` |
|---|---|---|
| At home | `public_url = "http://192.168.1.10:8080"` | `KURA_BIND_IP=192.168.1.10` |
| Over Tailscale, at home too | `public_url = "http://100.x.y.z:8080"` | `KURA_BIND_IP=100.x.y.z` |
| At home, and over Tailscale when away | `public_url = "http://100.x.y.z:8080"`<br>`lan_url = "http://192.168.1.10:8080"` | `KURA_BIND_IP=100.x.y.z`<br>`KURA_LAN_IP=192.168.1.10`<br>`COMPOSE_FILE=compose.yaml:compose.lan.yaml` |

- Put this machine's own addresses: `192.168.1.10` stands for the one on the home network, which
  the router should keep fixed for it, and `100.x.y.z` for the one `tailscale ip -4` prints.
- **Remove `trusted_proxies`** from `api/kura.toml`: `api` does not start with it.
- Open Kura at exactly those addresses, port included: any other gets an error (`421`). Another
  port is `KURA_PORT`, for both addresses, and in the URLs too.
- A name works in place of an IP in the URLs, if your devices find this machine by it: one
  without dots (`http://kura:8080`, for example the machine's name in Tailscale) or a `.local`
  one. `.env` always takes the IPs. Other names, `*.ts.net` included, need HTTPS.
- With two addresses, each has its own session: sign in once on each. Both are listed in your
  account.

Docker does not start `api` if the machine does not have the address yet, as can happen with
Tailscale's after a reboot. This lets it start before the address is there:

```sh
echo net.ipv4.ip_nonlocal_bind=1 | sudo tee /etc/sysctl.d/90-kura.conf
sudo sysctl --system
```

### What anyone on the home network can see

Tailscale encrypts what goes through it. On the home network everything travels in clear:
passwords, the setup code, sessions, API keys, and the photos and videos with their location.
Anyone on that network could read it, or change the web itself on its way. Use it only on a
network whose people and devices you trust; otherwise publish the Tailscale address alone.

### Never open the port to the internet

Do not forward it on the router. As a safety net, `api` closes every connection from outside
home networks and Tailscale, and logs a warning with its address. It cannot tell when something
in between hides the real client:

- Docker Desktop, rootless Docker, or Docker with its firewall rules turned off
  (`"iptables": false`).
- The port published on every address (`KURA_BIND_IP=0.0.0.0`): Docker also takes IPv6
  connections, and they reach `api` as its own.
- Whatever connects on the client's behalf: a proxy, a tunnel, an SSH forward, a VPN or a
  Tailscale subnet router, or a router that replaces the client's address when it forwards a
  port.

There, a client from the internet looks like one at home, and all of them look like one, so one
person's failed sign-ins lock everyone. To check, open Kura from another device: the `client=`
of its requests in `docker compose logs api` must be that device's address (over Tailscale, its
Tailscale one).

### Other apps on the same address

Browsers keep cookies per host, whatever the port, so every app on Kura's IP (`:3000`, `:8096`…)
receives its session cookie, and can replace it with one of another account, where your uploads
would then go. Do not run apps you do not trust on that IP, or open Kura by a name only it uses
(`http://kura:8080`, `http://kura.local:8080`), which has its own cookies. If the IP later goes
to another device, that one receives the cookies browsers still keep for it.

### What does not work without HTTPS

- Logging out does not clear the thumbnails and previews the browser kept: on a shared computer,
  use a private window or clear its data.
- Browsers open six connections at most, shared by uploads, photos and videos, so the web
  uploads fewer files at once.
- Browsers mark the page as not secure, some password managers do not fill the password, and
  downloads may show a warning.

`tailscale serve --bg 8080` takes all of this away, with no domain, if every device that uses Kura
has Tailscale: it is a proxy with its own certificate, on this machine and outside Docker.
`public_url` is then the `https://….ts.net` address it prints, `trusted_proxies` is
`["172.16.57.1"]`, and `.env` keeps its defaults.

### Upgrading an instance on plain HTTP

Until 0.5, `api` took any `http://` address. Before changing `KURA_VERSION`, check in
`api/kura.toml` and `.env`:

- `public_url` with a public name, `*.ts.net` included, or a public IP: `api` no longer starts.
  Use an address of the table above, or HTTPS. After a change of host, everyone signs in again.
- `trusted_proxies`, which the example file has: remove it, or `api` does not start. If there is
  a proxy, give it a certificate and make `public_url` its `https://` address.
- Any other address you open Kura at stops working: it must be `public_url` or `lan_url`. The
  second one needs [`compose.lan.yaml`](compose.lan.yaml), new in 0.6, next to `compose.yaml`.
- `KURA_BIND_IP=0.0.0.0`: set the address of the machine instead.

If `api` does not start, `docker compose logs api` names the key and what to change.
`http://localhost` stays as it was.

## Build from source

In `deploy/backend` of a checkout of the repository, set up as above without the download,
and add this line to `.env`, which builds the images instead of pulling them:

```sh
COMPOSE_FILE=compose.yaml:compose.build.yaml
```

If `.env` already has a `COMPOSE_FILE`, add `:compose.build.yaml` to it instead: of two lines, only
the last one counts.

A modified Kura that others use must link to its own source: add `KURA_SOURCE_URL=https://…`.
To take the current Debian packages in `codec`, `docker compose build --no-cache` and then
`docker compose up --detach`.

## Licenses

Each image has the licenses of what it includes in `/usr/share/doc/kura`: Kura's, its
dependencies' (`THIRD-PARTY-LICENSES`) and Rust's standard library's. Debian packages (in
`codec`: libvips, ffmpeg and their libraries) have theirs in `/usr/share/doc/<package>/copyright`,
and their source is at [snapshot.debian.org](https://snapshot.debian.org/).
