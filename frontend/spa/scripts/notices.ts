// The third-party notices of the SPA (design/licensing.md): a Vite plugin that
// puts THIRD-PARTY-LICENSES in the bundle, and fails the build when it cannot.

import { existsSync, readFileSync } from "node:fs";
import type { Plugin } from "vite";
import { isAllowed } from "./licenses.ts";

/** An entry of the JSON that Vite writes for `build.license`. */
export type Bundled = {
  name: string;
  version?: string;
  /** Its SPDX expression. */
  identifier?: string;
  /** Its license file. */
  text?: string;
};

const FILE_NAME = "THIRD-PARTY-LICENSES";
/** Vite's list, which this plugin replaces. */
const VITE_FILE_NAME = "licenses.json";

/** Development tools that copy code of their own into the bundle. */
const GENERATORS = [
  "@hey-api/openapi-ts",
  "@inlang/paraglide-js",
  "tailwindcss",
];

/** What src/components/ui started from, which is no package. */
const COPIED: Bundled = { name: "shadcn-ui", identifier: "MIT" };

/** The license files of what comes without one, from its repository. */
const LICENSES = new URL("../licenses/", import.meta.url);
const NODE_MODULES = new URL("../node_modules/", import.meta.url);

export function thirdPartyNotices(): Plugin {
  return {
    name: "kura:third-party-notices",
    apply: "build",
    config: () => ({ build: { license: { fileName: VITE_FILE_NAME } } }),
    generateBundle: {
      order: "post",
      handler(_, bundle) {
        const list = bundle[VITE_FILE_NAME];
        if (list?.type !== "asset") {
          this.error(`Vite did not write ${VITE_FILE_NAME}`);
        }
        delete bundle[VITE_FILE_NAME];
        const bundled = JSON.parse(
          Buffer.from(list.source).toString(),
        ) as Bundled[];
        const source = notices(
          [...bundled, ...GENERATORS.map(installed), COPIED],
          fromRepository,
        );
        this.emitFile({ type: "asset", fileName: FILE_NAME, source });
      },
    },
  };
}

/** The whole file. Throws for a license that is not allowed or has no text. */
export function notices(
  entries: readonly Bundled[],
  missingText: (name: string) => string | undefined,
): string {
  const sections = entries
    .map(({ name, version, identifier, text }) => {
      const title = version === undefined ? name : `${name} ${version}`;
      if (identifier === undefined || !isAllowed(identifier)) {
        throw new Error(`${title}: the license ${identifier} is not allowed`);
      }
      const license = (text ?? missingText(name))?.trim();
      if (!license) {
        throw new Error(
          `${title}: no license file; add the one from its repository to licenses/`,
        );
      }
      return `${title} (${identifier})\n\n${license}\n`;
    })
    .toSorted();
  return [HEADER, ...sections].join(`\n${"-".repeat(80)}\n\n`);
}

const HEADER = `Third-party licenses
====================

The web includes the software below, under the licenses that follow.
`;

function installed(name: string): Bundled {
  const folder = new URL(`${name}/`, NODE_MODULES);
  const { version, license } = JSON.parse(
    readFileSync(new URL("package.json", folder), "utf8"),
  ) as { version: string; license: string };
  const file = ["LICENSE", "LICENSE.md"]
    .map((file) => new URL(file, folder))
    .find((file) => existsSync(file));
  return {
    name,
    version,
    identifier: license,
    text: file && readFileSync(file, "utf8"),
  };
}

function fromRepository(name: string): string | undefined {
  const file = new URL(`${name}.txt`, LICENSES);
  return existsSync(file) ? readFileSync(file, "utf8") : undefined;
}
