import {
  type QueryClient,
  useInfiniteQuery,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useParams, useRouter } from "@tanstack/react-router";
import { ArrowLeft } from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from "react";
import { detailOptions } from "@/api/@tanstack/react-query.gen";
import type { BucketItem } from "@/api/types.gen";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";
import { Button } from "@/components/ui/button";
import { isInView, monthIn } from "@/grid/grouping";
import { type GridView, monthOptions, monthsOptions } from "@/grid/month-query";
import { gridRoutes, viewerRoutes } from "@/grid/routes";
import { mediaUrl } from "@/lib/media";
import { useStore } from "@/lib/store";
import { connection } from "@/live/connection";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { NotFound } from "@/screens/not-found";
import { type Lightbox, openLightbox } from "./lightbox";
import { findRun } from "./run";

declare module "@tanstack/react-router" {
  interface HistoryState {
    /** The viewer was opened from its grid, one step back. */
    isOverGrid?: boolean;
  }
}

/** The viewer of a grid, for its route. */
export function viewerOf(view: GridView) {
  return function GridViewer() {
    return <Viewer view={view} />;
  };
}

/**
 * An asset full screen, and from it those around it in the grid of `view`, in
 * its order.
 */
export function Viewer({ view }: { view: GridView }) {
  const { assetId = "" } = useParams({ strict: false });
  const { opens } = useStore(connection);
  const router = useRouter();
  const queryClient = useQueryClient();
  const [, redraw] = useReducer((count: number) => count + 1, 0);
  // The address follows what is on screen: it only says what to open first.
  const [shown, setShown] = useState(() => ({
    assetId,
    month: loadedMonth(queryClient, view, assetId),
  }));

  const months = useQuery(monthsOptions(view));
  const detail = useQuery({
    ...detailOptions({ path: { id: assetId } }),
    enabled: shown.month === undefined,
  });
  // Opened from a link: the detail says which month of the view to load,
  // and that an asset outside the view is not there.
  const detailMonth =
    detail.data && isInView(view, detail.data)
      ? monthIn(view, detail.data)
      : undefined;
  const month = shown.month ?? detailMonth;
  const pagesOf = (month: string) =>
    queryClient.getQueryData(monthOptions(month, view).queryKey)?.pages;
  const run =
    month !== undefined && months.data !== undefined
      ? findRun(
          months.data.items.map((bucket) => bucket.month),
          pagesOf,
          month,
          shown.assetId,
        )
      : undefined;
  const assets = run?.assets;

  const lightbox = useRef<Lightbox<BucketItem>>(undefined);
  const [isOpen, setIsOpen] = useState(false);

  useLayoutEffect(() => {
    if (!assets) {
      return;
    }
    if (lightbox.current) {
      lightbox.current.update(assets);
      return;
    }
    const show = (asset: BucketItem) => {
      setShown({ assetId: asset.id, month: monthIn(view, asset) });
      router.navigate({
        to: viewerRoutes[view],
        params: { assetId: asset.id },
        replace: true,
        state: true,
        resetScroll: false,
      });
    };
    lightbox.current = openLightbox({
      assets,
      assetId: shown.assetId,
      // Nothing is downloaded from what is about to be deleted.
      canDownload: view !== "trash",
      previewUrl: async ({ id }) => {
        const { preview_v } = await queryClient.fetchQuery(
          detailOptions({ path: { id } }),
        );
        return mediaUrl(id, "preview", preview_v);
      },
      onShow: show,
      onClose: () => leave(router, view),
    });
    setIsOpen(true);
  });

  useLayoutEffect(
    () => () => {
      lightbox.current?.destroy();
      lightbox.current = undefined;
    },
    [],
  );

  // When the connection returns.
  useEffect(() => lightbox.current?.retry(), [opens]);

  const page =
    month === undefined
      ? undefined
      : queryClient.getQueryState(monthOptions(month, view).queryKey);
  // An asset outside this view, such as one not in the trash, is not found;
  // a detail being asked for again may say otherwise.
  const isNotInView =
    detail.data !== undefined && !detail.isFetching && month === undefined;
  const isMissing =
    detail.error?.status === 404 ||
    isNotInView ||
    (run !== undefined &&
      assets === undefined &&
      run.wanted.length === 0 &&
      page?.fetchStatus === "idle" &&
      !months.isFetching);
  const failure = [detail, months, page].find(
    (query) => query?.error && query.fetchStatus === "idle",
  )?.error;

  return (
    <>
      {run?.months.map((month) => (
        <MonthLoader
          key={month}
          view={view}
          month={month}
          wantedAfter={
            run.wanted.includes(month) ? pagesOf(month)?.length : undefined
          }
          onChange={redraw}
        />
      ))}
      {!isOpen && assets === undefined && (
        <Cover onClose={() => leave(router, view)}>
          {isMissing ? (
            <NotFound />
          ) : failure ? (
            <Centered>
              <ErrorNotice
                error={failure}
                onRetry={() =>
                  queryClient.refetchQueries({
                    type: "active",
                    predicate: ({ state }) => state.status === "error",
                  })
                }
              />
            </Centered>
          ) : (
            <Loading />
          )}
        </Cover>
      )}
    </>
  );
}

/** Back to the grid, which is under the viewer. */
function leave(router: ReturnType<typeof useRouter>, view: GridView) {
  if (router.state.location.state.isOverGrid) {
    router.history.back();
  } else {
    router.navigate({
      to: gridRoutes[view],
      replace: true,
      resetScroll: false,
    });
  }
}

/** Where an asset is in the grid of `view`, if it is loaded. */
function loadedMonth(
  queryClient: QueryClient,
  view: GridView,
  assetId: string,
): string | undefined {
  const months = queryClient.getQueryData(monthsOptions(view).queryKey);
  return months?.items.find(({ month }) =>
    queryClient
      .getQueryData(monthOptions(month, view).queryKey)
      ?.pages.some(({ items }) => items.some(({ id }) => id === assetId)),
  )?.month;
}

/** Keeps a month of a grid loaded and up to date. */
function MonthLoader({
  view,
  month,
  wantedAfter,
  onChange,
}: {
  view: GridView;
  month: string;
  /** One more page is wanted after this many. */
  wantedAfter: number | undefined;
  onChange: () => void;
}) {
  const query = useInfiniteQuery(monthOptions(month, view));
  const { data, isFetching, isError, hasNextPage, fetchNextPage } = query;

  // The viewer reads the cache itself.
  useLayoutEffect(onChange, [data, isFetching, isError, onChange]);

  const isWanted = data?.pages.length === wantedAfter;
  useEffect(() => {
    if (isWanted && hasNextPage && !isFetching && !isError) {
      fetchNextPage({ cancelRefetch: false });
    }
  }, [isWanted, hasNextPage, isFetching, isError, fetchNextPage]);

  return null;
}

function focusOn(element: HTMLElement | null) {
  element?.focus({ preventScroll: true });
}

/** In place of the photo until it is found. */
function Cover({
  onClose,
  children,
}: {
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={m.viewer()}
      className="dark fixed inset-0 z-30 flex flex-col bg-black p-4"
      tabIndex={-1}
      ref={focusOn}
      onKeyDown={({ key }) => {
        if (key === "Escape") {
          onClose();
        }
      }}
    >
      <Button
        variant="ghost"
        size="icon"
        aria-label={m.close()}
        className="absolute top-3 left-3"
        onClick={onClose}
      >
        <ArrowLeft aria-hidden />
      </Button>
      {children}
    </div>
  );
}
