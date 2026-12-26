import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useId, useState } from "react";
import { listUsersQueryKey } from "@/api/@tanstack/react-query.gen";
import {
  deleteUser,
  resetUserPassword,
  unlockUser,
  updateUser,
} from "@/api/sdk.gen";
import type {
  CurrentPassword,
  ResetPasswordRequest,
  User,
} from "@/api/types.gen";
import { Checkbox } from "@/components/checkbox";
import { CopyField } from "@/components/copy-field";
import { Field } from "@/components/field";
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
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogTitle,
} from "@/components/ui/dialog";
import { ApiError } from "@/errors/api-error";
import { errorMessage, fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { ReauthenticatedForm } from "./reauthenticated-form";

/** What the owner can do with a user, each with its dialog. */
export type UserAction =
  | "delete"
  | "disable"
  | "enable"
  | "reset_password"
  | "unlock";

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
    case "delete":
      return <DeleteUser {...props} />;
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
 * Sends an action on a user, and then `onDone` with its answer and the list up
 * to date. For a user who is no longer there, deleted meanwhile, there is
 * nothing to do, and no answer.
 */
function useUserAction<Body, Answer>(
  send: (body: Body) => Promise<Answer>,
  onDone: (answer: Answer | undefined) => void,
) {
  const queryClient = useQueryClient();
  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: listUsersQueryKey() });
  const { mutate, error, isPending } = useMutation({
    mutationFn: async (body: Body) => {
      try {
        return await send(body);
      } catch (error) {
        if (!(error instanceof ApiError && error.status === 404)) {
          throw error;
        }
        return undefined;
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
        <AlertDialogTitle>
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
        <DialogTitle>{m.enable_user({ name: user.name })}</DialogTitle>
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
        <DialogTitle>{m.unlock_sign_in_of({ name: user.name })}</DialogTitle>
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
        <DialogTitle>{m.reset_password_of({ name: user.name })}</DialogTitle>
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

/**
 * Deletes a user for good, once their name is typed. With a backup, it then
 * says where it is, until it is closed: no other screen does.
 */
function DeleteUser({ user, onClose, onCloseAutoFocus }: Props) {
  const [typedName, setTypedName] = useState("");
  const [backupPath, setBackupPath] = useState<string>();
  const remove = useUserAction(
    async ({
      hasBackup,
      ...body
    }: CurrentPassword & { hasBackup: boolean }) => {
      const { data } = await deleteUser({
        path: { id: user.id },
        query: hasBackup ? { backup: "true" } : undefined,
        body,
        throwOnError: true,
      });
      return data.backup_path;
    },
    (path) => {
      if (path === undefined) {
        onClose();
      } else {
        setBackupPath(path);
      }
    },
  );
  const note = useId();
  return (
    <Dialog
      open
      onOpenChange={() => {
        // Closed while it is sent, it would look canceled.
        if (!remove.isPending) {
          onClose();
        }
      }}
    >
      <DialogContent
        aria-describedby={backupPath === undefined ? note : undefined}
        onCloseAutoFocus={onCloseAutoFocus}
        onInteractOutside={(event) => {
          // A stray click would lose the path.
          if (backupPath !== undefined) {
            event.preventDefault();
          }
        }}
      >
        {backupPath === undefined ? (
          <>
            <DialogTitle>
              {m.delete_user_confirm({ name: user.name })}
            </DialogTitle>
            <p id={note} className="text-muted-foreground text-sm">
              {m.delete_user_detail()} {m.cannot_be_undone()}
            </p>
            <ReauthenticatedForm
              error={remove.error}
              submitLabel={m.delete_user()}
              submitVariant="destructive"
              isDisabled={
                remove.isPending || asShown(typedName) !== asShown(user.name)
              }
              onSubmit={(form, current_password) =>
                remove.run({
                  current_password,
                  hasBackup: form.has("backup"),
                })
              }
            >
              <Checkbox label={m.backup_first()} name="backup" defaultChecked />
              <Field
                label={m.confirm_name()}
                name="confirm_name"
                value={typedName}
                onChange={(event) => setTypedName(event.target.value)}
                autoComplete="off"
                autoCapitalize="none"
                spellCheck={false}
                required
              />
            </ReauthenticatedForm>
          </>
        ) : (
          <>
            <DialogTitle>{m.deleting_user({ name: user.name })}</DialogTitle>
            <CopyField
              label={m.backup_path()}
              hint={m.backup_path_hint()}
              value={backupPath}
            />
            <DialogFooter>
              <DialogClose>{m.close()}</DialogClose>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}

/** A name as the page shows it, where a run of spaces looks like one. */
function asShown(name: string): string {
  return name.normalize("NFC").trim().replace(/\s+/g, " ");
}
