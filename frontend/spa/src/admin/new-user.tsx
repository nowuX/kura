import { useMutation, useQueryClient } from "@tanstack/react-query";
import { UserPlus } from "lucide-react";
import { useState } from "react";
import {
  createUserMutation,
  listUsersQueryKey,
} from "@/api/@tanstack/react-query.gen";
import { Field } from "@/components/field";
import { HandedPasswordField } from "@/components/new-password-field";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { fieldMessage, reauthenticationMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { YourPasswordField } from "./your-password-field";

/** The button that creates a user, and its dialog. */
export function NewUser() {
  const queryClient = useQueryClient();
  const [isOpen, setIsOpen] = useState(false);
  const create = useMutation({
    ...createUserMutation(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listUsersQueryKey() });
    },
  });
  const nameError = fieldMessage(create.error, "name");
  const passwordError = fieldMessage(create.error, "password");
  const yourPasswordError = fieldMessage(create.error, "current_password");
  const hasFieldError =
    nameError !== undefined ||
    passwordError !== undefined ||
    yourPasswordError !== undefined;
  return (
    <Dialog
      open={isOpen}
      onOpenChange={(isOpening) => {
        create.reset();
        setIsOpen(isOpening);
      }}
    >
      <DialogTrigger asChild>
        <Button>
          <UserPlus aria-hidden />
          {m.new_user()}
        </Button>
      </DialogTrigger>
      <DialogContent aria-describedby={undefined}>
        <DialogTitle>{m.new_user()}</DialogTitle>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            const form = new FormData(event.currentTarget);
            create.mutate(
              {
                body: {
                  name: String(form.get("name")),
                  password: String(form.get("password")),
                  current_password: String(form.get("current_password")),
                },
              },
              { onSuccess: () => setIsOpen(false) },
            );
          }}
        >
          <Field
            label={m.user_name()}
            error={nameError}
            name="name"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            required
          />
          <HandedPasswordField
            label={m.password()}
            name="password"
            error={passwordError}
          />
          <YourPasswordField error={yourPasswordError} />
          {create.isError && !hasFieldError && (
            <p role="alert" className="text-destructive text-sm">
              {reauthenticationMessage(create.error)}
            </p>
          )}
          <DialogFooter>
            <DialogClose>{m.cancel()}</DialogClose>
            <Button type="submit" disabled={create.isPending}>
              {m.create()}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
