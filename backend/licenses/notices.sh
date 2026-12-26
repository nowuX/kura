#!/usr/bin/env bash
# Writes the THIRD-PARTY-LICENSES of each Rust binary given, or of all of them, in its
# crate's folder (design/licensing.md), with the config of about.toml.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ $# -eq 0 ]; then
    set -- api codec kura-cli
fi
for binary in "$@"; do
    crate="backend/${binary}"
    targets=()
    if [ "${binary}" = kura-cli ]; then
        crate=cli
        # Every system it is published for (design/cli.md), not only the images'.
        for target in {x86_64,aarch64}-{unknown-linux-musl,apple-darwin} x86_64-pc-windows-msvc; do
            targets+=(--target "${target}")
        done
    fi
    notices="${crate}/THIRD-PARTY-LICENSES"
    cargo about generate --locked --fail "${targets[@]}" \
        --manifest-path "${crate}/Cargo.toml" --config backend/licenses/about.toml \
        --output-file "${notices}" backend/licenses/about.hbs
    # A crate without a license file gets the standard text of its license, which is no
    # notice when it has a place for the copyright line: clarify it in about.toml.
    if grep -nE 'Copyright (\(c\) )?<|Copyright \(C\) YEAR' "${notices}"; then
        rm "${notices}"
        echo "${notices}: a crate without its copyright notice" >&2
        exit 1
    fi
done
echo "notices ok"
