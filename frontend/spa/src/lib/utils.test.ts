import { expect, test } from "vitest";
import { cn } from "./utils";

test("joins classes and lets the last conflicting utility win", () => {
  const hidden = false;
  expect(cn("p-2 text-sm", hidden && "hidden", ["p-4"])).toBe("text-sm p-4");
});
