# kura-cli

Uploads photos and videos to a Kura server from a terminal or a script: only the ones it lacks,
so running it again is how an upload goes on.

## Install

On Linux x86_64, the only system supported for now. The binary needs nothing else installed:

```sh
version=v0.5.1
name="kura-cli-${version}-x86_64-unknown-linux-musl"
url="https://github.com/nowuX/kura/releases/download/${version}/${name}.tar.gz"
curl -fL --remote-name-all "${url}" "${url}.sha256"
sha256sum --check "${name}.tar.gz.sha256"
tar -xzf "${name}.tar.gz"
install -D "${name}/kura-cli" ~/.local/bin/kura-cli
```

`~/.local/bin` must be in the `PATH`. To upgrade, do the same with the new version. It
warns when the server is older than it, since something may then be missing.

Or build it, with Rust 1.100 or newer and a C compiler:

```sh
cargo install --locked --git https://github.com/nowuX/kura --tag v0.5.1 kura-cli
```

## Sign in

```sh
kura-cli login https://photos.example.com
```

It asks for your user name and password, and keeps an API key of its own, never the password, in
`~/.config/kura-cli/config.toml`. The key is in the web too, in your account, named after this
machine. With `--key` it asks for an API key created there instead.

`kura-cli status` shows the server and who is signed in, and `kura-cli logout` revokes the key and
deletes it from this machine.

A script can use an API key created in the web, without signing in: set both `KURA_URL` and
`KURA_API_KEY`.

## Upload

```sh
kura-cli upload ~/Pictures --recursive
```

| Option | What it does |
|---|---|
| `--recursive` | Also the folders inside each folder |
| `--album <name>` | Adds the files to that album of yours too, and creates it if there is none |
| `--ignore <glob>` | Leaves out what matches, such as `'*.png'`; can be repeated |
| `--dry-run` | Says what it would upload, and uploads nothing |
| `--concurrency <n>` | How many files at once, 8 if unset |

Hidden files, links and formats Kura does not support are left out. It ends with `0` when all went
well and with `1` when a file failed; what is already on the server is no failure.

## Keep a folder uploaded

```sh
kura-cli upload ~/Pictures --recursive --watch
```

It uploads what is there, and then what arrives or changes, until Ctrl-C. While the server is down
or full, it waits. What is deleted from the folder stays on the server. On a network share add
`--poll 60`, to look at it every 60 seconds: the system does not tell what other machines change.

To have it always running, sign in, and save this as `~/.config/systemd/user/kura-cli.service`, with
your folder:

```ini
[Unit]
Description=Upload new photos and videos to Kura

[Service]
ExecStart=%h/.local/bin/kura-cli upload %h/Pictures --recursive --watch
# It ends when the folder goes away, such as a disk that is unplugged: until it is back, this
# tries again every minute.
Restart=on-failure
RestartSec=60
# Except when the line above has a mistake.
RestartPreventExitStatus=2

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now kura-cli
journalctl --user --unit kura-cli --follow
```

It then runs while you are signed in to this machine. To run it from boot, on a server or a NAS:
`loginctl enable-linger`.

## Licenses

AGPL-3.0-or-later. The archive has the license, and the ones of what the binary includes: its
dependencies (`THIRD-PARTY-LICENSES`), Rust's standard library and musl.
