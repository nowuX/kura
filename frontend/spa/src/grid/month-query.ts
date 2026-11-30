import { bucketInfiniteOptions } from "@/api/@tanstack/react-query.gen";
import type { BucketPage } from "@/api/types.gen";

/** A month of the timeline, page by page. */
export function monthOptions(month: string) {
  return {
    ...bucketInfiniteOptions({ path: { month } }),
    initialPageParam: { path: { month } },
    getNextPageParam: ({ next_cursor }: BucketPage) => next_cursor ?? undefined,
  };
}
