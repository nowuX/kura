import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { getRouteApi } from "@tanstack/react-router";
import { KeyRound, Monitor, Plus } from "lucide-react";
import { useRef, useState } from "react";
import {
  createApiKeyMutation,
  listTokensOptions,
  listTokensQueryKey,
  revokeSessionsMutation,
} from "@/api/@tanstack/react-query.gen";
import { revokeToken } from "@/api/sdk.gen";
import type { Token } from "@/api/types.gen";
import { Badge } from "@/components/badge";
import { CopyField } from "@/components/copy-field";
import { CurrentPasswordField } from "@/components/current-password-field";
import { ErrorNotice } from "@/components/error-notice";
import { Field } from "@/components/field";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { ApiError } from "@/errors/api-error";
import {
  errorMessage,
  fieldMessage,
  reauthenticationMessage,
} from "@/errors/messages";
import { lastUseLabel } from "@/grid/dates";
import { m } from "@/paraglide/messages";
import { LOGOUT_KEY } from "@/session";
import { Loading } from "./loading";

const shell = getRouteApi("/shell");

/**
 * The user's sessions and API keys. No event tells of those other devices
 * make or end, so they are asked for each time they are shown.
 */
export function useTokens() {
  return useQuery({ ...listTokensOptions(), staleTime: 0 });
}

/** The sessions and API keys, and what can be done with them. */
export function Devices() {
  const queryClient = useQueryClient();
  const endOthers = useMutation({
    ...revokeSessionsMutation(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listTokensQueryKey() });
    },
  });
  return (
    <>
      <div className="flex flex-wrap gap-2">
        <NewKey />
        <Button
          variant="outline"
          disabled={endOthers.isPending}
          onClick={() => endOthers.mutate({})}
        >
          {m.end_other_sessions()}
        </Button>
      </div>
      {endOthers.isError && (
        <p role="alert" className="text-destructive text-sm">
          {errorMessage(endOthers.error)}
        </p>
      )}
      <DeviceList />
    </>
  );
}

function DeviceList() {
  const tokens = useTokens();
  const list = useRef<HTMLUListElement>(null);
  if (tokens.isPending) {
    return <Loading />;
  }
  if (tokens.data === undefined) {
    return (
      <ErrorNotice error={tokens.error} onRetry={() => tokens.refetch()} />
    );
  }
  return (
    <ul
      ref={list}
      tabIndex={-1}
      aria-label={m.devices()}
      className="divide-y outline-none"
    >
      {tokens.data.items.map((token) => (
        <li key={token.id} className="grid gap-1 py-3 text-sm">
          <Device token={token} takeFocus={() => list.current?.focus()} />
        </li>
      ))}
    </ul>
  );
}

function Device({
  token,
  takeFocus,
}: {
  token: Token;
  /** Moves the focus to the list, when what had it goes away. */
  takeFocus: () => void;
}) {
  const { id, name, kind, current, last_used_at } = token;
  const isKey = kind === "api_key";
  const Icon = isKey ? KeyRound : Monitor;
  return (
    <div className="flex items-center gap-3">
      <Icon aria-hidden className="size-5 shrink-0 text-muted-foreground" />
      <div className="mr-auto min-w-0">
        <p className="flex flex-wrap items-center gap-x-2">
          <span className="wrap-anywhere min-w-0 font-medium">{name}</span>
          {current && <Badge>{m.this_device()}</Badge>}
        </p>
        <p className="text-muted-foreground">
          {isKey ? m.api_key() : m.session()}
          {" · "}
          {m.last_used({ date: lastUseLabel(last_used_at) })}
        </p>
      </div>
      {isKey ? (
        <RevokeKey id={id} name={name} takeFocus={takeFocus} />
      ) : (
        <EndSession
          id={id}
          name={name}
          isCurrent={current}
          takeFocus={takeFocus}
        />
      )}
    </div>
  );
}

/** Ends a session or a key; one already ended from elsewhere is just gone. */
async function endToken(id: string) {
  try {
    await revokeToken({ path: { id }, throwOnError: true });
  } catch (error) {
    if (!(error instanceof ApiError && error.status === 404)) {
      throw error;
    }
  }
}

/** Ends a session without asking; the current one logs out. */
function EndSession({
  id,
  name,
  isCurrent,
  takeFocus,
}: {
  id: string;
  name: string;
  isCurrent: boolean;
  takeFocus: () => void;
}) {
  const queryClient = useQueryClient();
  const { session } = shell.useRouteContext();
  const end = useMutation({
    mutationFn: () => endToken(id),
    ...(isCurrent && { mutationKey: LOGOUT_KEY }),
    onSuccess: () => {
      if (isCurrent) {
        session.finish();
      } else {
        queryClient.invalidateQueries({ queryKey: listTokensQueryKey() });
      }
    },
  });
  const button = useRef<HTMLButtonElement>(null);
  return (
    <div className="grid justify-items-end gap-1">
      <Button
        ref={button}
        variant="outline"
        aria-label={m.end_session_named({ name })}
        disabled={end.isPending || end.isSuccess}
        onClick={() =>
          end.mutate(undefined, {
            onSuccess: () => {
              // Disabled, it may have lost the focus already.
              const { activeElement, body } = document;
              if (activeElement === button.current || activeElement === body) {
                takeFocus();
              }
            },
          })
        }
      >
        {m.end_session()}
      </Button>
      {end.isError && (
        <p role="alert" className="text-right text-destructive">
          {errorMessage(end.error)}
        </p>
      )}
    </div>
  );
}

/** Asks first: what uses the key stops working. */
function RevokeKey({
  id,
  name,
  takeFocus,
}: {
  id: string;
  name: string;
  takeFocus: () => void;
}) {
  const queryClient = useQueryClient();
  const [isOpen, setIsOpen] = useState(false);
  const revoke = useMutation({
    mutationFn: () => endToken(id),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listTokensQueryKey() });
    },
  });
  return (
    <AlertDialog
      open={isOpen}
      onOpenChange={(isOpening) => {
        revoke.reset();
        setIsOpen(isOpening);
      }}
    >
      <AlertDialogTrigger asChild>
        <Button variant="outline" aria-label={m.revoke_named({ name })}>
          {m.revoke()}
        </Button>
      </AlertDialogTrigger>
      <AlertDialogContent
        onCloseAutoFocus={(event) => {
          if (revoke.isSuccess) {
            // The button goes with its key.
            event.preventDefault();
            takeFocus();
          }
        }}
      >
        <AlertDialogTitle>{m.revoke_confirm({ name })}</AlertDialogTitle>
        <AlertDialogDescription>
          {m.revoke_detail({ name })}
        </AlertDialogDescription>
        {revoke.isError && (
          <p role="alert" className="text-destructive text-sm">
            {errorMessage(revoke.error)}
          </p>
        )}
        <AlertDialogFooter>
          <AlertDialogCancel>{m.cancel()}</AlertDialogCancel>
          <Button
            variant="destructive"
            disabled={revoke.isPending}
            onClick={() =>
              revoke.mutate(undefined, { onSuccess: () => setIsOpen(false) })
            }
          >
            {m.revoke()}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** The button that creates an API key, and its dialog, which then shows it. */
function NewKey() {
  const queryClient = useQueryClient();
  const [isOpen, setIsOpen] = useState(false);
  const create = useMutation({
    ...createApiKeyMutation(),
    // The secret is not kept once it is no longer shown.
    gcTime: 0,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listTokensQueryKey() });
    },
  });
  const nameError = fieldMessage(create.error, "name");
  const passwordError = fieldMessage(create.error, "current_password");
  return (
    <Dialog
      open={isOpen}
      onOpenChange={(isOpening) => {
        // Closed while it is sent, the key would be there and its secret lost.
        if (!create.isPending) {
          create.reset();
          setIsOpen(isOpening);
        }
      }}
    >
      <DialogTrigger asChild>
        <Button variant="outline">
          <Plus aria-hidden />
          {m.new_api_key()}
        </Button>
      </DialogTrigger>
      <DialogContent
        aria-describedby={undefined}
        onInteractOutside={(event) => {
          // A stray click would lose the secret for good.
          if (create.isSuccess) {
            event.preventDefault();
          }
        }}
      >
        <DialogTitle>{m.new_api_key()}</DialogTitle>
        {create.isSuccess ? (
          <>
            <CopyField
              label={m.api_key()}
              hint={m.api_key_once()}
              value={create.data.secret}
            />
            <DialogFooter>
              <DialogClose>{m.close()}</DialogClose>
            </DialogFooter>
          </>
        ) : (
          <form
            className="grid gap-4"
            onSubmit={(event) => {
              event.preventDefault();
              const form = new FormData(event.currentTarget);
              create.mutate({
                body: {
                  name: String(form.get("name")),
                  current_password: String(form.get("current_password")),
                },
              });
            }}
          >
            <Field
              label={m.api_key_name()}
              hint={m.api_key_name_hint()}
              error={nameError}
              name="name"
              autoComplete="off"
              required
            />
            <CurrentPasswordField error={passwordError} />
            {create.isError &&
              nameError === undefined &&
              passwordError === undefined && (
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
        )}
      </DialogContent>
    </Dialog>
  );
}
