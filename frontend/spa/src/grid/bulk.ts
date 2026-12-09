import type { QueryClient } from "@tanstack/react-query";
import { bulk } from "@/api/sdk.gen";
import type { BulkAction } from "@/api/types.gen";
import { type GridView, isAlbumView, monthOptions } from "./month-query";
import type { Selected } from "./selection";

/** The most ids one bulk request takes (design/api.md#assets). */
export const BULK_LIMIT = 1000;

/** What the selection bar offers in a view (design/frontend-screens.md). */
export type BarAction =
  | "toggle_favorite"
  | "toggle_archive"
  | "add_to_album"
  | "remove_from_album"
  | "remove_favorite"
  | "archive"
  | "unarchive"
  | "trash"
  | "download"
  | "restore"
  | "purge";

export function barActionsOf(view: GridView): readonly BarAction[] {
  if (isAlbumView(view)) {
    // Albums mix archived assets with the rest; removing from the album and
    // moving to the trash are at opposite ends, never confused.
    return [
      "remove_from_album",
      "toggle_favorite",
      "toggle_archive",
      "add_to_album",
      "download",
      "trash",
    ];
  }
  switch (view) {
    case "timeline":
    case "recent":
      return [
        "toggle_favorite",
        "archive",
        "add_to_album",
        "trash",
        "download",
      ];
    case "favorites":
      return [
        "remove_favorite",
        "archive",
        "add_to_album",
        "trash",
        "download",
      ];
    case "archive":
      return [
        "toggle_favorite",
        "unarchive",
        "add_to_album",
        "trash",
        "download",
      ];
    case "trash":
      return ["restore", "purge"];
  }
}

/**
 * Whether `action` takes its assets out of `view`, so they leave the
 * selection; favoriting elsewhere and adding to an album keep them in it, and
 * in an album archiving too.
 */
export function leavesView(view: GridView, action: BulkAction): boolean {
  switch (action) {
    case "favorite":
    case "album_add":
      return false;
    case "unfavorite":
      return view === "favorites";
    case "archive":
    case "unarchive":
      return !isAlbumView(view);
    default:
      return true;
  }
}

/**
 * Whether every selected asset has `flag` set, as far as the loaded months of
 * `view` tell; one not loaded counts as not having it.
 */
export function isAllFlagged(
  queryClient: QueryClient,
  view: GridView,
  selected: Selected,
  flag: "favorite" | "archived",
): boolean {
  if (selected.size === 0) {
    return false;
  }
  const flagged = new Set<string>();
  for (const month of new Set(selected.values())) {
    const data = queryClient.getQueryData(monthOptions(month, view).queryKey);
    for (const { items } of data?.pages ?? []) {
      for (const item of items) {
        if (item[flag]) {
          flagged.add(item.id);
        }
      }
    }
  }
  return [...selected.keys()].every((id) => flagged.has(id));
}

/**
 * Applies `action` to `ids` in requests of at most [`BULK_LIMIT`] ids, one
 * after the other, calling `done` after each; the first that fails stops the
 * rest and throws, the earlier ones staying done. `album` is the one
 * `album_add` and `album_remove` act on.
 */
export async function runBulk(
  ids: readonly string[],
  action: BulkAction,
  done: (batch: readonly string[]) => void,
  album?: string,
): Promise<void> {
  for (let start = 0; start < ids.length; start += BULK_LIMIT) {
    const batch = ids.slice(start, start + BULK_LIMIT);
    await bulk({ body: { action, ids: batch, album }, throwOnError: true });
    done(batch);
  }
}
