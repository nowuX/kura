<h1><img src="assets/lockup.svg" height="72" alt="kura"></h1>

High performance self-hosted photo and video management solution, written in Rust.

> [!WARNING]
> Kura is in development: features and settings can still change. Keep a backup of your photos and videos.

**Status:** beta, phase 0.7. One person or a family can upload, browse and organize their photos and videos.

## What it does

- Uploads from the web, or from a terminal with [kura-cli](cli/README.md), which can also keep a folder uploaded.
- A timeline by date, with a viewer for photos and videos.
- Albums, favorites, archive and trash.
- Several users, each with their own library, and an admin panel.
- Runs behind your reverse proxy, or without one at home and over Tailscale.
- In English and Spanish, on computers and phones.

Not yet: search and sharing. The [roadmap](design/roadmap.md) says when each one comes.

## Install

With Docker Compose, on Linux x86_64: [deploy/backend](deploy/backend/README.md).

## Documentation

- [Specification](design/README.md): how Kura works and why.
- [Releases](https://github.com/nowuX/kura/releases): what changed in each version.

## License

[AGPL-3.0-or-later](LICENSE).

Created in [T3 Code](https://t3.codes).
