import type { QueryClient } from "@tanstack/react-query";
import {
  bucketInfiniteOptions,
  bucketsOptions,
} from "@/api/@tanstack/react-query.gen";
import type { BucketPage, ViewName } from "@/api/types.gen";

/** A grid: the timeline, one of the views of the library, or an album. */
export type GridView = "timeline" | ViewName | AlbumView;

/** The grid of an album, by its id. */
export type AlbumView = `album:${string}`;

export const LIBRARY_VIEWS: readonly ViewName[] = [
  "favorites",
  "recent",
  "archive",
  "trash",
];

export function albumView(id: string): AlbumView {
  return `album:${id}`;
}

export function isAlbumView(view: GridView): view is AlbumView {
  return view.startsWith("album:");
}

/** The album a grid shows, if it is one. */
export function albumOf(view: GridView): string | undefined {
  return isAlbumView(view) ? view.slice("album:".length) : undefined;
}

/** The parameters of a grid's requests; the timeline has none. */
function viewQuery(view: GridView) {
  const album = albumOf(view);
  if (album !== undefined) {
    return { query: { album } };
  }
  return view === "timeline" ? {} : { query: { view: view as ViewName } };
}

/** The months of a grid, newest first, with their counts. */
export function monthsOptions(view: GridView = "timeline") {
  return bucketsOptions(view === "timeline" ? undefined : viewQuery(view));
}

/** The album views whose month list is in the cache: those open or seen. */
export function cachedAlbumViews(queryClient: QueryClient): AlbumView[] {
  const { queryKey } = bucketsOptions();
  const albums = queryClient
    .getQueryCache()
    .findAll({ queryKey: [{ _id: queryKey[0]._id }] })
    .flatMap(({ queryKey: [key] }) => {
      const { query } = key as { query?: { album?: string } };
      return query?.album === undefined ? [] : [albumView(query.album)];
    });
  return [...new Set(albums)];
}

/** A month of a grid, page by page. */
export function monthOptions(month: string, view: GridView = "timeline") {
  const options = { path: { month }, ...viewQuery(view) };
  return {
    ...bucketInfiniteOptions(options),
    initialPageParam: options,
    getNextPageParam: ({ next_cursor }: BucketPage) => next_cursor ?? undefined,
  };
}

/** The months of an album view whose pages are in the cache. */
export function cachedAlbumMonths(
  queryClient: QueryClient,
  view: AlbumView,
): string[] {
  const [{ _id }] = monthOptions("", view).queryKey;
  return queryClient
    .getQueryCache()
    .findAll({ queryKey: [{ _id, query: { album: albumOf(view) } }] })
    .flatMap(({ queryKey: [key] }) => {
      const { path } = key as { path?: { month?: string } };
      return path?.month === undefined ? [] : [path.month];
    });
}
