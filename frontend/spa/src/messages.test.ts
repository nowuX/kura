import { expect, test } from "vitest";
import en from "../messages/en.json";
import es from "../messages/es.json";

/** The inputs a text takes, whichever of its variants is used. */
const inputs = (text: unknown) =>
  [...new Set(JSON.stringify(text).match(/\{\w+\}/g))].sort();

// A text missing in one language would show in the other, and nothing fails.
test("both languages have the same texts, with the same inputs", () => {
  const catalogs = [en, es].map((catalog) =>
    Object.entries(catalog).map(([key, text]) => [key, inputs(text)]),
  );
  expect(catalogs[1]).toEqual(catalogs[0]);
});
