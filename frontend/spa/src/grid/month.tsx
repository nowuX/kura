import { type InfiniteData, useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useWindowVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useEffect, useLayoutEffect } from "react";
import type { Bucket, BucketPage } from "@/api/types.gen";
import { ErrorNotice } from "@/components/error-notice";
import { dayLabel, monthLabel } from "./dates";
import {
  HEADER_HEIGHT,
  type Line,
  layoutMonth,
  type MonthLayout,
} from "./layout";
import { monthOptions } from "./month-query";
import { Thumbnail } from "./thumbnail";

/** Lines drawn beyond the window, so a scroll finds them ready. */
const OVERSCAN = 4;

const NO_LINES: Line[] = [];

type Pages = InfiniteData<BucketPage, unknown>;

const layouts = new WeakMap<
  Pages,
  { count: number; width: number; layout: MonthLayout }
>();

/** The layout of what is loaded of a month; `pages` is undefined at first. */
export function monthLayout(
  { count }: Bucket,
  pages: Pages | undefined,
  width: number,
): MonthLayout {
  if (!pages) {
    return layoutMonth([], count, width);
  }
  const known = layouts.get(pages);
  if (known?.count === count && known.width === width) {
    return known.layout;
  }
  const assets = pages.pages.flatMap(({ items }) => items);
  // The count may be older than the pages: while there are more, some remain.
  const hasMore = pages.pages.at(-1)?.next_cursor !== null;
  const remaining = hasMore ? Math.max(count - assets.length, 1) : 0;
  const layout = layoutMonth(assets, remaining, width);
  layouts.set(pages, { count, width, layout });
  return layout;
}

export function Month({
  bucket,
  width,
  top,
  height,
  onLayout,
}: {
  bucket: Bucket;
  width: number;
  /** Where it starts in the page. */
  top: number;
  /** The height it takes until something is loaded. */
  height: number;
  /** Told its layout when it changes: none until something is loaded. */
  onLayout: (month: string, layout: MonthLayout | undefined) => void;
}) {
  const { month } = bucket;
  const query = useInfiniteQuery(monthOptions(month));
  const { data, isFetching, isError, hasNextPage, fetchNextPage } = query;
  const hasData = data !== undefined;
  const layout = hasData ? monthLayout(bucket, data, width) : undefined;
  const lines = layout?.lines ?? NO_LINES;
  const restHeight = layout?.restHeight ?? height;

  useLayoutEffect(() => {
    onLayout(month, layout);
  }, [month, layout, onLayout]);

  const hasRest = restHeight > 0;
  const virtualizer = useWindowVirtualizer({
    count: lines.length + (hasRest ? 1 : 0),
    // The sizes are exact; they only change with the layout, as these do.
    estimateSize: useCallback(
      (index: number) => lines[index]?.height ?? restHeight,
      [lines, restHeight],
    ),
    getItemKey: useCallback(
      (index: number) => lines[index]?.key ?? "rest",
      [lines],
    ),
    scrollMargin: top,
    overscan: OVERSCAN,
  });
  // The list of months may have just scrolled, with its event still to come.
  virtualizer.scrollOffset = window.scrollY;
  const items = virtualizer.getVirtualItems();

  const isRestNear = items.at(-1)?.index === lines.length;
  useEffect(() => {
    if (isRestNear && hasNextPage && !isFetching && !isError) {
      // The viewer may be asking for it too.
      fetchNextPage({ cancelRefetch: false });
    }
  }, [isRestNear, hasNextPage, isFetching, isError, fetchNextPage]);

  return items.map(({ key, index, start }) => {
    const line = lines[index];
    return (
      <div
        key={key}
        className="absolute inset-x-0"
        style={{ top: start - top, height: line?.height ?? restHeight }}
      >
        {line ? (
          <MonthLine line={line} />
        ) : (
          <Rest
            label={hasData ? undefined : monthLabel(month)}
            error={isError && !isFetching ? query.error : undefined}
            onRetry={() => (hasData ? fetchNextPage() : query.refetch())}
          />
        )}
      </div>
    );
  });
}

function MonthLine({ line }: { line: Line }) {
  const top = line.headers.length > 0 ? HEADER_HEIGHT : 0;
  return (
    <>
      {line.headers.map(({ day, left, width }) => (
        <h2
          key={day}
          className="absolute top-0 flex h-10 items-end truncate pb-2 text-sm font-medium"
          style={{ left, width }}
        >
          <span className="truncate">{dayLabel(day)}</span>
        </h2>
      ))}
      {line.cells.map(({ asset, left, width }) => (
        <div
          key={asset.id}
          className="absolute"
          style={{ top, left, width, height: line.rowHeight }}
        >
          <Link
            to="/photos/$assetId"
            params={{ assetId: asset.id }}
            state={{ isOverGrid: true }}
            resetScroll={false}
            draggable={false}
            className="block size-full outline-offset-1 focus-visible:outline-2 focus-visible:outline-ring"
          >
            <Thumbnail asset={asset} />
          </Link>
        </div>
      ))}
    </>
  );
}

/** Stands for what is not loaded of a month. */
function Rest({
  label,
  error,
  onRetry,
}: {
  label?: string;
  error?: unknown;
  onRetry: () => void;
}) {
  return (
    <div className="flex h-full flex-col pb-1" aria-busy={error === undefined}>
      {label && (
        <p className="flex h-10 shrink-0 items-end pb-2 text-sm font-medium">
          {label}
        </p>
      )}
      <div
        className={
          error === undefined
            ? "flex-1 animate-pulse bg-muted motion-reduce:animate-none"
            : "flex-1 bg-muted"
        }
      >
        {error !== undefined && (
          <div className="sticky top-14 p-4">
            <ErrorNotice error={error} onRetry={onRetry} />
          </div>
        )}
      </div>
    </div>
  );
}
