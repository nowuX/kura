# AGENTS.md

Kura: self-hosted photo and video manager in Rust (AGPL-3.0-or-later). `design/` is the
product: the code implements it, phase by phase (see `design/roadmap.md`).

## Read first
- `design/README.md`: principles and the map of fragments. Read it, then only the
  fragments in `design/` your task needs. The spec is the source of truth:
  if code and spec disagree, the spec wins until it is changed on purpose.
- `design/roadmap.md`: phases (alpha 0.1 to 0.6 with the MVP, beta 0.7 to 1.0, In the
  roadmap, Not on the roadmap).

## Layout
- Cargo workspace at the root: `backend/common` (lib; its default
  feature `server` is what the CLI leaves out), `backend/api` and
  `backend/codec` (binaries `api` and `codec`), and `cli` (binary `kura-cli`, the client).
- `frontend/spa`: Vite + React + TypeScript, managed with pnpm.
- `deploy/backend`: the Dockerfile of the images and of the released `kura-cli`, Compose (`compose.build.yaml` builds from here,
  `compose.lan.yaml` adds a second address without a proxy), example configs, proxy examples and
  how to deploy (`README.md`).
- Pinned toolchains: `rust-toolchain.toml` (Rust 1.100.1), `frontend/spa/.node-version`
  and `packageManager` in `frontend/spa/package.json`.

## Commands
Run from the repo root; CI (`.github/workflows/ci.yml`) runs the same ones. A `v*` tag runs them
too, publishes the images and drafts the release with `kura-cli` (`.github/workflows/release.yml`).
- Rust format: `cargo fmt --all` (CI: `cargo fmt --all --check`)
- Rust lint: `cargo clippy --workspace --all-targets --locked -- -D warnings`, and the CLI alone, since the
  workspace turns on the `server` feature it goes without: `cargo clippy -p kura-cli --all-targets --locked -- -D warnings`
- Rust test: `cargo deny check licenses advisories && backend/licenses/notices.sh && cargo test --workspace --locked`
  (cargo-deny 0.22.2: `cargo install --locked cargo-deny@0.22.2`; config in `.cargo/deny.toml`)
- `backend/licenses/notices.sh` writes the gitignored `THIRD-PARTY-LICENSES` of `api`, `codec` and `kura-cli`, and needs network
  (cargo-about 0.9.3: `cargo install --locked cargo-about@0.9.3 --features cli`; config in `backend/licenses/about.toml`).
  The SPA's comes from its build (`frontend/spa/scripts/notices.ts`)
- `codec` links libvips 8.15 or newer, built with lcms2, and libheif with aom to encode AVIF, dav1d
  to decode it and libde265 to decode HEIC, and runs `ffprobe` and `ffmpeg` from the `PATH` for videos, so its build and tests need the
  development files and ffmpeg (Debian and Ubuntu: `libvips-dev libheif-plugin-aomenc
  libheif-plugin-dav1d libheif-plugin-libde265 ffmpeg`; Arch: `libvips libheif aom dav1d libde265 ffmpeg`)
- `kura-cli`'s tests of signing in run it inside util-linux's `script`, for a terminal (Linux only)
- Rust fuzz, part of the tests (a bounded run of the metadata reader, seeded with
  `backend/common/tests/fixtures` and the `videos`, `heif` and `refused` folders of `backend/common/tests/corpus`), from `backend/common`:
  `mkdir -p fuzz/corpus/read_metadata && cargo +nightly-2026-11-26 fuzz run --target x86_64-unknown-linux-gnu read_metadata fuzz/corpus/read_metadata tests/fixtures tests/corpus/videos tests/corpus/heif tests/corpus/refused -- -max_total_time=60 -timeout=5 -rss_limit_mb=1024 -malloc_limit_mb=64 -max_len=131072`
  (`rustup toolchain install nightly-2026-11-26 --profile minimal`; cargo-fuzz 0.13.2:
  `cargo install --locked cargo-fuzz@0.13.2`)
- Test corpus: every test photo and video is generated, never real, and committed (the fuzz
  seeds in `backend/common/tests/fixtures/`, `corpus/videos/`, `corpus/heif/` and, for the HEIC and AVIF files
  an upload is refused for, `corpus/refused/`, each within `-max_len`;
  bigger photos in `corpus/large/`). After changing a case, regenerate with
  `python3 backend/common/tests/corpus/generate.py` (needs `vips`, `exiftool`, `ffmpeg` and
  libheif's `heif-enc` with x265 and aom)
- OpenAPI document: `backend/api/openapi.json` is generated from the code and committed;
  a test fails when it is stale. Regenerate: `UPDATE_OPENAPI=1 cargo test -p api --test http`
- SQL offline data: `.sqlx/` is committed and every build uses it (`SQLX_OFFLINE` in
  `.cargo/config.toml`); CI checks it is current. After changing a query or a migration,
  from the repo root (sqlx-cli 0.9.1:
  `cargo install --locked sqlx-cli@0.9.1 --no-default-features --features sqlite`):
  `mkdir -p target/sqlx-dev && rm -f target/sqlx-dev/dev.sqlite && export DATABASE_URL=sqlite://$PWD/target/sqlx-dev/dev.sqlite && cargo sqlx database create && cargo sqlx migrate run --source backend/api/migrations && cargo sqlx prepare --workspace`
- SPA install: `pnpm -C frontend/spa install --frozen-lockfile`
- SPA format and lint: `pnpm -C frontend/spa format` (CI: `pnpm -C frontend/spa lint`)
- SPA API client: `src/api` is gitignored and generated from `backend/api/openapi.json`; `dev`, `test`
  and `build` do it first, alone it is `pnpm -C frontend/spa generate`
- SPA test: `pnpm -C frontend/spa test` (the license check, then Vitest)
- SPA build: `pnpm -C frontend/spa build` (Vite first: it compiles `messages/` into the gitignored
  `src/paraglide`, which the type check needs)
- End-to-end tests (Playwright, against `api` and `codec` built here, each test with its own
  instance): `pnpm -C frontend/spa e2e` (once: `pnpm -C frontend/spa exec playwright install --only-shell chromium`)
- Exit tests of each phase (`e2e/*.exit.ts`), against the images in the Compose stack, with the
  released `kura-cli`, from `target/kura-cli`; it builds both first: `pnpm -C frontend/spa e2e:compose` (Profile C takes two private or Tailscale IPv4 addresses of
  this machine; Docker's own bridge counts)
- Both suites stay minimal: the exit tests the roadmap names, and beside them only what needs a real
  browser and no unit or API test can prove (scrolling, touch, a session that ends). Error texts,
  languages, phone or keyboard variants of a screen and mocked answers go in unit tests or nowhere
- Images: `KURA_VERSION=dev docker compose -f deploy/backend/compose.yaml -f deploy/backend/compose.build.yaml build`
- `kura-cli` as released, static, with its archive and checksum:
  `docker buildx build -f deploy/backend/Dockerfile --target kura-cli --output target/kura-cli .`

## Dependencies
- Exact versions only, each published at least one day before it is added.
- Rust: declare it once in `[workspace.dependencies]` as `"=x.y.z"` and inherit it with
  `workspace = true`. `.cargo/config.toml` sets `global-min-publish-age`; never bypass it
  with `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE`. `Cargo.lock` is committed.
- pnpm: `frontend/spa/pnpm-workspace.yaml` sets `saveExact` and `minimumReleaseAge`.
  Never add `minimumReleaseAgeExclude`. `pnpm-lock.yaml` is committed.
- `typescript` is TypeScript 6 under its side-by-side name, since the API client generator needs the
  compiler API that 7 dropped; `tsc` is TypeScript 7, from `@typescript/native`.
- GitHub Actions are pinned by commit SHA, with the tag in a comment. Base images are pinned by digest,
  next to the tag; `node` is the version of `frontend/spa/.node-version`.
- Licenses: only those of `design/licensing.md`, enforced by `.cargo/deny.toml` (Rust) and
  `frontend/spa/scripts/licenses.ts` (pnpm, production dependencies). Those two lists and
  the one in `backend/licenses/about.toml` are the same; change all three, and only on purpose.
- A dependency published without its license file needs the one from its repository, or the
  notices fail: a `clarify` in `backend/licenses/about.toml`, or `frontend/spa/licenses/<package>.txt`.

## Working on a phase
- Each phase is split into sub-steps in `./tmp/phase-<version>-steps.md`. Do only the
  current sub-step and leave every test green.
- Build what `design/` says for that phase and nothing from a later one.
- Agents never commit, push or tag; the owner does.

## Benchmarks
- Benchmark instrumentation (`bench-timing`, `common::bench::Bench`, `bench.*` log events)
  is extended only on explicit user request.
- When changing a function that already uses benchmark instrumentation, do not invent or
  add new benchmark stages, categories or events on your own; keep existing hooks minimal
  and unchanged unless asked.
- Never design, split or shape production code anticipating that it might be benchmarked
  (no speculative `*_with_bench` wrappers, stage enums or timing hooks).

## Working on the spec
- The spec holds decisions only: no research notes, benchmarks, alternatives
  considered or drafts. Those go in `./tmp/` (gitignored).
- The roadmap changes only when the user decides: never add a feature, or move
  one between phases, on your own. New features come from user requests.
- Prefer the simplest design with the least logic. No abstraction before a
  second implementation exists.
- One topic per file in `design/`. A new file needs a row in the Map table
  of `design/README.md`, or no one will find it.
- After every edit: `python3 design/check_links.py` (must report 0 broken links and
  0 error code problems). A new error code goes in `design/errors.md`.

## Language
- Code, identifiers, comments, logs, commits and docs are in English.
- UI strings live only in the message catalogs (`es`, `en`); never hardcoded.

## Git
- Conventional commits (`docs(spec): …`, `feat(api): …`). Never commit
  `kura.toml`, `.env`, `secrets/` or `data/` (see `.gitignore`).
