import { Field } from "@/components/field";
import { Button } from "@/components/ui/button";
import { DialogClose, DialogFooter } from "@/components/ui/dialog";
import { errorMessage, fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";

/**
 * Asks for an album's name, inside a dialog. `api` checks it: its errors for
 * the field are marked on it, and the rest show under it.
 */
export function AlbumNameForm({
  defaultValue,
  error,
  submitLabel,
  isDisabled,
  onSubmit,
}: {
  defaultValue?: string;
  /** Why the last try failed, if it did. */
  error: unknown;
  submitLabel: string;
  isDisabled: boolean;
  onSubmit: (name: string) => void;
}) {
  const nameError = fieldMessage(error, "name");
  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        const form = new FormData(event.currentTarget);
        onSubmit(String(form.get("name")));
      }}
    >
      <Field
        label={m.album_name()}
        error={nameError}
        name="name"
        defaultValue={defaultValue}
        autoComplete="off"
        required
      />
      {Boolean(error) && nameError === undefined && (
        <p role="alert" className="text-destructive text-sm">
          {errorMessage(error)}
        </p>
      )}
      <DialogFooter>
        <DialogClose>{m.cancel()}</DialogClose>
        <Button type="submit" disabled={isDisabled}>
          {submitLabel}
        </Button>
      </DialogFooter>
    </form>
  );
}
