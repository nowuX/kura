import {
  InfiniteQueryObserver,
  type QueryClient,
  useQueryClient,
} from "@tanstack/react-query";
import { createContext, useContext, useEffect, useState } from "react";
import { createStore, type Store } from "@/lib/store";
import { type GridView, monthOptions, monthsOptions } from "./month-query";

/**
 * What is selected in a grid (design/frontend-grid.md): each id with its month,
 * in the order they were selected, so the last one is where a range starts.
 */
export type Selected = ReadonlyMap<string, string>;

const NONE: Selected = new Map();

/** Where the grid's focus is, which the arrows move. */
export interface GridFocus {
  /** The asset it is on, or was last on: where the arrows start. */
  current?: string;
  /** One to take it once its cell is drawn, after a scroll. */
  pending?: string;
}

/** The selection of one grid, which lives as long as its screen. */
export interface Selection {
  store: Store<Selected>;
  focus: GridFocus;
  /** Selects or deselects one asset. */
  toggle(id: string, month: string): void;
  /**
   * Selects every asset from the last one selected to this one, loading first
   * the months and pages between them; just this one with none selected.
   */
  selectRange(id: string, month: string): Promise<void>;
  /** Deselects these, those an action took out of the view. */
  deselect(ids: readonly string[]): void;
  /** Deselects every asset. */
  clear(): void;
  /**
   * Drops a range still loading: when an action starts, so it acts on what
   * is shown, and when the screen goes.
   */
  stopRange(): void;
}

export function createSelection(
  queryClient: QueryClient,
  view: GridView,
): Selection {
  const store = createStore<Selected>(NONE);
  /** Counts the changes: a range still loading when another comes is dropped. */
  let changes = 0;

  /** Adds `ids`, the last of them last. */
  const select = (ids: readonly string[], monthOf: (id: string) => string) => {
    const next = new Map(store.get());
    for (const id of ids) {
      next.delete(id);
      next.set(id, monthOf(id));
    }
    store.set(next);
  };

  return {
    store,
    focus: {},
    toggle(id, month) {
      changes += 1;
      const current = store.get();
      if (current.has(id)) {
        const next = new Map(current);
        next.delete(id);
        store.set(next);
      } else {
        select([id], () => month);
      }
    },
    async selectRange(id, month) {
      changes += 1;
      const change = changes;
      const anchor = [...store.get()].at(-1);
      const months = queryClient
        .getQueryData(monthsOptions(view).queryKey)
        ?.items.map((bucket) => bucket.month);
      const from = months?.indexOf(anchor?.[1] ?? "") ?? -1;
      const to = months?.indexOf(month) ?? -1;
      if (!anchor || !months || from === -1 || to === -1) {
        select([id], () => month);
        return;
      }
      const [anchorId] = anchor;
      const between = months.slice(Math.min(from, to), Math.max(from, to) + 1);
      // Months are newest first: of the oldest one only its start is needed.
      const older = from < to ? id : anchorId;
      const isCurrent = () => change === changes;
      const loaded = new Map<string, string[]>();
      try {
        await Promise.all(
          between.map(async (each, index) => {
            const until =
              between.length === 1
                ? [anchorId, id]
                : index === between.length - 1
                  ? [older]
                  : [];
            loaded.set(
              each,
              await monthIds(queryClient, each, view, until, isCurrent),
            );
          }),
        );
      } catch {
        // The month that failed says so in the grid, with its retry.
        return;
      }
      if (!isCurrent()) {
        return;
      }
      const ordered = between.flatMap((each) => loaded.get(each) ?? []);
      const monthOf = new Map(
        between.flatMap((each) =>
          (loaded.get(each) ?? []).map((asset) => [asset, each] as const),
        ),
      );
      const range = rangeBetween(ordered, anchorId, id);
      // The one clicked is the last selected.
      select(
        [...range.filter((each) => each !== id), id],
        (each) => monthOf.get(each) ?? month,
      );
    },
    deselect(ids) {
      changes += 1;
      const next = new Map(store.get());
      const removed = ids.filter((id) => next.delete(id));
      if (removed.length > 0) {
        store.set(next.size > 0 ? next : NONE);
      }
    },
    clear() {
      changes += 1;
      store.set(NONE);
    },
    stopRange() {
      changes += 1;
    },
  };
}

/**
 * The ids from `from` to `to`, both included, in the order of `ordered`; only
 * `to` when `from` is not there any more.
 */
export function rangeBetween(
  ordered: readonly string[],
  from: string,
  to: string,
): string[] {
  const start = ordered.indexOf(from);
  const end = ordered.indexOf(to);
  if (start === -1 || end === -1) {
    return [to];
  }
  return ordered.slice(Math.min(start, end), Math.max(start, end) + 1);
}

/**
 * The ids of a month of `view` in order, loading its pages until those of
 * `until` are there, or all of them when it is empty, while `isCurrent`.
 */
async function monthIds(
  queryClient: QueryClient,
  month: string,
  view: GridView,
  until: readonly string[],
  isCurrent: () => boolean,
): Promise<string[]> {
  const options = monthOptions(month, view);
  // Fresh pages are taken as they are; invalidated ones are asked for again.
  await queryClient.infiniteQuery(options);
  const observer = new InfiniteQueryObserver(queryClient, options);
  // Kept while it loads, so it is not collected meanwhile.
  const unsubscribe = observer.subscribe(() => {});
  const idsOf = (result: ReturnType<typeof observer.getCurrentResult>) =>
    (result.data?.pages ?? []).flatMap(({ items }) =>
      items.map(({ id }) => id),
    );
  try {
    let result = observer.getCurrentResult();
    const isEnough = () => {
      const ids = idsOf(result);
      return until.length > 0 && until.every((id) => ids.includes(id));
    };
    while (result.hasNextPage && !isEnough() && isCurrent()) {
      // A page the grid is already asking for is waited for, not asked again.
      result = await observer.fetchNextPage({ cancelRefetch: false });
      if (result.isError) {
        throw result.error;
      }
    }
    return idsOf(result);
  } finally {
    unsubscribe();
  }
}

/** A new selection for a grid's screen, cleared when the screen goes. */
export function useNewSelection(view: GridView): Selection {
  const queryClient = useQueryClient();
  const [selection] = useState(() => createSelection(queryClient, view));
  useEffect(() => () => selection.stopRange(), [selection]);
  return selection;
}

export const SelectionContext = createContext<Selection | undefined>(undefined);

/** The selection of the grid around. */
export function useSelection(): Selection {
  const selection = useContext(SelectionContext);
  if (!selection) {
    throw new Error("a grid needs its screen's selection");
  }
  return selection;
}
