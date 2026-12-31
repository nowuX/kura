# The images of Kura (design/deployment.md), one target each: `api` and `codec`.
# Run from the repo root: docker build -f deploy/backend/Dockerfile --target api .
# `kura-cli` is no image, but the files of its release (design/cli.md):
# docker build -f deploy/backend/Dockerfile --target kura-cli --output target/kura-cli .

FROM node:26.13.1-alpine3.24@sha256:6bd9ab43c0ec0190ca7b2d193906cb8b7edf6e7f4afa43ddeccd6452710bffb5 AS spa
RUN apk add --no-cache brotli
WORKDIR /kura/frontend/spa
COPY frontend/spa/.node-version frontend/spa/package.json frontend/spa/pnpm-lock.yaml frontend/spa/pnpm-workspace.yaml ./
RUN test "$(node --version)" = "v$(cat .node-version)"
RUN npm install --global "$(node --print 'require("./package.json").packageManager')"
RUN --mount=type=cache,id=kura-pnpm,target=/pnpm-store \
    pnpm install --frozen-lockfile --store-dir /pnpm-store
COPY assets /kura/assets
COPY backend/api/openapi.json /kura/backend/api/
COPY frontend/spa ./
# Whoever runs a modified Kura for others points it to their source (design/licensing.md).
ARG KURA_SOURCE_URL
RUN pnpm build
# What ServeDir sends to the browsers that accept it.
RUN find dist -type f -exec brotli --keep {} + -exec gzip -k {} +

# rustup installs the toolchain of rust-toolchain.toml, whatever the image has.
FROM rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS rust
RUN apt-get update \
    && apt-get install --yes --no-install-recommends libvips-dev \
    && rm -rf /var/lib/apt/lists/*
ADD --checksum=sha256:3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 \
    https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/cargo-about-0.9.3-x86_64-unknown-linux-musl.tar.gz \
    /tmp/cargo-about.tar.gz
RUN tar --extract --file /tmp/cargo-about.tar.gz --strip-components 1 --directory /usr/local/bin --wildcards '*/cargo-about'
ADD --checksum=sha256:aca691abfbfbbe00d482e0ed2249eec3091b65e96a0ce92947fb5b254d48b16d \
    https://github.com/LukeMathWalker/cargo-chef/releases/download/v0.1.78/cargo-chef-x86_64-unknown-linux-musl.tar.xz \
    /tmp/cargo-chef.tar.xz
RUN tar --extract --file /tmp/cargo-chef.tar.xz --strip-components 1 --directory /usr/local/bin --wildcards '*/cargo-chef'
WORKDIR /kura
COPY rust-toolchain.toml ./
RUN rustup toolchain install

# The dependencies alone (cargo-chef's recipe), so a change in Kura's code keeps
# their layer and rebuilds only Kura.
# The stages after it build at the same time, so each one has a cache mount of its own:
# Cargo's lock of the registry is outside of it, and two that shared it would clash.
FROM rust AS recipe
COPY Cargo.toml Cargo.lock ./
COPY backend backend
COPY cli cli
RUN cargo chef prepare --recipe-path recipe.json

# The notices of every Rust binary, next to their builds instead of between their steps:
# they need only the dependencies, which the recipe's skeleton has.
FROM rust AS notices
COPY --from=recipe /kura/recipe.json ./
RUN cargo chef cook --no-build --recipe-path recipe.json
COPY backend/licenses backend/licenses
RUN --mount=type=cache,id=kura-cargo-notices,target=/usr/local/cargo/registry \
    backend/licenses/notices.sh

FROM rust AS build
# Not the folder: the other files in it change no build.
COPY .cargo/config.toml .cargo/
COPY --from=recipe /kura/recipe.json ./
RUN --mount=type=cache,id=kura-cargo,target=/usr/local/cargo/registry \
    cargo chef cook --release --locked --recipe-path recipe.json --package api --package codec
# Over the skeleton, whose manifests and Cargo.lock carry placeholder versions.
COPY Cargo.toml Cargo.lock ./
COPY .sqlx .sqlx
COPY backend backend
# A member of the workspace, but not built here: its code changes no image.
COPY cli/Cargo.toml cli/
# Without target/ the layer holds only the binaries: a code change makes a new one
# each time, and nothing builds on it.
RUN --mount=type=cache,id=kura-cargo,target=/usr/local/cargo/registry \
    cargo build --release --locked --package api --package codec \
    && install -D --target-directory /out target/release/api target/release/codec \
    && rm -rf target
RUN cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /out/

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2 AS api
COPY LICENSE /usr/share/doc/kura/
COPY --from=build /out/COPYRIGHT-library.html /usr/share/doc/kura/
COPY --from=notices /kura/backend/api/THIRD-PARTY-LICENSES /usr/share/doc/kura/
COPY --from=spa /kura/frontend/spa/dist /usr/share/kura/web
COPY --from=build /out/api /usr/local/bin/
ARG KURA_SOURCE_URL
LABEL org.opencontainers.image.source=${KURA_SOURCE_URL:-https://github.com/nowuX/kura}
USER 65532:65532
ENTRYPOINT ["api"]

# Debian's slim images keep the copyright file of every package they install,
# which is why ffmpeg is Debian's too, not a static build (design/deployment.md).
FROM debian:trixie-20261123-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS codec
# Keep only `vips-heif.so` so `vips_init()` does not `dlopen()` unused
# decoders (ImageMagick, Poppler, OpenSlide, JXL) on every spawn, reducing
# startup latency and attack surface.
RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        libvips42t64 libheif-plugin-aomenc libheif-plugin-dav1d libheif-plugin-libde265 ffmpeg \
    && find /usr/lib/*/vips-modules-* -maxdepth 1 \( -type f -o -type l \) ! -name 'vips-heif.so' -delete \
    && test -n "$(find /usr/lib/*/vips-modules-* -maxdepth 1 -name 'vips-heif.so' -print -quit)" \
    && rm -rf /var/lib/apt/lists/*
COPY LICENSE /usr/share/doc/kura/
COPY --from=build /out/COPYRIGHT-library.html /usr/share/doc/kura/
COPY --from=notices /kura/backend/codec/THIRD-PARTY-LICENSES /usr/share/doc/kura/
COPY --from=build /out/codec /usr/local/bin/
ARG KURA_SOURCE_URL
LABEL org.opencontainers.image.source=${KURA_SOURCE_URL:-https://github.com/nowuX/kura}
USER 65532:65532
ENTRYPOINT ["codec"]

# `kura-cli`, static: musl-gcc builds the C and assembly of its TLS library.
FROM rust AS cli-build
RUN apt-get update \
    && apt-get install --yes --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl
COPY .cargo/config.toml .cargo/
COPY --from=recipe /kura/recipe.json ./
RUN --mount=type=cache,id=kura-cargo-cli,target=/usr/local/cargo/registry \
    cargo chef cook --release --locked --recipe-path recipe.json \
        --package kura-cli --target x86_64-unknown-linux-musl
COPY Cargo.toml Cargo.lock ./
# Members of the workspace, but not built here.
COPY backend/api/Cargo.toml backend/api/
COPY backend/codec/Cargo.toml backend/codec/
COPY backend/common backend/common
COPY cli cli
RUN --mount=type=cache,id=kura-cargo-cli,target=/usr/local/cargo/registry \
    cargo build --release --locked --package kura-cli --target x86_64-unknown-linux-musl \
    && install -D --target-directory /out target/x86_64-unknown-linux-musl/release/kura-cli \
    && rm -rf target
# What the binary includes besides its dependencies: Rust's standard library and musl.
COPY LICENSE /out/
COPY --from=notices /kura/cli/THIRD-PARTY-LICENSES /out/
RUN cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" /out/ \
    && cp /usr/share/doc/musl-dev/copyright /out/COPYRIGHT-musl
RUN name="kura-cli-v$(/out/kura-cli --version | cut -d ' ' -f 2)-x86_64-unknown-linux-musl" \
    && mkdir /release \
    && cd /release \
    && tar --create --gzip --file "${name}.tar.gz" --owner 0 --group 0 --sort name \
        --transform "s,^\.,${name}," --directory /out . \
    && sha256sum "${name}.tar.gz" > "${name}.tar.gz.sha256"

# Nothing else is here, so a binary that needed a library would fail the build.
FROM scratch AS cli-alone
COPY --from=cli-build /out/kura-cli /
RUN ["/kura-cli", "--version"]

FROM scratch AS kura-cli
COPY --from=cli-alone /kura-cli /
COPY --from=cli-build /release /
