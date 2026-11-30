import { useQueryClient } from "@tanstack/react-query";
import {
  useWindowVirtualizer,
  type VirtualItem,
  type Virtualizer,
} from "@tanstack/react-virtual";
import {
  useCallback,
  useLayoutEffect,
  useReducer,
  useRef,
  useState,
} from "react";
import type { Bucket } from "@/api/types.gen";
import type { MonthLayout } from "./layout";
import { Month, monthLayout, monthOptions } from "./month";

/** Months drawn, and so loaded, beyond the window. */
const OVERSCAN = 1;

/** Every month in order, with the scroll of all of them from the start. */
export function Grid({ months }: { months: readonly Bucket[] }) {
  const list = useRef<HTMLDivElement>(null);
  const [box, setBox] = useState<{ width: number; top: number }>();

  useLayoutEffect(() => {
    const element = list.current;
    if (!element) {
      return;
    }
    const measure = () => {
      const { width, top } = element.getBoundingClientRect();
      const next = {
        width: Math.floor(width),
        top: Math.round(top + window.scrollY),
      };
      setBox((box) =>
        box?.width === next.width && box.top === next.top ? box : next,
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  return (
    <div ref={list} className="max-sm:-mx-3">
      {box && box.width > 0 && (
        <Months months={months} width={box.width} top={box.top} />
      )}
    </div>
  );
}

function Months({
  months,
  width,
  top,
}: {
  months: readonly Bucket[];
  width: number;
  top: number;
}) {
  const queryClient = useQueryClient();
  const virtualizer = useWindowVirtualizer({
    count: months.length,
    estimateSize: (index) => {
      const bucket = months[index] as Bucket;
      const { queryKey } = monthOptions(bucket.month);
      const pages = queryClient.getQueryData(queryKey);
      return monthLayout(bucket, pages, width).height;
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
  const onLayout = useStableHeights(virtualizer, months, width);
  useKeepPlace(virtualizer, width);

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

/**
 * Takes the height of each month as it loads, with what is seen kept in place:
 * a month whose end is seen under its unloaded part grows upward.
 */
function useStableHeights(
  virtualizer: WindowVirtualizer,
  months: readonly Bucket[],
  width: number,
) {
  /** How tall the loaded part of each month is. */
  const loadedHeights = useRef(new Map<VirtualItem["key"], number>());
  const lastWidth = useRef(width);

  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = (
    item: VirtualItem,
    _delta,
    { scrollOffset, scrollRect },
  ) => {
    const top = scrollOffset ?? 0;
    const bottom = top + (scrollRect?.height ?? 0);
    const loadedEnd = item.start + (loadedHeights.current.get(item.key) ?? 0);
    return item.start < top && loadedEnd <= top && item.end < bottom;
  };

  // After the months, whose effects run first.
  useLayoutEffect(() => {
    lastWidth.current = width;
  }, [width]);

  return useCallback(
    (month: string, layout: MonthLayout | undefined) => {
      if (!layout) {
        loadedHeights.current.delete(month);
        return;
      }
      const index = months.findIndex((bucket) => bucket.month === month);
      // With a new width every height is about to be taken again.
      if (index !== -1 && lastWidth.current === width) {
        virtualizer.resizeItem(index, layout.height);
      }
      loadedHeights.current.set(month, layout.height - layout.restHeight);
    },
    [virtualizer, months, width],
  );
}

/** Keeps the same part of the same month at the top when the width changes. */
function useKeepPlace(virtualizer: WindowVirtualizer, width: number) {
  const place = useRef<{ index: number; part: number }>(undefined);
  const lastWidth = useRef(width);
  const target = useRef<number>(undefined);
  const [, redraw] = useReducer((count: number) => count + 1, 0);

  const remember = useCallback(() => {
    const top = window.scrollY;
    const item = virtualizer.getVirtualItemForOffset(top);
    place.current =
      item && top > item.start
        ? { index: item.index, part: (top - item.start) / item.size }
        : undefined;
  }, [virtualizer]);

  useLayoutEffect(() => {
    if (lastWidth.current !== width) {
      lastWidth.current = width;
      virtualizer.measure();
      // Takes the new heights now.
      virtualizer.getTotalSize();
      const { index, part } = place.current ?? {};
      const item = virtualizer.measurementsCache[index ?? -1];
      if (item && part !== undefined) {
        target.current = item.start + part * item.size;
        // Draws the months there, and not those now at the old offset.
        virtualizer.scrollOffset = target.current;
      }
    } else if (target.current !== undefined) {
      // The page is now as tall as its new heights.
      window.scrollTo(0, target.current);
      target.current = undefined;
      redraw();
    } else {
      remember();
    }
  });

  useLayoutEffect(() => {
    const onScroll = () => {
      if (target.current === undefined) {
        remember();
      }
    };
    window.addEventListener("scroll", onScroll, { passive: true });
    return () => window.removeEventListener("scroll", onScroll);
  }, [remember]);
}
