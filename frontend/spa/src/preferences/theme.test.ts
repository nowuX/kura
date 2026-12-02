import { afterEach, beforeEach, expect, test, vi } from "vitest";

let classes: Set<string>;
let system: EventTarget & { matches: boolean };

beforeEach(() => {
  vi.resetModules();
  classes = new Set();
  system = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal(
    "window",
    Object.assign(new EventTarget(), { matchMedia: () => system }),
  );
  vi.stubGlobal("localStorage", {
    getItem: () => null,
    setItem: () => {},
    removeItem: () => {},
  });
  vi.stubGlobal("document", {
    documentElement: {
      classList: {
        toggle: (name: string, on: boolean) =>
          on ? classes.add(name) : classes.delete(name),
      },
    },
  });
});

afterEach(() => vi.unstubAllGlobals());

function switchSystem(dark: boolean) {
  system.matches = dark;
  system.dispatchEvent(new Event("change"));
}

test("follows the system until a theme is chosen, and again on Automatic", async () => {
  const { applyTheme, themePreference } = await import("./theme");
  applyTheme();
  expect([...classes]).toEqual(["light"]);
  switchSystem(true);
  expect([...classes]).toEqual(["dark"]);
  themePreference.set("light");
  expect([...classes]).toEqual(["light"]);
  switchSystem(false);
  switchSystem(true);
  expect([...classes]).toEqual(["light"]);
  themePreference.set(null);
  expect([...classes]).toEqual(["dark"]);
});
