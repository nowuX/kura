import { describe, expect, it } from "vitest";
import { isAllowed } from "./licenses.ts";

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
