import {
  type QueryClient,
  useInfiniteQuery,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { getRouteApi, useRouter } from "@tanstack/react-router";
import { ArrowLeft } from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from "react";
import { bucketsOptions, detailOptions } from "@/api/@tanstack/react-query.gen";
import type { Asset } from "@/api/types.gen";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";
import { Button } from "@/components/ui/button";
import { monthOptions } from "@/grid/month-query";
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

const viewer = getRouteApi("/shell/photos/photos/$assetId");

/** An asset full screen, and from it those around it in the grid. */
export function Viewer() {
  const { assetId } = viewer.useParams();
  const { opens } = useStore(connection);
  const router = useRouter();
  const queryClient = useQueryClient();
  const [, redraw] = useReducer((count: number) => count + 1, 0);
  // The address follows what is on screen: it only says what to open first.
  const [shown, setShown] = useState(() => ({
    assetId,
    month: loadedMonth(queryClient, assetId),
  }));

  const months = useQuery(bucketsOptions());
  const detail = useQuery({
    ...detailOptions({ path: { id: assetId } }),
    enabled: shown.month === undefined,
  });
  const month = shown.month ?? detail.data?.captured_at.slice(0, 7);
  const pagesOf = (month: string) =>
    queryClient.getQueryData(monthOptions(month).queryKey)?.pages;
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

  const lightbox = useRef<Lightbox>(undefined);
  const [isOpen, setIsOpen] = useState(false);

  useLayoutEffect(() => {
    if (!assets) {
      return;
    }
    if (lightbox.current) {
      lightbox.current.update(assets);
      return;
    }
    const show = (asset: Asset) => {
      setShown({
        assetId: asset.id,
        month: asset.captured_at.slice(0, 7),
      });
      router.navigate({
        to: "/photos/$assetId",
        params: { assetId: asset.id },
        replace: true,
        state: true,
        resetScroll: false,
      });
    };
    lightbox.current = openLightbox({
      assets,
      assetId: shown.assetId,
      previewUrl: async ({ id }) => {
        const { preview_v } = await queryClient.fetchQuery(
          detailOptions({ path: { id } }),
        );
        return mediaUrl(id, "preview", preview_v);
      },
      onShow: show,
      onClose: () => leave(router),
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
      : queryClient.getQueryState(monthOptions(month).queryKey);
  const isMissing =
    detail.error?.status === 404 ||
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
          month={month}
          wantedAfter={
            run.wanted.includes(month) ? pagesOf(month)?.length : undefined
          }
          onChange={redraw}
        />
      ))}
      {!isOpen && assets === undefined && (
        <Cover onClose={() => leave(router)}>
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
function leave(router: ReturnType<typeof useRouter>) {
  if (router.state.location.state.isOverGrid) {
    router.history.back();
  } else {
    router.navigate({ to: "/", replace: true, resetScroll: false });
  }
}

/** Where an asset is, if it is loaded. */
function loadedMonth(
  queryClient: QueryClient,
  assetId: string,
): string | undefined {
  const months = queryClient.getQueryData(bucketsOptions().queryKey);
  return months?.items.find(({ month }) =>
    queryClient
      .getQueryData(monthOptions(month).queryKey)
      ?.pages.some(({ items }) => items.some(({ id }) => id === assetId)),
  )?.month;
}

/** Keeps a month loaded and up to date. */
function MonthLoader({
  month,
  wantedAfter,
  onChange,
}: {
  month: string;
  /** One more page is wanted after this many. */
  wantedAfter: number | undefined;
  onChange: () => void;
}) {
  const query = useInfiniteQuery(monthOptions(month));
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
