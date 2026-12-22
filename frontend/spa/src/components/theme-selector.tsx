import { m } from "@/paraglide/messages";
import { type Theme, themePreference, themes } from "@/preferences/theme";
import { PreferenceSelect } from "./preference-select";

const names: Record<Theme, () => string> = {
  light: m.theme_light,
  dark: m.theme_dark,
};

export function ThemeSelector() {
  return (
    <PreferenceSelect
      preference={themePreference}
      label={m.theme()}
      options={themes.map((theme) => ({ choice: theme, name: names[theme]() }))}
    />
  );
}
