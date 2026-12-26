import { type Ref, useSyncExternalStore } from "react";
import { m } from "@/paraglide/messages";
import type { Preference } from "@/preferences/preference";

/** Stores a choice on this device; Automatic stores nothing. */
export function PreferenceSelect<Choice extends string>({
  ref,
  preference,
  label,
  options,
}: {
  ref?: Ref<HTMLSelectElement>;
  preference: Preference<Choice>;
  label: string;
  options: readonly { choice: Choice; name: string; lang?: string }[];
}) {
  const current = useSyncExternalStore(preference.subscribe, preference.get);
  return (
    <select
      ref={ref}
      aria-label={label}
      value={current ?? ""}
      onChange={({ target: { value } }) =>
        preference.set(
          options.find(({ choice }) => choice === value)?.choice ?? null,
        )
      }
      className="h-9 rounded-lg border border-input bg-background px-2 text-sm outline-none focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <option value="">{m.automatic()}</option>
      {options.map(({ choice, name, lang }) => (
        <option key={choice} value={choice} lang={lang}>
          {name}
        </option>
      ))}
    </select>
  );
}
