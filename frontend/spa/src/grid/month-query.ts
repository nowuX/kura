import {
  bucketInfiniteOptions,
  bucketsOptions,
} from "@/api/@tanstack/react-query.gen";
import type { BucketPage, ViewName } from "@/api/types.gen";

/** A grid: the timeline, or one of the views of the library. */
export type GridView = "timeline" | ViewName;

export const LIBRARY_VIEWS: readonly ViewName[] = [
  "favorites",
  "recent",
  "archive",
  "trash",
];

/** The `view` parameter of a grid's requests; the timeline has none. */
function viewQuery(view: GridView) {
  return view === "timeline" ? {} : { query: { view } };
}

/** The months of a grid, newest first, with their counts. */
export function monthsOptions(view: GridView = "timeline") {
  return bucketsOptions(view === "timeline" ? undefined : viewQuery(view));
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
