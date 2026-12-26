import type { QueryClient } from "@tanstack/react-query";
import { Link, notFound, Outlet } from "@tanstack/react-router";
import { meOptions } from "@/api/@tanstack/react-query.gen";
import { m } from "@/paraglide/messages";

const TAB =
  "-mb-px border-transparent border-b-2 px-1 py-2 font-medium text-muted-foreground text-sm outline-none focus-visible:ring-3 focus-visible:ring-ring/50 aria-[current=page]:border-foreground aria-[current=page]:text-foreground";

/** To anyone but the owner, the panel does not exist. */
export async function requireOwner(queryClient: QueryClient): Promise<void> {
  const { is_owner } = await queryClient.ensureQueryData(meOptions());
  if (!is_owner) {
    throw notFound();
  }
}

/** What the owner manages the server with (design/frontend-screens.md). */
export function AdminPanel() {
  return (
    <div className="mx-auto flex w-full max-w-4xl flex-col gap-4">
      <h1 className="font-medium text-lg">{m.administration()}</h1>
      <nav aria-label={m.administration()} className="flex gap-4 border-b">
        <Link to="/admin/users" className={TAB}>
          {m.users()}
        </Link>
        <Link to="/admin/jobs" className={TAB}>
          {m.jobs()}
        </Link>
      </nav>
      <Outlet />
    </div>
  );
}
