import { useSyncExternalStore } from "react";
import { m } from "@/paraglide/messages";
import { isLocale, type Locale, locales } from "@/paraglide/runtime";
import { languagePreference } from "@/preferences/language";

// Each language in its own name.
const names: Record<Locale, () => string> = {
  en: m.language_en,
  es: m.language_es,
};

/** Stores the chosen language on this device. */
export function LanguageSelector() {
  const choice = useSyncExternalStore(
    languagePreference.subscribe,
    languagePreference.get,
  );
  return (
    <select
      aria-label={m.language()}
      value={choice ?? ""}
      onChange={({ target: { value } }) =>
        languagePreference.set(isLocale(value) ? value : null)
      }
      className="h-9 rounded-lg border border-input bg-background px-2 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <option value="">{m.language_automatic()}</option>
      {locales.map((locale) => (
        <option key={locale} value={locale} lang={locale}>
          {names[locale]()}
        </option>
      ))}
    </select>
  );
}
