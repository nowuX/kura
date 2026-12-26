import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useId } from "react";
import { listUsersQueryKey } from "@/api/@tanstack/react-query.gen";
import { resetUserPassword, unlockUser, updateUser } from "@/api/sdk.gen";
import type { ResetPasswordRequest, User } from "@/api/types.gen";
import { Checkbox } from "@/components/checkbox";
import { HandedPasswordField } from "@/components/new-password-field";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { ApiError } from "@/errors/api-error";
import { errorMessage, fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { ReauthenticatedForm } from "./reauthenticated-form";

/** What the owner can do with a user, each with its dialog. */
export type UserAction = "disable" | "enable" | "reset_password" | "unlock";

interface Props {
  user: User;
  onClose: () => void;
  /** Once closed, to say where the focus goes. */
  onCloseAutoFocus: (event: Event) => void;
}

/** The dialog of an action, open for as long as it is drawn. */
export function UserActionDialog({
  action,
  ...props
}: Props & { action: UserAction }) {
  switch (action) {
    case "disable":
      return <DisableUser {...props} />;
    case "enable":
      return <EnableUser {...props} />;
    case "reset_password":
      return <ResetPassword {...props} />;
    case "unlock":
      return <UnlockSignIn {...props} />;
  }
}

/**
 * Sends an action on a user, and then `onDone`, with the list up to date. For
 * a user who is no longer there, deleted meanwhile, there is nothing to do.
 */
function useUserAction<Body>(
  send: (body: Body) => Promise<unknown>,
  onDone: () => void,
) {
  const queryClient = useQueryClient();
  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: listUsersQueryKey() });
  const { mutate, error, isPending } = useMutation({
    mutationFn: async (body: Body) => {
      try {
        await send(body);
      } catch (error) {
        if (!(error instanceof ApiError && error.status === 404)) {
          throw error;
        }
      }
    },
    // The passwords are not kept once they are no longer shown.
    gcTime: 0,
    onSuccess: refresh,
    onError: () => {
      // Not waited for. The user may be being deleted.
      refresh();
    },
  });
  return {
    run: (body: Body) => mutate(body, { onSuccess: onDone }),
    error,
    isPending,
  };
}

/** Asks first, with no password: it gives no access to anyone. */
function DisableUser({ user, onClose, onCloseAutoFocus }: Props) {
  const disable = useUserAction(
    () =>
      updateUser({
        path: { id: user.id },
        body: { disabled: true },
        throwOnError: true,
      }),
    onClose,
  );
  return (
    <AlertDialog open onOpenChange={onClose}>
      <AlertDialogContent onCloseAutoFocus={onCloseAutoFocus}>
        <AlertDialogTitle className="wrap-anywhere">
          {m.disable_confirm({ name: user.name })}
        </AlertDialogTitle>
        <AlertDialogDescription>{m.disable_detail()}</AlertDialogDescription>
        {disable.error && (
          <p role="alert" className="text-destructive text-sm">
            {errorMessage(disable.error)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>{m.cancel()}</AlertDialogCancel>
          <Button
            variant="destructive"
            disabled={disable.isPending}
            onClick={() => disable.run(undefined)}
          >
            {m.disable()}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function EnableUser({ user, onClose, onCloseAutoFocus }: Props) {
  const enable = useUserAction(
    (current_password: string) =>
      updateUser({
        path: { id: user.id },
        body: { disabled: false, current_password },
        throwOnError: true,
      }),
    onClose,
  );
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent
        aria-describedby={undefined}
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <DialogTitle className="wrap-anywhere">
          {m.enable_user({ name: user.name })}
        </DialogTitle>
        <ReauthenticatedForm
          error={enable.error}
          submitLabel={m.enable()}
          isDisabled={enable.isPending}
          onSubmit={(_, currentPassword) => enable.run(currentPassword)}
        />
      </DialogContent>
    </Dialog>
  );
}

function UnlockSignIn({ user, onClose, onCloseAutoFocus }: Props) {
  const unlock = useUserAction(
    (current_password: string) =>
      unlockUser({
        path: { id: user.id },
        body: { current_password },
        throwOnError: true,
      }),
    onClose,
  );
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent
        aria-describedby={undefined}
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <DialogTitle className="wrap-anywhere">
          {m.unlock_sign_in_of({ name: user.name })}
        </DialogTitle>
        <ReauthenticatedForm
          error={unlock.error}
          submitLabel={m.unlock_sign_in()}
          isDisabled={unlock.isPending}
          onSubmit={(_, currentPassword) => unlock.run(currentPassword)}
        />
      </DialogContent>
    </Dialog>
  );
}

/** Sets a password to hand over, which is not shown again. */
function ResetPassword({ user, onClose, onCloseAutoFocus }: Props) {
  const reset = useUserAction(
    (body: ResetPasswordRequest) =>
      resetUserPassword({ path: { id: user.id }, body, throwOnError: true }),
    onClose,
  );
  const note = useId();
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent
        aria-describedby={note}
        onCloseAutoFocus={onCloseAutoFocus}
      >
        <DialogTitle className="wrap-anywhere">
          {m.reset_password_of({ name: user.name })}
        </DialogTitle>
        <p id={note} className="text-muted-foreground text-sm">
          {m.reset_password_note()}
        </p>
        <ReauthenticatedForm
          error={reset.error}
          fields={["password"]}
          submitLabel={m.reset_password()}
          isDisabled={reset.isPending}
          onSubmit={(form, current_password) =>
            reset.run({
              password: String(form.get("password")),
              revoke_keys: form.has("revoke_keys"),
              current_password,
            })
          }
        >
          <HandedPasswordField
            label={m.new_password()}
            name="password"
            error={fieldMessage(reset.error, "password")}
          />
          <Checkbox label={m.revoke_keys()} name="revoke_keys" defaultChecked />
        </ReauthenticatedForm>
      </DialogContent>
    </Dialog>
  );
}
