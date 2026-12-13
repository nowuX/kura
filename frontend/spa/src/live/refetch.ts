import {
  hashKey,
  type QueryClient,
  type QueryKey,
} from "@tanstack/react-query";
import {
  albumHeaderQueryKey,
  detailQueryKey,
  listAlbumsQueryKey,
} from "@/api/@tanstack/react-query.gen";
import {
  albumView,
  cachedAlbumMonths,
  cachedAlbumViews,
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
    running.set(hash, false);
    do {
      const query = queryClient.getQueryCache().find({ queryKey, exact: true });
      if (query?.state.fetchStatus === "fetching") {
        // Waited for here: `invalidateQueries` does not wait for a query no
        // component reads yet, such as one its route's loader asked for.
        await query.promise?.catch(() => {});
      }
      running.set(hash, false);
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
     * The albums of an `album.changed` event: the album list, and of each
     * album its header and, in its grid, the month list and every month
     * loaded, since the event does not say which ones changed.
     */
    albums(data: string) {
      const { albums } = JSON.parse(data) as AlbumsChanged;
      refetch(listAlbumsQueryKey());
      for (const { id } of albums) {
        refetch(albumHeaderQueryKey({ path: { id } }));
        const view = albumView(id);
        refetch(monthsOptions(view).queryKey);
        for (const month of cachedAlbumMonths(queryClient, view)) {
          refetch(monthOptions(month, view).queryKey);
        }
      }
    },
    /**
     * The assets of an `asset.*` event, and in every grid its month list and
     * the months of those assets by its own grouping (design/events.md),
     * albums seen included; and the album list and the headers of the albums
     * seen, whose counts, dates and covers they move.
     */
    assets(data: string) {
      const { assets } = JSON.parse(data) as AssetsChanged;
      for (const { id } of assets) {
        const queryKey = detailQueryKey({ path: { id } });
        queryClient.invalidateQueries({ queryKey, exact: true });
      }
      const albums = cachedAlbumViews(queryClient);
      for (const view of [...GRIDS, ...albums]) {
        refetch(monthsOptions(view).queryKey);
        const months = assets.map((asset) => monthIn(view, asset));
        for (const month of new Set(months)) {
          if (month !== undefined) {
            refetch(monthOptions(month, view).queryKey);
          }
        }
      }
      refetch(listAlbumsQueryKey());
      const [{ _id }] = albumHeaderQueryKey({ path: { id: "" } });
      for (const { queryKey } of queryClient
        .getQueryCache()
        .findAll({ queryKey: [{ _id }] })) {
        refetch(queryKey);
      }
    },
  };
}

interface AlbumsChanged {
  albums: { id: string }[];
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
