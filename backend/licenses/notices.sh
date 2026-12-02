#!/usr/bin/env bash
# Writes backend/<binary>/THIRD-PARTY-LICENSES for each Rust binary
# (design/licensing.md), with the config of about.toml.
set -euo pipefail
cd "$(dirname "$0")/../.."

for binary in api codec; do
    notices="backend/${binary}/THIRD-PARTY-LICENSES"
    cargo about generate --locked --fail \
        --manifest-path "backend/${binary}/Cargo.toml" --config backend/licenses/about.toml \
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
