import { type InfiniteData, useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useWindowVirtualizer } from "@tanstack/react-virtual";
import { Check } from "lucide-react";
import {
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
} from "react";
import type { Bucket, BucketItem, BucketPage } from "@/api/types.gen";
import { ErrorNotice } from "@/components/error-notice";
import { isDialogOpen, shortcutKey } from "@/lib/shortcuts";
import { useStorePart } from "@/lib/store";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { monthLabel } from "./dates";
import { daysLeft, daysLeftLabel, groupingOf } from "./grouping";
import {
  HEADER_HEIGHT,
  type Line,
  layoutMonth,
  type MonthLayout,
} from "./layout";
import { type GridView, monthOptions } from "./month-query";
import { viewerLocation } from "./routes";
import { isRangeKey, useSelection } from "./selection";
import { assetLabel, Thumbnail } from "./thumbnail";

/** Lines drawn beyond the window, so a scroll finds them ready. */
const OVERSCAN = 4;

const NO_LINES: Line<BucketItem>[] = [];

type Pages = InfiniteData<BucketPage, unknown>;

const layouts = new WeakMap<
  Pages,
  { count: number; width: number; layout: MonthLayout<BucketItem> }
>();

/**
 * The layout of what is loaded of a month of `view`; `pages` is undefined at
 * first.
 */
export function monthLayout(
  { count }: Bucket,
  pages: Pages | undefined,
  width: number,
  view: GridView,
): MonthLayout<BucketItem> {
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
  const layout = layoutMonth(assets, remaining, width, groupingOf(view).dayOf);
  layouts.set(pages, { count, width, layout });
  return layout;
}

export function Month({
  view,
  retentionDays,
  bucket,
  width,
  top,
  height,
  onLayout,
}: {
  view: GridView;
  /** In the trash, each thumbnail shows the days it has left. */
  retentionDays: number | undefined;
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
  const query = useInfiniteQuery(monthOptions(month, view));
  const { data, isFetching, isError, hasNextPage, fetchNextPage } = query;
  const hasData = data !== undefined;
  const layout = hasData ? monthLayout(bucket, data, width, view) : undefined;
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
          <MonthLine
            line={line}
            view={view}
            month={month}
            retentionDays={retentionDays}
          />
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

function MonthLine({
  line,
  view,
  month,
  retentionDays,
}: {
  line: Line<BucketItem>;
  view: GridView;
  month: string;
  retentionDays: number | undefined;
}) {
  const top = line.headers.length > 0 ? HEADER_HEIGHT : 0;
  const { label } = groupingOf(view);
  return (
    <>
      {line.headers.map(({ day, left, width }) => (
        <h2
          // A day can show twice where the clock goes back past midnight.
          key={`${day}-${left}`}
          className="absolute top-0 flex h-10 items-end truncate pb-2 text-sm font-medium"
          style={{ left, width }}
        >
          <span className="truncate">{label(day)}</span>
        </h2>
      ))}
      {line.cells.map(({ asset, left, width }) => (
        <Cell
          key={asset.id}
          asset={asset}
          view={view}
          month={month}
          style={{ top, left, width, height: line.rowHeight }}
        >
          {asset.trashed_at !== undefined && retentionDays !== undefined && (
            <DaysLeft
              trashedAt={asset.trashed_at}
              retentionDays={retentionDays}
            />
          )}
        </Cell>
      ))}
    </>
  );
}

/** How long a touch is held to select (design/frontend-grid.md). */
const LONG_PRESS_MS = 500;
/** A touch that moves this far is a scroll, not a long press. */
const LONG_PRESS_SLOP = 10;

/** Shift + mouse down would select the text up to there. */
function keepTextUnselected(event: ReactMouseEvent) {
  if (isRangeKey(event)) {
    event.preventDefault();
  }
}

/**
 * An asset of the grid: its link to the viewer and its check. With a mouse
 * the check selects and the photo opens; on touch a long press selects, and
 * then taps select or deselect; in selection mode the photo selects too, by
 * click, tap or `Enter`. Shift + click selects a range.
 */
function Cell({
  asset,
  view,
  month,
  style,
  children,
}: {
  asset: BucketItem;
  view: GridView;
  month: string;
  style: CSSProperties;
  children?: ReactNode;
}) {
  const selection = useSelection();
  // Only the cells whose part changes are drawn again.
  const isSelected = useStorePart(selection.store, (ids) => ids.has(asset.id));
  const isPicking = selection.mode === "pick";
  const isSelecting =
    useStorePart(selection.store, (ids) => ids.size > 0) || isPicking;
  const isInRange = useStorePart(selection.preview, (ids) => ids.has(asset.id));
  /** How the click on its way started; none for a key. */
  const pointer = useRef<string>(undefined);
  const press = useRef<{
    id: number;
    x: number;
    y: number;
    timer: number;
  }>(undefined);
  const wasLongPress = useRef(false);
  const link = useRef<HTMLAnchorElement>(null);

  // The arrows scrolled to it, or its line was drawn anew while it had the
  // focus: it takes the focus once drawn, unless the focus went elsewhere.
  useEffect(() => {
    const { focus } = selection;
    if (focus.pending === asset.id) {
      focus.pending = undefined;
      const { activeElement, body } = document;
      const isLost = activeElement === null || activeElement === body;
      if (isLost && !isDialogOpen()) {
        link.current?.focus({ preventScroll: true });
      }
    }
  }, [selection, asset.id]);
  useLayoutEffect(
    () => () => {
      // Still in the page here, with the focus.
      if (link.current !== null && link.current === document.activeElement) {
        selection.focus.pending = asset.id;
      }
    },
    [selection, asset.id],
  );

  // A cell no longer drawn gets no pointer leave.
  useEffect(() => () => selection.leave(asset.id), [selection, asset.id]);

  const onFocus = () => {
    selection.focus.current = asset.id;
    selection.focus.pending = undefined;
  };

  const endPress = () => {
    clearTimeout(press.current?.timer);
    press.current = undefined;
  };
  useEffect(() => endPress, []);

  const choose = (shiftKey: boolean) => {
    if (shiftKey) {
      selection.selectRange(asset.id, month);
    } else {
      selection.toggle(asset.id, month);
    }
  };

  return (
    <div
      className="group absolute select-none [-webkit-touch-callout:none]"
      style={style}
      data-asset-id={asset.id}
      data-in-range={isInRange || undefined}
      onPointerEnter={(event) => {
        if (event.pointerType === "mouse") {
          selection.pointAt({ id: asset.id, month });
          selection.showRange(isRangeKey(event) && !isDialogOpen());
        }
      }}
      onPointerLeave={(event) => {
        if (event.pointerType === "mouse") {
          selection.leave(asset.id);
        }
      }}
    >
      <Link
        ref={link}
        {...viewerLocation(view, asset.id)}
        state={{ isOverGrid: true }}
        resetScroll={false}
        draggable={false}
        onMouseDown={keepTextUnselected}
        onFocus={onFocus}
        onKeyDown={(event) => {
          // `Enter` is the link's own: it opens the viewer, or selects.
          if (shortcutKey(event.nativeEvent) === " " && !event.shiftKey) {
            event.preventDefault();
            // Held, it would turn on and off.
            if (!event.repeat) {
              selection.toggle(asset.id, month);
            }
          }
        }}
        data-selected={isSelected || undefined}
        className="relative block size-full outline-offset-1 transition-transform focus-visible:outline-2 focus-visible:outline-ring data-selected:scale-[0.92] motion-reduce:transition-none"
        onPointerDown={({
          pointerType,
          pointerId,
          isPrimary,
          clientX,
          clientY,
        }) => {
          endPress();
          // A second finger is a pinch, not a long press.
          if (!isPrimary) {
            return;
          }
          pointer.current = pointerType;
          wasLongPress.current = false;
          if (pointerType !== "touch") {
            return;
          }
          const timer = window.setTimeout(() => {
            press.current = undefined;
            wasLongPress.current = true;
            if (!selection.store.get().has(asset.id)) {
              selection.toggle(asset.id, month);
            }
          }, LONG_PRESS_MS);
          press.current = { id: pointerId, x: clientX, y: clientY, timer };
        }}
        onPointerMove={({ pointerId, clientX, clientY }) => {
          const start = press.current;
          if (
            start?.id === pointerId &&
            Math.hypot(clientX - start.x, clientY - start.y) > LONG_PRESS_SLOP
          ) {
            endPress();
          }
        }}
        onPointerUp={({ pointerId }) => {
          if (press.current?.id === pointerId) {
            endPress();
          }
        }}
        onPointerCancel={endPress}
        onContextMenu={(event) => {
          // A long press is a selection, not the browser's menu.
          if (pointer.current === "touch") {
            event.preventDefault();
          }
        }}
        onClick={(event) => {
          // A key opens the viewer, whatever pointer came before, unless
          // in selection mode.
          const by = event.detail === 0 ? undefined : pointer.current;
          pointer.current = undefined;
          if (by && wasLongPress.current) {
            wasLongPress.current = false;
            event.preventDefault();
          } else if (isRangeKey(event)) {
            event.preventDefault();
            choose(true);
          } else if (isPicking || (by === "touch" && isSelecting)) {
            event.preventDefault();
            choose(false);
          }
        }}
      >
        <Thumbnail asset={asset} />
        {isInRange && !isSelected && (
          // What a Shift + click here would add to the selection.
          <span className="pointer-events-none absolute inset-0 bg-primary/30 ring-2 ring-primary ring-inset" />
        )}
      </Link>
      <button
        type="button"
        aria-label={m.select_asset({ name: assetLabel(asset) })}
        aria-pressed={isSelected}
        onMouseDown={keepTextUnselected}
        onFocus={onFocus}
        className={cn(
          "absolute top-0 left-0 grid size-9 place-items-center rounded-full outline-none focus-visible:ring-2 focus-visible:ring-ring",
          isSelecting
            ? "opacity-100"
            : // Out of reach of touch until something is selected.
              "pointer-events-none opacity-0 group-hover:pointer-events-auto group-hover:opacity-100 group-has-focus-visible:pointer-events-auto group-has-focus-visible:opacity-100",
        )}
        onClick={(event) => {
          // The click that ends a long press in the corner.
          if (wasLongPress.current) {
            wasLongPress.current = false;
            return;
          }
          choose(isRangeKey(event));
        }}
      >
        {isSelected ? (
          <span className="grid size-5 place-items-center rounded-full bg-primary text-primary-foreground shadow">
            <Check aria-hidden className="size-3.5" strokeWidth={3} />
          </span>
        ) : (
          <span className="size-5 rounded-full border-2 border-white bg-black/20 shadow" />
        )}
      </button>
      {children}
    </div>
  );
}

/** The days a trashed asset has left, over its thumbnail. */
function DaysLeft({
  trashedAt,
  retentionDays,
}: {
  trashedAt: string;
  retentionDays: number;
}) {
  return (
    <span className="pointer-events-none absolute bottom-1 left-1 max-w-[calc(100%-0.5rem)] truncate rounded-sm bg-black/60 px-1 py-0.5 font-medium text-white text-xs tabular-nums">
      {daysLeftLabel(daysLeft(trashedAt, retentionDays))}
    </span>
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
