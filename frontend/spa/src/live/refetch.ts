import {
  hashKey,
  type QueryClient,
  type QueryKey,
} from "@tanstack/react-query";
import {
  bucketsQueryKey,
  detailQueryKey,
} from "@/api/@tanstack/react-query.gen";
import { monthOptions } from "@/grid/month-query";

/** Asks again for what events say has changed. */
export function createRefetch(queryClient: QueryClient) {
  /** The queries being asked for again, and whether they must be once more. */
  const running = new Map<string, boolean>();

  // Events come faster than a long month is asked for, page by page, so an
  // answer on its way is never cut short: it may be older than the event, and
  // is followed by one more.
  const refetch = async (queryKey: QueryKey) => {
    const hash = hashKey(queryKey);
    if (running.has(hash)) {
      running.set(hash, true);
      return;
    }
    do {
      const state = queryClient.getQueryState(queryKey);
      running.set(hash, state?.fetchStatus === "fetching");
      await queryClient.invalidateQueries(
        { queryKey, exact: true },
        { cancelRefetch: false },
      );
    } while (running.get(hash));
    running.delete(hash);
  };

  return {
    /** Whatever may have been missed. */
    all: () => queryClient.invalidateQueries(),
    /** The assets of an `asset.*` event, their months and the month list. */
    assets(data: string) {
      const { assets } = JSON.parse(data) as AssetsChanged;
      for (const { id } of assets) {
        const queryKey = detailQueryKey({ path: { id } });
        queryClient.invalidateQueries({ queryKey, exact: true });
      }
      refetch(bucketsQueryKey());
      for (const month of new Set(assets.map((asset) => asset.capture_month))) {
        refetch(monthOptions(month).queryKey);
      }
    },
  };
}

interface AssetsChanged {
  assets: { id: string; capture_month: string }[];
}
