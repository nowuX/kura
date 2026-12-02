import { readFileSync } from "node:fs";
import { expect, test } from "vitest";

// A key missing from a catalog would fall back to English without any error.
test("every catalog has the same messages", () => {
  const { locales } = JSON.parse(
    readFileSync("project.inlang/settings.json", "utf8"),
  ) as { locales: string[] };
  const [first, ...others] = locales.map((locale) => {
    const catalog = readFileSync(`messages/${locale}.json`, "utf8");
    return Object.keys(JSON.parse(catalog)).sort();
  });
  expect(others.length).toBeGreaterThan(0);
  for (const keys of others) {
    expect(keys).toEqual(first);
  }
});
