import { m } from "@/paraglide/messages";
import { type Locale, locales } from "@/paraglide/runtime";
import { currentLocale, languagePreference } from "@/preferences/language";
import { PreferenceSelect } from "./preference-select";

// Each language in its own name.
const names: Record<Locale, () => string> = {
  en: m.language_en,
  es: m.language_es,
};

/** The language it was in when it went away with the focus. */
let leftFocusedIn: Locale | null = null;

/** A new language draws the app from scratch (Root.tsx): the focus stays here. */
function keepFocus(select: HTMLSelectElement) {
  const locale = currentLocale();
  if (leftFocusedIn !== null && leftFocusedIn !== locale) {
    select.focus();
  }
  leftFocusedIn = null;
  return () => {
    leftFocusedIn = document.activeElement === select ? locale : null;
  };
}

export function LanguageSelector() {
  return (
    <PreferenceSelect
      ref={keepFocus}
      preference={languagePreference}
      label={m.language()}
      options={locales.map((locale) => ({
        choice: locale,
        name: names[locale](),
        lang: locale,
      }))}
    />
  );
}
