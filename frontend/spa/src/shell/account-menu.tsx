import { useMutation, useSuspenseQuery } from "@tanstack/react-query";
import { getRouteApi, Link } from "@tanstack/react-router";
import { CircleUser, LogOut, ShieldUser } from "lucide-react";
import { logoutMutation, meOptions } from "@/api/@tanstack/react-query.gen";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { errorMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { LOGOUT_KEY } from "@/session";

const shell = getRouteApi("/shell");

export function AccountMenu() {
  const { data: me } = useSuspenseQuery(meOptions());
  const { session } = shell.useRouteContext();
  const logout = useMutation({
    ...logoutMutation(),
    mutationKey: LOGOUT_KEY,
    onSuccess: () => session.finish(),
  });
  return (
    <DropdownMenu onOpenChange={() => logout.isError && logout.reset()}>
      <DropdownMenuTrigger asChild>
        <Button
          variant="outline"
          size="icon"
          aria-label={m.account_menu()}
          className="rounded-full"
        >
          {initial(me.name)}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="max-w-64">
        <DropdownMenuLabel>{me.name}</DropdownMenuLabel>
        <DropdownMenuSeparator />
        <DropdownMenuItem asChild>
          <Link to="/account">
            <CircleUser aria-hidden />
            {m.account()}
          </Link>
        </DropdownMenuItem>
        {me.is_owner && (
          <DropdownMenuItem asChild>
            <Link to="/admin/users">
              <ShieldUser aria-hidden />
              {m.administration()}
            </Link>
          </DropdownMenuItem>
        )}
        <DropdownMenuItem
          disabled={logout.isPending}
          onSelect={(event) => {
            // Stays open, for the error when there is one.
            event.preventDefault();
            logout.mutate({});
          }}
        >
          <LogOut aria-hidden />
          {m.log_out()}
        </DropdownMenuItem>
        {logout.isError && (
          <p role="alert" className="px-2 py-1.5 text-sm text-destructive">
            {errorMessage(logout.error)}
          </p>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function initial(name: string): string {
  return (Array.from(name)[0] ?? "").toLocaleUpperCase();
}
