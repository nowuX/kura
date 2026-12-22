import { Field } from "@/components/field";
import { m } from "@/paraglide/messages";

/**
 * The owner's own password, `current_password` in the form, for the admin
 * actions that ask for it again (design/accounts.md). It does not say whose it
 * is: beside another user's new password, a password manager would offer to
 * save that one as the owner's.
 */
export function YourPasswordField({ error }: { error?: string }) {
  return (
    <Field
      label={m.your_password()}
      error={error}
      name="current_password"
      type="password"
      autoComplete="current-password"
      required
    />
  );
}
