import { useQuery } from "@tanstack/react-query";
import {
  EllipsisVertical,
  KeyRound,
  LockOpen,
  Trash2,
  UserCheck,
  UserX,
} from "lucide-react";
import { useRef, useState } from "react";
import { listUsersOptions } from "@/api/@tanstack/react-query.gen";
import type { User, UserState } from "@/api/types.gen";
import { Badge } from "@/components/badge";
import { ErrorNotice } from "@/components/error-notice";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { lastUseLabel } from "@/grid/dates";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { NewUser } from "./new-user";
import { type UserAction, UserActionDialog } from "./user-actions";

const STATES: Record<UserState, () => string> = {
  active: m.user_active,
  disabled: m.user_disabled,
  deleting: m.user_deleting,
};

const DELETING_REFRESH_MS = 5_000;

/** The action whose dialog is open, and the button that takes the focus back. */
interface OpenAction {
  action: UserAction;
  user: User;
  button: HTMLButtonElement | null;
}

/** The users of the server, and what the owner can do with them. */
export function Users() {
  return (
    <>
      <div>
        <NewUser />
      </div>
      <UserTable />
    </>
  );
}

function UserTable() {
  const users = useQuery({
    ...listUsersOptions(),
    // No event tells of what they do, so they are asked for each time.
    staleTime: 0,
    // Until nothing is left of the ones being deleted.
    refetchInterval: ({ state }) =>
      state.data?.items.some((user) => user.state === "deleting") &&
      DELETING_REFRESH_MS,
  });
  // Here and not in its row, which may lose its menu meanwhile.
  const [open, setOpen] = useState<OpenAction>();
  const table = useRef<HTMLTableElement>(null);
  if (users.isPending) {
    return <Loading />;
  }
  if (users.data === undefined) {
    return <ErrorNotice error={users.error} onRetry={() => users.refetch()} />;
  }
  return (
    <>
      <table
        ref={table}
        tabIndex={-1}
        aria-label={m.users()}
        className="w-full text-left text-sm outline-none"
      >
        <thead className="border-b text-muted-foreground">
          <tr>
            <Heading>{m.user_name()}</Heading>
            <Heading>{m.user_state()}</Heading>
            <Heading>{m.last_use()}</Heading>
            <td />
          </tr>
        </thead>
        <tbody className="divide-y">
          {users.data.items.map((user) => (
            <Row key={user.id} user={user} onAction={setOpen} />
          ))}
        </tbody>
      </table>
      {open && (
        <UserActionDialog
          action={open.action}
          user={open.user}
          onClose={() => setOpen(undefined)}
          onCloseAutoFocus={(event) => {
            event.preventDefault();
            const { button } = open;
            (button?.isConnected ? button : table.current)?.focus({
              preventScroll: true,
            });
          }}
        />
      )}
    </>
  );
}

function Heading({ children }: { children: string }) {
  return (
    <th scope="col" className="py-2 pr-2 sm:pr-4 font-medium">
      {children}
    </th>
  );
}

function Row({
  user,
  onAction,
}: {
  user: User;
  onAction: (open: OpenAction) => void;
}) {
  const { name, is_owner, state, sign_in_locked, last_used_at } = user;
  return (
    <tr>
      <th scope="row" className="py-3 pr-2 sm:pr-4 font-medium">
        <span className="flex flex-wrap items-center gap-x-2">
          <span className="wrap-anywhere min-w-0">{name}</span>
          {is_owner && <Badge>{m.owner()}</Badge>}
        </span>
      </th>
      <td className="py-3 pr-2 sm:pr-4">
        <p>{STATES[state]()}</p>
        {sign_in_locked && (
          <p className="text-destructive">{m.sign_in_locked()}</p>
        )}
      </td>
      <td className="py-3 pr-2 sm:pr-4 text-muted-foreground">
        {last_used_at === null ? m.never() : lastUseLabel(last_used_at)}
      </td>
      <td className="w-9 py-1.5">
        {!is_owner && state !== "deleting" && (
          <UserMenu user={user} onAction={onAction} />
        )}
      </td>
    </tr>
  );
}

/** What can be done with a user who is neither the owner nor being deleted. */
function UserMenu({
  user,
  onAction,
}: {
  user: User;
  onAction: (open: OpenAction) => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const open = (action: UserAction) =>
    onAction({ action, user, button: button.current });
  return (
    // Not modal, so the dialog it opens takes the focus.
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button
          ref={button}
          variant="ghost"
          size="icon"
          aria-label={m.user_menu({ name: user.name })}
          title={m.user_menu({ name: user.name })}
        >
          <EllipsisVertical aria-hidden />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        {user.sign_in_locked && (
          <DropdownMenuItem onSelect={() => open("unlock")}>
            <LockOpen aria-hidden />
            {m.unlock_sign_in()}
          </DropdownMenuItem>
        )}
        <DropdownMenuItem onSelect={() => open("reset_password")}>
          <KeyRound aria-hidden />
          {m.reset_password()}
        </DropdownMenuItem>
        {user.state === "disabled" ? (
          <DropdownMenuItem onSelect={() => open("enable")}>
            <UserCheck aria-hidden />
            {m.enable()}
          </DropdownMenuItem>
        ) : (
          <DropdownMenuItem onSelect={() => open("disable")}>
            <UserX aria-hidden />
            {m.disable()}
          </DropdownMenuItem>
        )}
        <DropdownMenuItem onSelect={() => open("delete")}>
          <Trash2 aria-hidden />
          {m.delete_user()}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
