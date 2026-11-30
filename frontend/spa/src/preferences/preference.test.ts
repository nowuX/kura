import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createPreference } from "./preference";

const choices = ["a", "b"] as const;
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

function changeInAnotherTab(key: string | null, newValue: string | null) {
  page.dispatchEvent(Object.assign(new Event("storage"), { key, newValue }));
}

describe("createPreference", () => {
  test("nothing stored is Automatic, and nothing gets stored", () => {
    expect(createPreference("key", choices).get()).toBeNull();
    expect(stored.size).toBe(0);
  });

  test("reads the stored choice and ignores any other value", () => {
    stored.set("key", "b");
    expect(createPreference("key", choices).get()).toBe("b");
    stored.set("key", "other");
    expect(createPreference("key", choices).get()).toBeNull();
  });

  test("stores a choice, and Automatic removes it", () => {
    const preference = createPreference("key", choices);
    const listener = vi.fn();
    preference.subscribe(listener);
    preference.set("a");
    expect(preference.get()).toBe("a");
    expect(stored.get("key")).toBe("a");
    preference.set(null);
    expect(preference.get()).toBeNull();
    expect(stored.has("key")).toBe(false);
    expect(listener).toHaveBeenCalledTimes(2);
  });

  test("follows other tabs", () => {
    const preference = createPreference("key", choices);
    const listener = vi.fn();
    const unsubscribe = preference.subscribe(listener);
    changeInAnotherTab("key", "b");
    expect(preference.get()).toBe("b");
    changeInAnotherTab("another key", "a");
    expect(preference.get()).toBe("b");
    changeInAnotherTab(null, null);
    expect(preference.get()).toBeNull();
    expect(listener).toHaveBeenCalledTimes(2);
    unsubscribe();
    changeInAnotherTab("key", "a");
    expect(listener).toHaveBeenCalledTimes(2);
  });

  test("keeps the choice in memory when storage is blocked", () => {
    const blocked = () => {
      throw new DOMException("blocked", "SecurityError");
    };
    vi.stubGlobal("localStorage", {
      getItem: blocked,
      setItem: blocked,
      removeItem: blocked,
    });
    const preference = createPreference("key", choices);
    expect(preference.get()).toBeNull();
    preference.set("a");
    expect(preference.get()).toBe("a");
    preference.set(null);
    expect(preference.get()).toBeNull();
  });
});
