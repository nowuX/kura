import type { QueryClient } from "@tanstack/react-query";
import { bulk } from "@/api/sdk.gen";
import type { BulkAction } from "@/api/types.gen";
import { type GridView, monthOptions } from "./month-query";
import type { Selected } from "./selection";

/** The most ids one bulk request takes (design/api.md#assets). */
export const BULK_LIMIT = 1000;

/** What the selection bar offers in a view (design/frontend-screens.md). */
export type BarAction =
  | "toggle_favorite"
  | "remove_favorite"
  | "archive"
  | "unarchive"
  | "trash"
  | "download"
  | "restore"
  | "purge";

export function barActionsOf(view: GridView): readonly BarAction[] {
  switch (view) {
    case "timeline":
    case "recent":
      return ["toggle_favorite", "archive", "trash", "download"];
    case "favorites":
      return ["remove_favorite", "archive", "trash", "download"];
    case "archive":
      return ["toggle_favorite", "unarchive", "trash", "download"];
    case "trash":
      return ["restore", "purge"];
  }
}

/**
 * Whether `action` takes its assets out of `view`, so they leave the
 * selection; favoriting elsewhere keeps them in it.
 */
export function leavesView(view: GridView, action: BulkAction): boolean {
  switch (action) {
    case "favorite":
      return false;
    case "unfavorite":
      return view === "favorites";
    default:
      return true;
  }
}

/**
 * Whether every selected asset is a favorite, as far as the loaded months of
 * `view` tell; one not loaded counts as not a favorite.
 */
export function isAllFavorite(
  queryClient: QueryClient,
  view: GridView,
  selected: Selected,
): boolean {
  if (selected.size === 0) {
    return false;
  }
  const favorites = new Set<string>();
  for (const month of new Set(selected.values())) {
    const data = queryClient.getQueryData(monthOptions(month, view).queryKey);
    for (const { items } of data?.pages ?? []) {
      for (const { id, favorite } of items) {
        if (favorite) {
          favorites.add(id);
        }
      }
    }
  }
  return [...selected.keys()].every((id) => favorites.has(id));
}

/**
 * Applies `action` to `ids` in requests of at most [`BULK_LIMIT`] ids, one
 * after the other, calling `done` after each; the first that fails stops the
 * rest and throws, the earlier ones staying done.
 */
export async function runBulk(
  ids: readonly string[],
  action: BulkAction,
  done: (batch: readonly string[]) => void,
): Promise<void> {
  for (let start = 0; start < ids.length; start += BULK_LIMIT) {
    const batch = ids.slice(start, start + BULK_LIMIT);
    await bulk({ body: { action, ids: batch }, throwOnError: true });
    done(batch);
  }
}
