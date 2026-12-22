import { m } from "@/paraglide/messages";
import { type Locale, locales } from "@/paraglide/runtime";
import { languagePreference } from "@/preferences/language";
import { PreferenceSelect } from "./preference-select";

// Each language in its own name.
const names: Record<Locale, () => string> = {
  en: m.language_en,
  es: m.language_es,
};

export function LanguageSelector() {
  return (
    <PreferenceSelect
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
