// Moving the grid's focus with the arrows (design/frontend-grid.md), over the
// layouts of the months drawn.

import type { Asset } from "@/api/types.gen";
import { GRID_ATTRIBUTE } from "@/lib/shortcuts";
import { HEADER_HEIGHT, type MonthLayout } from "./layout";

export type Arrow = "arrowleft" | "arrowright" | "arrowup" | "arrowdown";

export function isArrow(key: string): key is Arrow {
  return (
    key === "arrowleft" ||
    key === "arrowright" ||
    key === "arrowup" ||
    key === "arrowdown"
  );
}

/** A month of the grid in order, with its layout once something is loaded. */
export interface PlacedMonth {
  month: string;
  layout: MonthLayout<Asset> | undefined;
}

/** Where an asset is: its month, line and cell. */
interface Spot {
  month: number;
  line: number;
  cell: number;
}

export type Step =
  /** The asset the focus goes to. */
  | { kind: "asset"; month: string; assetId: string }
  /** What comes next is not loaded: the month to load first. */
  | { kind: "load"; month: string };

/**
 * Where the arrow takes the focus from `assetId`: the asset before or after
 * it in the grid's order, or the nearest one in the line above or below,
 * across months; undefined at an end, or when `assetId` is not drawn.
 */
export function step(
  months: readonly PlacedMonth[],
  assetId: string,
  arrow: Arrow,
): Step | undefined {
  const from = find(months, assetId);
  if (!from) {
    return undefined;
  }
  const lines = linesOf(months[from.month]);
  const line = lines[from.line];
  const cell = line?.cells[from.cell];
  if (!line || !cell) {
    return undefined;
  }
  const center = cell.left + cell.width / 2;
  switch (arrow) {
    case "arrowright": {
      const next = line.cells[from.cell + 1] ?? lines[from.line + 1]?.cells[0];
      return next ? at(months, from.month, next.asset) : after(months, from);
    }
    case "arrowleft": {
      const previous =
        line.cells[from.cell - 1] ?? lines[from.line - 1]?.cells.at(-1);
      if (previous) {
        return at(months, from.month, previous.asset);
      }
      return before(months, from.month, (lines) => lines.at(-1)?.cells.at(-1));
    }
    case "arrowdown": {
      const below = lines[from.line + 1];
      if (below) {
        return at(months, from.month, nearest(below.cells, center));
      }
      const next = after(months, from, (lines) =>
        lines[0] ? nearest(lines[0].cells, center) : undefined,
      );
      return next;
    }
    case "arrowup": {
      const above = lines[from.line - 1];
      if (above) {
        return at(months, from.month, nearest(above.cells, center));
      }
      return before(months, from.month, (lines) => {
        const last = lines.at(-1);
        return last ? { asset: nearest(last.cells, center) } : undefined;
      });
    }
  }
}

/**
 * Where an asset's thumbnail is in the page: its top and bottom, from the
 * start of its month at `monthTop`.
 */
export function cellBox(
  layout: MonthLayout<Asset>,
  assetId: string,
  monthTop: number,
): { top: number; bottom: number } | undefined {
  let top = monthTop;
  for (const line of layout.lines) {
    if (line.cells.some(({ asset }) => asset.id === assetId)) {
      const cellTop = top + (line.headers.length > 0 ? HEADER_HEIGHT : 0);
      return { top: cellTop, bottom: cellTop + line.rowHeight };
    }
    top += line.height;
  }
  return undefined;
}

function linesOf(month: PlacedMonth | undefined) {
  return month?.layout?.lines ?? [];
}

function find(months: readonly PlacedMonth[], assetId: string) {
  for (const [month, placed] of months.entries()) {
    for (const [line, { cells }] of linesOf(placed).entries()) {
      const cell = cells.findIndex(({ asset }) => asset.id === assetId);
      if (cell !== -1) {
        return { month, line, cell } satisfies Spot;
      }
    }
  }
  return undefined;
}

function at(months: readonly PlacedMonth[], month: number, asset: Asset): Step {
  return {
    kind: "asset",
    month: months[month]?.month ?? "",
    assetId: asset.id,
  };
}

/** The cell whose middle is nearest `center`. */
function nearest(
  cells: readonly { asset: Asset; left: number; width: number }[],
  center: number,
): Asset {
  let best = cells[0];
  for (const cell of cells) {
    const distance = Math.abs(cell.left + cell.width / 2 - center);
    if (best && distance < Math.abs(best.left + best.width / 2 - center)) {
      best = cell;
    }
  }
  return (best as { asset: Asset }).asset;
}

type Lines = MonthLayout<Asset>["lines"];

/**
 * What comes after the end of the month at `from`: the rest of that month to
 * load, or `pick` of the next month's lines (its first asset by default).
 */
function after(
  months: readonly PlacedMonth[],
  from: Spot,
  pick: (lines: Lines) => Asset | undefined = (lines) =>
    lines[0]?.cells[0]?.asset,
): Step | undefined {
  const current = months[from.month];
  if (current?.layout && current.layout.restHeight > 0) {
    return { kind: "load", month: current.month };
  }
  const next = months[from.month + 1];
  if (!next) {
    return undefined;
  }
  const asset = next.layout && pick(next.layout.lines);
  return asset
    ? at(months, from.month + 1, asset)
    : { kind: "load", month: next.month };
}

/**
 * What comes before the start of the month at `month`: `pick` of the previous
 * month's lines, once that month is whole, since it loads from its start.
 */
function before(
  months: readonly PlacedMonth[],
  month: number,
  pick: (lines: Lines) => { asset: Asset } | undefined,
): Step | undefined {
  const previous = months[month - 1];
  if (!previous) {
    return undefined;
  }
  const layout = previous.layout;
  const picked = layout && layout.restHeight === 0 && pick(layout.lines);
  return picked
    ? at(months, month - 1, picked.asset)
    : { kind: "load", month: previous.month };
}

/** The link of an asset in the grid, if it is drawn. */
export function cellLink(assetId: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(
    `[${GRID_ATTRIBUTE}] [data-asset-id="${CSS.escape(assetId)}"] a`,
  );
}

/** The asset of the grid's cell that has the focus. */
export function focusedCell(): string | undefined {
  const { activeElement } = document;
  const cell = activeElement?.closest<HTMLElement>(
    `[${GRID_ATTRIBUTE}] [data-asset-id]`,
  );
  return cell?.dataset.assetId;
}

/**
 * The asset drawn after `assetId` in the grid, or before it when it is the
 * last, skipping those `leaving` with it: where the focus goes when it leaves.
 */
export function cellAfter(
  assetId: string,
  leaving: ReadonlySet<string>,
): string | undefined {
  const cells = [
    ...document.querySelectorAll<HTMLElement>(
      `[${GRID_ATTRIBUTE}] [data-asset-id]`,
    ),
  ].map((cell) => cell.dataset.assetId);
  const at = cells.indexOf(assetId);
  if (at === -1) {
    return undefined;
  }
  const stays = (id: string | undefined) =>
    id !== undefined && !leaving.has(id);
  return cells.slice(at + 1).find(stays) ?? cells.slice(0, at).findLast(stays);
}
