import { afterEach, beforeEach, expect, test, vi } from "vitest";

let stored: Map<string, string>;
let page: EventTarget;

beforeEach(() => {
  stored = new Map();
  page = new EventTarget();
  vi.stubGlobal("window", page);
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
    removeItem: (key: string) => stored.delete(key),
  });
});

afterEach(() => vi.unstubAllGlobals());

async function open() {
  const { createSoundPreference } = await import("./sound");
  return createSoundPreference();
}

test("nothing stored is full volume, not muted, and stores nothing", async () => {
  const sound = await open();
  expect(sound.get()).toEqual({ volume: 1, isMuted: false });
  sound.set({ volume: 1, isMuted: false });
  expect(stored.size).toBe(0);
});

test("stores the volume and the mute, and reads them back", async () => {
  (await open()).set({ volume: 0.25, isMuted: true });
  expect(Object.fromEntries(stored)).toEqual({
    "kura.volume": "0.25",
    "kura.muted": "true",
  });
  expect((await open()).get()).toEqual({ volume: 0.25, isMuted: true });
});

test("a stored value out of range is full volume", async () => {
  for (const value of ["2", "-0.1", "loud", "NaN", "", "  "]) {
    stored.set("kura.volume", value);
    expect((await open()).get().volume).toBe(1);
  }
  stored.set("kura.volume", "0");
  expect((await open()).get().volume).toBe(0);
});

test("follows other tabs", async () => {
  const sound = await open();
  stored.set("kura.volume", "0.5");
  page.dispatchEvent(
    Object.assign(new Event("storage"), { key: "kura.volume" }),
  );
  expect(sound.get().volume).toBe(0.5);
  stored.clear();
  page.dispatchEvent(Object.assign(new Event("storage"), { key: null }));
  expect(sound.get()).toEqual({ volume: 1, isMuted: false });
});

test("where storage is blocked, the sound lasts in memory", async () => {
  vi.stubGlobal("localStorage", {
    getItem: () => {
      throw new Error("blocked");
    },
    setItem: () => {
      throw new Error("blocked");
    },
  });
  const sound = await open();
  sound.set({ volume: 0.3, isMuted: false });
  expect(sound.get()).toEqual({ volume: 0.3, isMuted: false });
});
