import en from "../messages/en.json" with { type: "json" };
import es from "../messages/es.json" with { type: "json" };

const catalogs = { en, es };

export type Locale = keyof typeof catalogs;
export type Texts = (
  key: string,
  inputs?: Record<string, string | number>,
) => string;

/** The texts of the web in that language; those with a plural need `count`. */
export function catalog(locale: Locale): Texts {
  const texts = new Map<string, unknown>(Object.entries(catalogs[locale]));
  const plurals = new Intl.PluralRules(locale);
  return (key, inputs = {}) => {
    let text = texts.get(key);
    if (Array.isArray(text)) {
      const isOne = plurals.select(Number(inputs.count)) === "one";
      text = text[0].match[`countPlural=${isOne ? "one" : "*"}`];
    }
    if (typeof text !== "string") {
      throw new Error(`no text for ${key} in ${locale}`);
    }
    return text.replace(/\{(\w+)\}/g, (_, name) => {
      const value = inputs[name];
      if (value === undefined) {
        throw new Error(`${key} needs ${name}`);
      }
      return String(value);
    });
  };
}
