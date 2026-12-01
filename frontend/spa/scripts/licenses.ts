// The SPA's dependency license check (design/licensing.md): every production
// dependency must carry a license from the allowlist, which mirrors the ones in
// the repository's .cargo/deny.toml and backend/licenses/about.toml. Adding a
// license here is a deliberate change.
//
// Run with `node scripts/licenses.ts`; it exits non-zero on any other license.

import { execFileSync } from "node:child_process";

export const ALLOWED_LICENSES: ReadonlySet<string> = new Set([
  // Permissive
  "MIT",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "0BSD",
  "ISC",
  "Zlib",
  "CC0-1.0",
  "Unicode-3.0",
  "Unlicense",
  // Weak copyleft
  "LGPL-2.1-only",
  "LGPL-2.1-or-later",
  "LGPL-3.0-only",
  "LGPL-3.0-or-later",
  "MPL-2.0",
  // GPL and AGPL, version 3 or "version 2 or later"
  "GPL-2.0-or-later",
  "GPL-3.0-only",
  "GPL-3.0-or-later",
  "AGPL-3.0-only",
  "AGPL-3.0-or-later",
]);

/**
 * Whether an SPDX license expression is satisfied by the allowlist: `OR` needs
 * one allowed side, `AND` needs both. A `WITH` exception, a `+` suffix or any
 * text that is not a valid expression counts as not allowed.
 */
export function isAllowed(expression: string): boolean {
  const tokens = expression.match(/\(|\)|[^\s()]+/g) ?? [];
  let position = 0;

  // Each parser returns null when the expression is malformed.
  const parseOr = (): boolean | null => {
    let result = parseAnd();
    while (result !== null && tokens[position] === "OR") {
      position += 1;
      const right = parseAnd();
      result = right === null ? null : result || right;
    }
    return result;
  };
  const parseAnd = (): boolean | null => {
    let result = parseAtom();
    while (result !== null && tokens[position] === "AND") {
      position += 1;
      const right = parseAtom();
      result = right === null ? null : result && right;
    }
    return result;
  };
  const parseAtom = (): boolean | null => {
    const token = tokens[position];
    position += 1;
    if (token === "(") {
      const inner = parseOr();
      if (tokens[position] !== ")") {
        return null;
      }
      position += 1;
      return inner;
    }
    if (!isIdentifier(token)) {
      return null;
    }
    if (tokens[position] === "WITH") {
      const exception = tokens[position + 1];
      position += 2;
      return isIdentifier(exception) ? false : null;
    }
    return ALLOWED_LICENSES.has(token);
  };

  const result = parseOr();
  return result === true && position === tokens.length;
}

const OPERATORS = ["OR", "AND", "WITH", "(", ")"];

function isIdentifier(token: string | undefined): token is string {
  return token !== undefined && !OPERATORS.includes(token);
}

type LicenseList = Record<string, { name: string; versions: string[] }[]>;

function main(): void {
  const output = execFileSync(
    "pnpm",
    ["licenses", "list", "--json", "--prod"],
    {
      encoding: "utf8",
    },
  );
  const list = JSON.parse(output) as LicenseList;
  const rejected = Object.entries(list)
    .filter(([license]) => !isAllowed(license))
    .flatMap(([license, packages]) =>
      packages.map((p) => `${p.name}@${p.versions.join(", ")}: ${license}`),
    );
  if (rejected.length > 0) {
    console.error(
      `Licenses outside the allowlist (design/licensing.md):\n${rejected.join("\n")}`,
    );
    process.exit(1);
  }
  console.log("licenses ok");
}

if (import.meta.main) {
  main();
}
