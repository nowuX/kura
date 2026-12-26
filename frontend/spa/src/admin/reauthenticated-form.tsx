import type { ComponentProps, ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { DialogClose, DialogFooter } from "@/components/ui/dialog";
import { fieldMessage, reauthenticationMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { YourPasswordField } from "./your-password-field";

/** The form of a dialog whose action asks for the owner's password again. */
export function ReauthenticatedForm({
  error,
  fields = [],
  submitLabel,
  submitVariant,
  isDisabled,
  onSubmit,
  children,
}: {
  error: unknown;
  /** The names of those in `children`, which show their own errors. */
  fields?: readonly string[];
  submitLabel: string;
  submitVariant?: ComponentProps<typeof Button>["variant"];
  isDisabled: boolean;
  /** Takes what was filled in and the owner's password. */
  onSubmit: (form: FormData, currentPassword: string) => void;
  children?: ReactNode;
}) {
  const passwordError = fieldMessage(error, "current_password");
  const isInField =
    passwordError !== undefined ||
    fields.some((field) => fieldMessage(error, field) !== undefined);
  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        const form = new FormData(event.currentTarget);
        onSubmit(form, String(form.get("current_password")));
      }}
    >
      {children}
      <YourPasswordField error={passwordError} />
      {error !== null && !isInField && (
        <p role="alert" className="text-destructive text-sm">
          {reauthenticationMessage(error)}
        </p>
      )}
      <DialogFooter>
        <DialogClose>{m.cancel()}</DialogClose>
        <Button type="submit" variant={submitVariant} disabled={isDisabled}>
          {submitLabel}
        </Button>
      </DialogFooter>
    </form>
  );
}
