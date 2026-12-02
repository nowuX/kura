import { useSyncExternalStore } from "react";
import {
  baseLocale,
  isLocale,
  type Locale,
  locales,
} from "@/paraglide/runtime";
import { createPreference } from "./preference";

/** The language chosen on this device; `null` follows the browser. */
export const languagePreference = createPreference("kura.language", locales);

/**
 * The first browser language with a catalog, matched by base tag (`es-MX` is
 * `es`), or the base locale when none has one.
 */
export function matchLocale(languages: readonly string[]): Locale {
  for (const language of languages) {
    const base = language.split("-")[0]?.toLowerCase();
    if (isLocale(base)) {
      return base;
    }
  }
  return baseLocale;
}

/** The language the UI shows now. */
export function currentLocale(): Locale {
  return languagePreference.get() ?? matchLocale(navigator.languages);
}

/**
 * The language dates and numbers are written in: the UI's, in the browser's
 * regional form of it when there is one (`es-MX`).
 */
export function currentFormatLocale(): string {
  const locale = currentLocale();
  const regional = navigator.languages.find(
    (language) => language.split("-")[0]?.toLowerCase() === locale,
  );
  return regional ?? locale;
}

/** Calls `listener` when the choice or the browser's languages change. */
export function subscribeToLocale(listener: () => void): () => void {
  const unsubscribe = languagePreference.subscribe(listener);
  window.addEventListener("languagechange", listener);
  return () => {
    unsubscribe();
    window.removeEventListener("languagechange", listener);
  };
}

export function useLocale(): Locale {
  return useSyncExternalStore(subscribeToLocale, currentLocale);
}
