// The justified layout of a month (design/frontend-grid.md): every thumbnail
// keeps its shape, rows fill the width, and small days share a row. All in
// pixels, from the sizes `api` gives, before any thumbnail loads.

import type { Asset } from "@/api/types.gen";

const GAP = 4;
const GROUP_GAP = 16;
/** The strip above a row where the days that start in it are written. */
export const HEADER_HEIGHT = 40;
/** Below it a day would not fit over its only photo. */
const MIN_GROUP_WIDTH = 100;
const PHONE_WIDTH = 640;
const PHONE_ROW_HEIGHT = 120;
const ROW_HEIGHT = 200;
/** A row may grow this much to end before an asset that would shrink it more. */
const MAX_STRETCH = 1.3;
/** Where an error and its retry button fit. */
const MIN_REST_HEIGHT = 200;
/** The usual shape of a photo, gap included, for those not loaded yet. */
const USUAL_RATIO = 1.4;

export interface Cell<A extends Asset = Asset> {
  asset: A;
  left: number;
  width: number;
}

export interface Header {
  /** `YYYY-MM-DD`. */
  day: string;
  left: number;
  width: number;
}

/** A row of thumbnails, under the headers of the days that start in it. */
export interface Line<A extends Asset = Asset> {
  /** Its first asset. */
  key: string;
  headers: Header[];
  cells: Cell<A>[];
  rowHeight: number;
  /** With the headers and the space below. */
  height: number;
}

export interface MonthLayout<A extends Asset = Asset> {
  lines: Line<A>[];
  /** The space kept for what is not loaded. */
  restHeight: number;
  height: number;
}

interface Row<A extends Asset> {
  cells: Cell<A>[];
  height: number;
  isFull: boolean;
}

/**
 * `remaining` is how many assets the month has beyond those loaded; `dayOf`
 * gives the day each is grouped under, its capture date by default.
 */
export function layoutMonth<A extends Asset>(
  assets: readonly A[],
  remaining: number,
  width: number,
  dayOf: (asset: A) => string = (asset) => asset.captured_at.slice(0, 10),
): MonthLayout<A> {
  const target = width < PHONE_WIDTH ? PHONE_ROW_HEIGHT : ROW_HEIGHT;
  const lines: Line<A>[] = [];
  /** Where the next small day goes in the last line; 0 when it takes none. */
  let nextLeft = 0;
  for (const { day, assets: dayAssets } of groupByDay(assets, dayOf)) {
    const rows = justify(dayAssets, width, target);
    const [first] = rows;
    const last = first?.cells.at(-1);
    if (!first || !last) {
      continue;
    }
    const isSmall = rows.length === 1 && !first.isFull;
    const groupWidth = isSmall
      ? Math.min(Math.max(last.left + last.width, MIN_GROUP_WIDTH), width)
      : width;
    const shared = lines.at(-1);
    if (isSmall && shared && nextLeft > 0 && nextLeft + groupWidth <= width) {
      shared.headers.push({ day, left: nextLeft, width: groupWidth });
      for (const cell of first.cells) {
        shared.cells.push({ ...cell, left: cell.left + nextLeft });
      }
      nextLeft += groupWidth + GROUP_GAP;
      continue;
    }
    rows.forEach(({ cells, height }, index) => {
      const headers = index === 0 ? [{ day, left: 0, width: groupWidth }] : [];
      lines.push({
        key: cells[0]?.asset.id ?? day,
        headers,
        cells,
        rowHeight: height,
        height: height + GAP + (index === 0 ? HEADER_HEIGHT : 0),
      });
    });
    nextLeft = isSmall ? groupWidth + GROUP_GAP : 0;
  }
  const restHeight = estimateHeight(remaining, width, target);
  const linesHeight = lines.reduce((sum, { height }) => sum + height, 0);
  return { lines, restHeight, height: linesHeight + restHeight };
}

/** About as tall as `count` assets will be. */
function estimateHeight(count: number, width: number, target: number): number {
  if (count === 0) {
    return 0;
  }
  const rows = Math.ceil((count * target * USUAL_RATIO) / width);
  return Math.max(rows * (target + GAP) + HEADER_HEIGHT, MIN_REST_HEIGHT);
}

function groupByDay<A extends Asset>(
  assets: readonly A[],
  dayOf: (asset: A) => string,
) {
  const groups: { day: string; assets: A[] }[] = [];
  for (const asset of assets) {
    const day = dayOf(asset);
    const group = groups.at(-1);
    if (group?.day === day) {
      group.assets.push(asset);
    } else {
      groups.push({ day, assets: [asset] });
    }
  }
  return groups;
}

/** Rows that fill `width`, as close to `target` high as they can; the last one
 * may not fill it and is then not stretched. */
function justify<A extends Asset>(
  assets: readonly A[],
  width: number,
  target: number,
): Row<A>[] {
  const rows: Row<A>[] = [];
  let row: A[] = [];
  for (const asset of assets) {
    const before = fillHeight(row, width);
    const after = fillHeight([...row, asset], width);
    const isBetterBefore =
      before <= target * MAX_STRETCH && before - target < target - after;
    if (after <= target && isBetterBefore) {
      rows.push(place(row, before, width));
      row = [];
    }
    // Photos so narrow that the gaps alone would fill the row.
    if ((row.length + 1) * (GAP + 1) > width) {
      rows.push(place(row, target));
      row = [];
    }
    row.push(asset);
    if (fillHeight(row, width) <= target) {
      rows.push(place(row, fillHeight(row, width), width));
      row = [];
    }
  }
  if (row.length > 0) {
    rows.push(place(row, target));
  }
  return rows;
}

/** How high a row of `assets` is when it fills `width`. */
function fillHeight(assets: readonly Asset[], width: number): number {
  const ratios = assets.reduce((sum, asset) => sum + ratio(asset), 0);
  return (width - GAP * (assets.length - 1)) / ratios;
}

function ratio({ width, height }: Asset): number {
  return width / height;
}

/** Places a row on whole pixels, ending at `fill` when it is given. */
function place<A extends Asset>(
  assets: readonly A[],
  height: number,
  fill?: number,
): Row<A> {
  let left = 0;
  const cells = assets.map((asset, index) => {
    const isLast = index === assets.length - 1;
    const cellWidth = Math.max(1, ratio(asset) * height);
    const start = Math.round(left);
    const end =
      isLast && fill !== undefined ? fill : Math.round(left + cellWidth);
    left += cellWidth + GAP;
    return { asset, left: start, width: Math.max(1, end - start) };
  });
  return {
    cells,
    height: Math.max(1, Math.round(height)),
    isFull: fill !== undefined,
  };
}
