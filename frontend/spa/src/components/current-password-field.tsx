import { useSuspenseQuery } from "@tanstack/react-query";
import { meOptions } from "@/api/@tanstack/react-query.gen";
import { m } from "@/paraglide/messages";
import { Field } from "./field";

/**
 * The user's own password, `current_password` in the form, for the actions
 * that ask for it again (design/accounts.md).
 */
export function CurrentPasswordField({ error }: { error?: string }) {
  const { data: me } = useSuspenseQuery(meOptions());
  return (
    <>
      {/* Tells password managers whose password it is. */}
      <input
        hidden
        readOnly
        autoComplete="username"
        name="user"
        value={me.name}
      />
      <Field
        label={m.current_password()}
        error={error}
        name="current_password"
        type="password"
        autoComplete="current-password"
        required
      />
    </>
  );
}
