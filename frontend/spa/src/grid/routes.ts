import type { NavigateOptions } from "@tanstack/react-router";
import type { ViewName } from "@/api/types.gen";
import { albumOf, type GridView } from "./month-query";

/** Where each grid but the albums' is. */
const gridRoutes = {
  timeline: "/",
  favorites: "/favorites",
  recent: "/recent",
  archive: "/archive",
  trash: "/trash",
} as const satisfies Record<"timeline" | ViewName, string>;

/** Where the viewer of each of those is, nested under it (design/frontend.md). */
const viewerRoutes = {
  timeline: "/photos/$assetId",
  favorites: "/favorites/photos/$assetId",
  recent: "/recent/photos/$assetId",
  archive: "/archive/photos/$assetId",
  trash: "/trash/photos/$assetId",
} as const satisfies Record<"timeline" | ViewName, string>;

/** Where a grid is. */
export function gridLocation(view: GridView): NavigateOptions {
  const albumId = albumOf(view);
  return albumId === undefined
    ? { to: gridRoutes[view as "timeline" | ViewName] }
    : { to: "/albums/$albumId", params: { albumId } };
}

/** Where the viewer of a grid shows an asset, nested under the grid. */
export function viewerLocation(
  view: GridView,
  assetId: string,
): NavigateOptions {
  const albumId = albumOf(view);
  return albumId === undefined
    ? {
        to: viewerRoutes[view as "timeline" | ViewName],
        params: { assetId },
      }
    : { to: "/albums/$albumId/photos/$assetId", params: { albumId, assetId } };
}
