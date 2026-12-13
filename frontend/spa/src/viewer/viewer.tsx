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
import { cellLink } from "@/grid/keyboard";
import { type GridView, monthOptions, monthsOptions } from "@/grid/month-query";
import { gridLocation, viewerLocation } from "@/grid/routes";
import { useSelection } from "@/grid/selection";
import { mediaUrl } from "@/lib/media";
import { useStore } from "@/lib/store";
import { connection } from "@/live/connection";
import { m } from "@/paraglide/messages";
import { Loading } from "@/screens/loading";
import { NotFound } from "@/screens/not-found";
import { ViewerActions } from "./actions";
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
  const selection = useSelection();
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
  const shownId = useRef(shown.assetId);
  shownId.current = shown.assetId;
  const [slots, setSlots] = useState<{
    toolbar: HTMLElement;
    element: HTMLElement;
  }>();
  const isOpen = slots !== undefined;
  /** The last assets that had the one on screen. */
  const seen = useRef<BucketItem[]>(undefined);
  /** One that took the place of an asset that left the view. */
  const replacing = useRef<string>(undefined);
  /** One that its own action took out of the view. */
  const removed = useRef<string>(undefined);
  const isLeaving = useRef(false);

  useLayoutEffect(() => {
    if (!assets) {
      return;
    }
    // Not from a month the list no longer has: what is around it is gone.
    if (months.data?.items.some((bucket) => bucket.month === month)) {
      seen.current = assets;
    }
    if (shown.month === undefined) {
      // Found from the detail, which changes when the asset leaves the view.
      setShown({ assetId: shown.assetId, month });
    }
    if (lightbox.current) {
      lightbox.current.update(assets, replacing.current);
      replacing.current = undefined;
      return;
    }
    const show = (asset: BucketItem) => {
      setShown({ assetId: asset.id, month: monthIn(view, asset) });
      router.navigate({
        ...viewerLocation(view, asset.id),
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
      // The grid's focus goes to the asset that was open.
      returnFocus: () => {
        selection.focus.current = shownId.current;
        selection.focus.pending = undefined;
        return cellLink(shownId.current);
      },
    });
    const { toolbar, element } = lightbox.current;
    if (toolbar && element) {
      setSlots({ toolbar, element });
    }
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

  // The asset on screen left the view (its own action, or an event): the next
  // one takes its place, the previous when it was the last, or it closes.
  // Once every month around it is fetched: an event refetches them one after
  // the other. One moved to a page not loaded yet is still there, unless its
  // own action took it out.
  const listed = new Set(months.data?.items.map((bucket) => bucket.month));
  const isFetched = (month: string) =>
    !listed.has(month) ||
    queryClient.getQueryState(monthOptions(month, view).queryKey)
      ?.fetchStatus !== "fetching";
  const aroundMonths = new Set(
    (seen.current ?? []).flatMap((asset) => monthIn(view, asset) ?? []),
  );
  const isGone =
    isOpen &&
    assets === undefined &&
    month !== undefined &&
    page?.fetchStatus === "idle" &&
    !months.isFetching &&
    [...aroundMonths].every(isFetched) &&
    (run?.wanted.length === 0 || removed.current === shown.assetId);
  useLayoutEffect(() => {
    const before = seen.current;
    if (!isGone || !before || isLeaving.current) {
      return;
    }
    selection.deselect([shown.assetId]);
    const at = before.findIndex(({ id }) => id === shown.assetId);
    const isThere = (asset: BucketItem) => {
      const month = monthIn(view, asset);
      return (
        month !== undefined &&
        listed.has(month) &&
        pagesOf(month)?.some(({ items }) =>
          items.some(({ id }) => id === asset.id),
        )
      );
    };
    const around =
      at === -1
        ? []
        : [...before.slice(at + 1), ...before.slice(0, at).reverse()];
    const next = around.find(isThere);
    if (!next) {
      isLeaving.current = true;
      leave(router, view);
      return;
    }
    replacing.current = next.id;
    setShown({ assetId: next.id, month: monthIn(view, next) });
    router.navigate({
      ...viewerLocation(view, next.id),
      replace: true,
      state: true,
      resetScroll: false,
    });
  });

  const current = assets?.find(({ id }) => id === shown.assetId);
  // Those around an asset that left are still followed, to know when they are
  // fetched.
  const followed = new Set(run?.months);
  if (assets === undefined) {
    for (const month of aroundMonths) {
      if (listed.has(month)) {
        followed.add(month);
      }
    }
  }

  return (
    <>
      {[...followed].map((month) => (
        <MonthLoader
          key={month}
          view={view}
          month={month}
          wantedAfter={
            run?.wanted.includes(month) ? pagesOf(month)?.length : undefined
          }
          onChange={redraw}
        />
      ))}
      {slots && current && (
        <ViewerActions
          view={view}
          asset={current}
          toolbar={slots.toolbar}
          container={slots.element}
          onLeave={(id) => {
            removed.current = id;
          }}
        />
      )}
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
      ...gridLocation(view),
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
