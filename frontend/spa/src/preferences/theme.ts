import { createPreference } from "./preference";

export const themes = ["light", "dark"] as const;
export type Theme = (typeof themes)[number];

/** The theme chosen on this device; `null` follows the system. */
export const themePreference = createPreference("kura.theme", themes);

/** Keeps the theme class of `<html>` in step with the choice and the system. */
export function applyTheme() {
  const system = window.matchMedia("(prefers-color-scheme: dark)");
  const apply = () => {
    const theme = themePreference.get() ?? (system.matches ? "dark" : "light");
    const { classList } = document.documentElement;
    classList.toggle("dark", theme === "dark");
    classList.toggle("light", theme === "light");
  };
  apply();
  themePreference.subscribe(apply);
  system.addEventListener("change", apply);
}
