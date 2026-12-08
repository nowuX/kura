import {
  hashKey,
  type QueryClient,
  type QueryKey,
} from "@tanstack/react-query";
import {
  detailQueryKey,
  listAlbumsQueryKey,
} from "@/api/@tanstack/react-query.gen";
import {
  type GridView,
  LIBRARY_VIEWS,
  monthOptions,
  monthsOptions,
} from "@/grid/month-query";

const GRIDS: readonly GridView[] = ["timeline", ...LIBRARY_VIEWS];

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
    /**
     * The albums of an `album.changed` event: the album list, which shows
     * them all.
     */
    albums: () => refetch(listAlbumsQueryKey()),
    /**
     * The assets of an `asset.*` event, and in every grid its month list and
     * the months of those assets by its own grouping (design/events.md); and
     * the album list, whose counts, dates and covers they move.
     */
    assets(data: string) {
      const { assets } = JSON.parse(data) as AssetsChanged;
      for (const { id } of assets) {
        const queryKey = detailQueryKey({ path: { id } });
        queryClient.invalidateQueries({ queryKey, exact: true });
      }
      for (const view of GRIDS) {
        refetch(monthsOptions(view).queryKey);
        const months = assets.map((asset) => monthIn(view, asset));
        for (const month of new Set(months)) {
          if (month !== undefined) {
            refetch(monthOptions(month, view).queryKey);
          }
        }
      }
      refetch(listAlbumsQueryKey());
    },
  };
}

interface ChangedAsset {
  id: string;
  capture_month: string;
  upload_month?: string;
  /** When trashed or just restored. */
  trashed_month?: string;
}

interface AssetsChanged {
  assets: ChangedAsset[];
}

/** The month `view` groups an asset in, when it can be in that view. */
function monthIn(view: GridView, asset: ChangedAsset): string | undefined {
  switch (view) {
    case "recent":
      return asset.upload_month;
    case "trash":
      return asset.trashed_month;
    default:
      return asset.capture_month;
  }
}
