import { useQuery } from "@tanstack/react-query";
import { getRouteApi, Link, Outlet } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import type { ReactNode } from "react";
import { serverOptions } from "@/api/@tanstack/react-query.gen";
import type { ViewName } from "@/api/types.gen";
import { ErrorNotice } from "@/components/error-notice";
import { SelectionContext, useNewSelection } from "@/grid/selection";
import { SelectionBar } from "@/grid/selection-bar";
import { ViewGrid } from "@/grid/timeline";
import { m } from "@/paraglide/messages";
import { libraryItems } from "@/shell/library-items";
import { DropTarget } from "@/uploads/drop-target";
import { EmptyTrash } from "./empty-trash";

const shell = getRouteApi("/shell");

/** On phones, the screens of the Library (design/frontend-screens.md). */
export function Library() {
  return (
    <>
      <h1 className="mb-2 font-medium text-lg">{m.nav_library()}</h1>
      <ul className="divide-y">
        {libraryItems.map(({ to, Icon, label }) => (
          <li key={to}>
            <Link
              to={to}
              className="flex h-12 items-center gap-3 rounded-md px-1 outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
            >
              <Icon aria-hidden className="size-5 text-muted-foreground" />
              <span className="flex-1">{label()}</span>
              <ChevronRight
                aria-hidden
                className="size-4 text-muted-foreground"
              />
            </Link>
          </li>
        ))}
      </ul>
    </>
  );
}

export function Favorites() {
  return (
    <LibraryView
      view="favorites"
      title={m.nav_favorites()}
      empty={m.favorites_empty()}
    />
  );
}

export function Recent() {
  return (
    <LibraryView view="recent" title={m.nav_recent()} empty={m.no_photos()} />
  );
}

export function Archive() {
  return (
    <LibraryView
      view="archive"
      title={m.nav_archive()}
      empty={m.archive_empty()}
    />
  );
}

/** Files dropped on it are not taken: an upload would not show there. */
export function Trash() {
  const server = useQuery(serverOptions());
  const retentionDays = server.data?.trash_retention_days;
  return (
    <LibraryView
      view="trash"
      title={m.nav_trash()}
      empty={m.trash_empty()}
      retentionDays={retentionDays}
      action={<EmptyTrash />}
      note={
        retentionDays !== undefined ? (
          <p className="text-muted-foreground text-sm">
            {m.trash_note({ count: retentionDays })}
          </p>
        ) : (
          server.isError && (
            <ErrorNotice
              error={server.error}
              onRetry={() => server.refetch()}
            />
          )
        )
      }
    />
  );
}

function LibraryView({
  view,
  title,
  empty,
  retentionDays,
  action,
  note,
}: {
  view: ViewName;
  title: string;
  empty: string;
  retentionDays?: number;
  /** The header's own action, at its right. */
  action?: ReactNode;
  note?: ReactNode;
}) {
  const { uploads } = shell.useRouteContext();
  // Kept while the viewer opens over the grid, cleared on another view.
  const selection = useNewSelection(view);
  return (
    <SelectionContext value={selection}>
      <div className="mb-2 flex flex-col gap-1">
        <div className="flex min-h-9 flex-wrap items-center justify-between gap-2">
          <h1 className="font-medium text-lg">{title}</h1>
          {action}
        </div>
        {note}
      </div>
      <SelectionBar view={view} />
      <ViewGrid view={view} empty={empty} retentionDays={retentionDays} />
      {view !== "trash" && <DropTarget uploads={uploads} />}
      {/* The viewer, over the grid, so "back" returns to the same place. */}
      <Outlet />
    </SelectionContext>
  );
}
