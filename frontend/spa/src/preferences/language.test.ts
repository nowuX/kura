import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { m } from "@/paraglide/messages";
import { overwriteGetLocale } from "@/paraglide/runtime";

beforeEach(() => {
  vi.resetModules();
  vi.stubGlobal("window", new EventTarget());
  vi.stubGlobal("localStorage", { getItem: () => null, setItem: () => {} });
});

afterEach(() => vi.unstubAllGlobals());

test.each([
  [["es"], "es"],
  [["es-MX"], "es"],
  [["ES-419"], "es"],
  [["en-GB", "es"], "en"],
  [["fr-FR", "es-ES", "en"], "es"],
  [["fr", "de-CH"], "en"],
  [["est"], "en"],
  [[""], "en"],
  [[], "en"],
])("the browser languages %j give %s", async (languages, locale) => {
  const { matchLocale } = await import("./language");
  expect(matchLocale(languages)).toBe(locale);
});

test("a stored choice wins over the browser, and messages follow it", async () => {
  vi.stubGlobal("navigator", { languages: ["es-MX"] });
  const { currentLocale, languagePreference } = await import("./language");
  overwriteGetLocale(currentLocale);
  expect(currentLocale()).toBe("es");
  expect(m.loading()).toBe("Cargando…");
  languagePreference.set("en");
  expect(currentLocale()).toBe("en");
  expect(m.loading()).toBe("Loading…");
});

test("listens to the choice and to the browser", async () => {
  const { languagePreference, subscribeToLocale } = await import("./language");
  const listener = vi.fn();
  const unsubscribe = subscribeToLocale(listener);
  languagePreference.set("es");
  window.dispatchEvent(new Event("languagechange"));
  expect(listener).toHaveBeenCalledTimes(2);
  unsubscribe();
  languagePreference.set("en");
  window.dispatchEvent(new Event("languagechange"));
  expect(listener).toHaveBeenCalledTimes(2);
});

test.each([
  [["es-MX", "en"], null, "es-MX"],
  [["fr", "en-GB"], null, "en-GB"],
  [["es-MX", "en"], "en", "en"],
  [["fr"], null, "en"],
  [["en-GB"], "es", "es"],
])(
  "dates with %j and %s chosen are in %s",
  async (languages, choice, locale) => {
    vi.stubGlobal("navigator", { languages });
    const { currentFormatLocale, languagePreference } = await import(
      "./language"
    );
    languagePreference.set(choice as "en" | "es" | null);
    expect(currentFormatLocale()).toBe(locale);
  },
);
