import type { GridView } from "./month-query";

/** Where each grid is. */
export const gridRoutes = {
  timeline: "/",
  favorites: "/favorites",
  recent: "/recent",
  archive: "/archive",
  trash: "/trash",
} as const satisfies Record<GridView, string>;

/** Where the viewer of each grid is, nested under it (design/frontend.md). */
export const viewerRoutes = {
  timeline: "/photos/$assetId",
  favorites: "/favorites/photos/$assetId",
  recent: "/recent/photos/$assetId",
  archive: "/archive/photos/$assetId",
  trash: "/trash/photos/$assetId",
} as const satisfies Record<GridView, string>;
