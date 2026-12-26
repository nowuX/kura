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
  DialogContent,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { ReauthenticatedForm } from "./reauthenticated-form";

/** The button that creates a user, and its dialog. */
export function NewUser() {
  const queryClient = useQueryClient();
  const [isOpen, setIsOpen] = useState(false);
  const create = useMutation({
    ...createUserMutation(),
    // The passwords are not kept once they are no longer shown.
    gcTime: 0,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listUsersQueryKey() });
    },
  });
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
        <ReauthenticatedForm
          error={create.error}
          fields={["name", "password"]}
          submitLabel={m.create()}
          isDisabled={create.isPending}
          onSubmit={(form, current_password) =>
            create.mutate(
              {
                body: {
                  name: String(form.get("name")),
                  password: String(form.get("password")),
                  current_password,
                },
              },
              { onSuccess: () => setIsOpen(false) },
            )
          }
        >
          <Field
            label={m.user_name()}
            error={fieldMessage(create.error, "name")}
            name="name"
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            required
          />
          <HandedPasswordField
            label={m.password()}
            name="password"
            error={fieldMessage(create.error, "password")}
          />
        </ReauthenticatedForm>
      </DialogContent>
    </Dialog>
  );
}
