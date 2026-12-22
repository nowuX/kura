import { useQuery } from "@tanstack/react-query";
import { listUsersOptions } from "@/api/@tanstack/react-query.gen";
import type { User, UserState } from "@/api/types.gen";
import { Badge } from "@/components/badge";
import { ErrorNotice } from "@/components/error-notice";
import { lastUseLabel } from "@/grid/dates";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { NewUser } from "./new-user";

const STATES: Record<UserState, () => string> = {
  active: m.user_active,
  disabled: m.user_disabled,
  deleting: m.user_deleting,
};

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
  // No event tells of what they do, so they are asked for each time.
  const users = useQuery({ ...listUsersOptions(), staleTime: 0 });
  if (users.isPending) {
    return <Loading />;
  }
  if (users.data === undefined) {
    return <ErrorNotice error={users.error} onRetry={() => users.refetch()} />;
  }
  return (
    <table aria-label={m.users()} className="w-full text-left text-sm">
      <thead className="border-b text-muted-foreground">
        <tr>
          <Heading>{m.user_name()}</Heading>
          <Heading>{m.user_state()}</Heading>
          <Heading>{m.last_use()}</Heading>
        </tr>
      </thead>
      <tbody className="divide-y">
        {users.data.items.map((user) => (
          <Row key={user.id} user={user} />
        ))}
      </tbody>
    </table>
  );
}

function Heading({ children }: { children: string }) {
  return (
    <th scope="col" className="py-2 pr-4 font-medium">
      {children}
    </th>
  );
}

function Row({ user }: { user: User }) {
  const { name, is_owner, state, sign_in_locked, last_used_at } = user;
  return (
    <tr>
      <th scope="row" className="py-3 pr-4 font-medium">
        <span className="flex flex-wrap items-center gap-x-2">
          <span className="wrap-anywhere min-w-0">{name}</span>
          {is_owner && <Badge>{m.owner()}</Badge>}
        </span>
      </th>
      <td className="py-3 pr-4">
        <p>{STATES[state]()}</p>
        {sign_in_locked && (
          <p className="text-destructive">{m.sign_in_locked()}</p>
        )}
      </td>
      <td className="py-3 text-muted-foreground">
        {last_used_at === null ? m.never() : lastUseLabel(last_used_at)}
      </td>
    </tr>
  );
}
