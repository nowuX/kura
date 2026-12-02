import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ALLOWED_LICENSES, isAllowed } from "./licenses.ts";

// cargo-deny's, and cargo-about's for the notices of the Rust binaries.
it.each([
  [".cargo/deny.toml", "allow"],
  ["backend/licenses/about.toml", "accepted"],
])("the allowlist of %s is the same", (file, key) => {
  const config = readFileSync(
    new URL(`../../../${file}`, import.meta.url),
    "utf8",
  );
  const list = config.match(new RegExp(`^${key} = \\[([^\\]]*)\\]`, "m"))?.[1];
  const licenses = [...(list ?? "").matchAll(/^ *"([^"]+)"/gm)].map(
    ([, id]) => id,
  );
  expect(licenses).toEqual([...ALLOWED_LICENSES]);
});

describe("isAllowed", () => {
  it.each([
    "MIT",
    "MIT OR Apache-2.0",
    "(MIT OR GPL-2.0-only)",
    "MIT AND ISC",
    "(MIT AND ISC) OR GPL-2.0-only",
    "GPL-2.0-only OR (BSD-3-Clause AND Zlib)",
    "MIT OR GPL-2.0-only AND GPL-2.0-only",
    "GPL-2.0-only AND GPL-2.0-only OR ISC",
  ])("accepts %s", (expression) => {
    expect(isAllowed(expression)).toBe(true);
  });

  it.each([
    "GPL-2.0-only",
    "MIT AND GPL-2.0-only",
    "CC-BY-NC-4.0",
    "BUSL-1.1",
    "UNLICENSED",
    "Unknown",
    "SEE LICENSE IN LICENSE.md",
    "Apache-2.0 WITH LLVM-exception",
    "LGPL-2.1+",
    "",
    "MIT OR",
    "(MIT",
    "MIT)",
    "AND MIT",
    "GPL-2.0-only AND MIT OR GPL-2.0-only",
    "MIT OR Apache-2.0 WITH AND",
    "MIT OR Apache-2.0 WITH OR",
    "MIT OR Apache-2.0 WITH )",
    "MIT OR Apache-2.0 WITH",
  ])("rejects %s", (expression) => {
    expect(isAllowed(expression)).toBe(false);
  });
});
