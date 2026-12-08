import { useQueryClient } from "@tanstack/react-query";
import {
  useWindowVirtualizer,
  type VirtualItem,
  type Virtualizer,
} from "@tanstack/react-virtual";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from "react";
import type { Bucket } from "@/api/types.gen";
import { GRID_ATTRIBUTE, isDialogOpen, shortcutKey } from "@/lib/shortcuts";
import {
  type Arrow,
  cellBox,
  cellLink,
  focusedCell,
  isArrow,
  type PlacedMonth,
  step,
} from "./keyboard";
import type { MonthLayout } from "./layout";
import { Month, monthLayout } from "./month";
import { type GridView, monthOptions } from "./month-query";
import { useSelection } from "./selection";

/** Months drawn, and so loaded, beyond the window. */
const OVERSCAN = 1;

/** Every month of a grid in order, with the scroll of all of them from the start. */
export function Grid({
  view,
  months,
  retentionDays,
}: {
  view: GridView;
  months: readonly Bucket[];
  /** In the trash, each thumbnail shows the days it has left. */
  retentionDays?: number;
}) {
  const list = useRef<HTMLDivElement>(null);
  const [box, setBox] = useState<{ width: number; top: number }>();

  const measure = useCallback(() => {
    const element = list.current;
    if (!element) {
      return;
    }
    const { width, top } = element.getBoundingClientRect();
    const next = {
      width: Math.floor(width),
      top: Math.round(top + window.scrollY),
    };
    setBox((box) =>
      box?.width === next.width && box.top === next.top ? box : next,
    );
  }, []);

  // What is drawn above it, a note that loads, moves it without resizing it.
  useLayoutEffect(measure);

  useLayoutEffect(() => {
    const element = list.current;
    if (!element) {
      return;
    }
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [measure]);

  return (
    <div ref={list} className="max-sm:-mx-3" {...{ [GRID_ATTRIBUTE]: "" }}>
      {box && box.width > 0 && (
        <Months
          view={view}
          months={months}
          retentionDays={retentionDays}
          width={box.width}
          top={box.top}
        />
      )}
    </div>
  );
}

function Months({
  view,
  months,
  retentionDays,
  width,
  top,
}: {
  view: GridView;
  months: readonly Bucket[];
  retentionDays: number | undefined;
  width: number;
  top: number;
}) {
  const queryClient = useQueryClient();
  const virtualizer = useWindowVirtualizer({
    count: months.length,
    estimateSize: (index) => {
      const bucket = months[index] as Bucket;
      const { queryKey } = monthOptions(bucket.month, view);
      const pages = queryClient.getQueryData(queryKey);
      return monthLayout(bucket, pages, width, view).height;
    },
    getItemKey: useCallback(
      (index: number) => months[index]?.month ?? index,
      [months],
    ),
    scrollMargin: top,
    overscan: OVERSCAN,
    // Heights are given in layout effects, where React cannot flush.
    useFlushSync: false,
  });
  const onLayout = useStableLayout(virtualizer, months, width);
  const selection = useSelection();

  // The arrows move the grid's focus, scrolling to where it goes.
  useEffect(() => {
    // From what is loaded now, drawn or not.
    const layoutOf = (bucket: Bucket) => {
      const { queryKey } = monthOptions(bucket.month, view);
      const pages = queryClient.getQueryData(queryKey);
      return pages && monthLayout(bucket, pages, width, view);
    };
    const placed = (): PlacedMonth[] =>
      months.map((bucket) => ({
        month: bucket.month,
        layout: layoutOf(bucket),
      }));
    const topOf = (month: string) =>
      virtualizer.measurementsCache[
        months.findIndex((bucket) => bucket.month === month)
      ]?.start;
    /** Scrolls to the asset and focuses it, now or once it is drawn. */
    const show = (months: readonly PlacedMonth[], assetId: string) => {
      const placed = months.find(({ layout }) => hasAsset(layout, assetId));
      const monthTop = placed && topOf(placed.month);
      const box =
        placed?.layout &&
        monthTop !== undefined &&
        cellBox(placed.layout, assetId, monthTop);
      if (box) {
        scrollToShow(box);
      }
      const link = cellLink(assetId);
      selection.focus.current = assetId;
      selection.focus.pending = link ? undefined : assetId;
      link?.focus({ preventScroll: true });
    };
    /** Where the focus is, or the first asset at the top of the window. */
    const origin = (
      months: readonly PlacedMonth[],
    ): { assetId: string; isShown: boolean } | undefined => {
      const shown = focusedCell();
      const focused = shown ?? selection.focus.current;
      if (focused && months.some(({ layout }) => hasAsset(layout, focused))) {
        return { assetId: focused, isShown: shown !== undefined };
      }
      const top = window.scrollY + TOP_BAR;
      const item = virtualizer.getVirtualItemForOffset(top);
      const layout = item && months[item.index]?.layout;
      const line = item ? lineAt(layout, top - item.start) : undefined;
      const first = line?.cells[0]?.asset.id;
      return first ? { assetId: first, isShown: false } : undefined;
    };
    const move = (arrow: Arrow) => {
      const months = placed();
      const from = origin(months);
      if (!from) {
        return;
      }
      if (!from.isShown) {
        // The first key shows where the focus is.
        show(months, from.assetId);
        return;
      }
      const next = step(months, from.assetId, arrow);
      if (next?.kind === "asset") {
        show(months, next.assetId);
        return;
      }
      const monthTop = next && topOf(next.month);
      if (next && monthTop !== undefined) {
        // Its unloaded part, which loads as it comes into view.
        const layout = months.find(({ month }) => month === next.month)?.layout;
        window.scrollTo(
          0,
          monthTop + loadedHeight(layout) - window.innerHeight / 2,
        );
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      const key = shortcutKey(event);
      if (key && isArrow(key) && !isDialogOpen()) {
        event.preventDefault();
        move(key);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [months, virtualizer, selection, queryClient, view, width]);

  return (
    <div
      className="relative [overflow-anchor:none]"
      style={{ height: virtualizer.getTotalSize() }}
    >
      {virtualizer.getVirtualItems().map(({ key, index, start, size }) => {
        const bucket = months[index];
        return (
          bucket && (
            <section
              key={key}
              className="absolute inset-x-0"
              style={{ top: start - top, height: size }}
            >
              <Month
                view={view}
                retentionDays={retentionDays}
                bucket={bucket}
                width={width}
                top={start}
                height={size}
                onLayout={onLayout}
              />
            </section>
          )
        );
      })}
    </div>
  );
}

type WindowVirtualizer = Virtualizer<Window, Element>;

/** What is at the top of the window. */
interface Place {
  month: string;
  /** How far into the month the window starts, and as a part of it. */
  offset: number;
  part: number;
  /** The first photo of the line there, when it is loaded. */
  assetId?: string;
}

/**
 * Takes the height of each month as it loads or changes and keeps what is seen
 * in place, also when the months or the width change. At the top of the grid
 * nothing is kept, so new photos come into view.
 */
function useStableLayout(
  virtualizer: WindowVirtualizer,
  months: readonly Bucket[],
  width: number,
) {
  const layouts = useRef(new Map<VirtualItem["key"], MonthLayout>());
  const place = useRef<Place>(undefined);
  const last = useRef({ width, months });
  /** Where to scroll to once the page is as tall as its new heights. */
  const target = useRef<number>(undefined);
  const [, redraw] = useReducer((count: number) => count + 1, 0);

  // A month whose end is seen under its unloaded part grows upward.
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (
    item: VirtualItem,
    _delta,
    { scrollOffset, scrollRect },
  ) => {
    const top = scrollOffset ?? 0;
    const bottom = top + (scrollRect?.height ?? 0);
    const loadedEnd = item.start + loadedHeight(layouts.current.get(item.key));
    return item.start < top && loadedEnd <= top && item.end < bottom;
  };

  const scrollTo = useCallback(
    (offset: number) => {
      const isThere = Math.abs(offset - window.scrollY) < 1;
      if (isThere && target.current === undefined) {
        return;
      }
      target.current = offset;
      // Draws the months there, and not those now at the old offset.
      virtualizer.scrollOffset = offset;
      redraw();
    },
    [virtualizer],
  );

  const remember = useCallback(() => {
    if (target.current !== undefined) {
      return;
    }
    const top = window.scrollY;
    const item = virtualizer.getVirtualItemForOffset(top);
    if (!item || (item.index === 0 && top <= item.start)) {
      place.current = undefined;
      return;
    }
    const line = lineAt(layouts.current.get(item.key), top - item.start);
    place.current = {
      month: String(item.key),
      offset: top - item.start,
      part: (top - item.start) / item.size,
      assetId: line?.cells[0]?.asset.id,
    };
  }, [virtualizer]);

  useLayoutEffect(() => {
    const isNewWidth = last.current.width !== width;
    const areNewMonths = last.current.months !== months;
    last.current = { width, months };
    if (isNewWidth || areNewMonths) {
      if (isNewWidth) {
        virtualizer.measure();
      }
      // Takes the new heights now.
      virtualizer.getTotalSize();
      const { month, offset, part } = place.current ?? {};
      const index = months.findIndex((bucket) => bucket.month === month);
      const item = virtualizer.measurementsCache[index];
      if (item && offset !== undefined && part !== undefined) {
        const into = isNewWidth ? part * item.size : offset;
        scrollTo(item.start + into);
      } else if (isNewWidth || target.current !== undefined) {
        redraw();
      }
    } else if (target.current !== undefined) {
      window.scrollTo(0, target.current);
      target.current = undefined;
      redraw();
    } else {
      remember();
    }
  });

  useLayoutEffect(() => {
    window.addEventListener("scroll", remember, { passive: true });
    return () => window.removeEventListener("scroll", remember);
  }, [remember]);

  const onLayout = useCallback(
    (month: string, layout: MonthLayout | undefined) => {
      const before = layouts.current.get(month);
      if (!layout) {
        layouts.current.delete(month);
        return;
      }
      const index = months.findIndex((bucket) => bucket.month === month);
      // With a new width every height is about to be taken again.
      const isSameWidth = last.current.width === width;
      if (index !== -1 && isSameWidth) {
        virtualizer.resizeItem(index, layout.height);
      }
      layouts.current.set(month, layout);
      const { assetId } = place.current ?? {};
      if (isSameWidth && before && place.current?.month === month && assetId) {
        const oldTop = topOf(before, assetId);
        const newTop = topOf(layout, assetId);
        if (oldTop !== undefined && newTop !== undefined && oldTop !== newTop) {
          const shift = newTop - oldTop;
          place.current.offset += shift;
          scrollTo((target.current ?? window.scrollY) + shift);
        }
      }
    },
    [virtualizer, months, width, scrollTo],
  );
  return onLayout;
}

/** The top bar over the grid. */
const TOP_BAR = 56;
/** The phones' bottom bar, under 768 px. */
const BOTTOM_BAR = 56;
const SCROLL_MARGIN = 8;

/** Scrolls the least for a thumbnail to be seen whole. */
function scrollToShow({ top, bottom }: { top: number; bottom: number }) {
  const bottomBar = window.innerWidth < 768 ? BOTTOM_BAR : 0;
  const shownTop = window.scrollY + TOP_BAR + SCROLL_MARGIN;
  const shownBottom =
    window.scrollY + window.innerHeight - bottomBar - SCROLL_MARGIN;
  if (top < shownTop) {
    window.scrollTo(0, top - TOP_BAR - SCROLL_MARGIN);
  } else if (bottom > shownBottom) {
    window.scrollTo(0, bottom - window.innerHeight + bottomBar + SCROLL_MARGIN);
  }
}

function hasAsset(layout: MonthLayout | undefined, assetId: string) {
  return (
    layout?.lines.some(({ cells }) =>
      cells.some(({ asset }) => asset.id === assetId),
    ) === true
  );
}

function loadedHeight(layout: MonthLayout | undefined): number {
  return layout ? layout.height - layout.restHeight : 0;
}

/** The line `offset` falls on, if it is loaded. */
function lineAt(layout: MonthLayout | undefined, offset: number) {
  let end = 0;
  return layout?.lines.find((line) => {
    end += line.height;
    return offset < end;
  });
}

/** Where the line of an asset starts in its month. */
function topOf(layout: MonthLayout, assetId: string): number | undefined {
  let top = 0;
  for (const line of layout.lines) {
    if (line.cells.some(({ asset }) => asset.id === assetId)) {
      return top;
    }
    top += line.height;
  }
  return undefined;
}
