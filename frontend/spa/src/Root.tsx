import { useEffect } from "react";
import { App } from "./App";
import { useLocale } from "./preferences/language";

/** Draws the app again from scratch in the new language when it changes. */
export function Root() {
  const locale = useLocale();
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);
  return <App key={locale} />;
}
