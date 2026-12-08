import type { BucketItem, BucketPage } from "@/api/types.gen";

/** Assets loaded on each side of the one on screen, at least. */
const AHEAD = 50;

/** The assets that can be gone through from one of them. */
export interface Run {
  /** In the grid's order, with no gaps; none until the asset is found. */
  assets?: BucketItem[];
  /** The months it reads. */
  months: string[];
  /** Those of which more must be loaded. */
  wanted: string[];
}

/**
 * The assets loaded around one of `month`. `pagesOf` gives what is loaded of a
 * month, which is always from its start.
 */
export function findRun(
  months: readonly string[],
  pagesOf: (month: string) => readonly BucketPage[] | undefined,
  month: string,
  assetId: string,
): Run {
  const first = load(pagesOf(month));
  const position = first.assets.findIndex(({ id }) => id === assetId);
  if (position === -1) {
    return { months: [month], wanted: first.hasMore ? [month] : [] };
  }
  const run = { months: [month], wanted: [] as string[] };
  const parts = [first.assets];
  const index = months.indexOf(month);

  let after = first.assets.length - position - 1;
  let hasMore = first.hasMore;
  let last = month;
  for (let i = index + 1; after < AHEAD; i += 1) {
    if (hasMore) {
      run.wanted.push(last);
      break;
    }
    const next = index === -1 ? undefined : months[i];
    if (next === undefined) {
      break;
    }
    const part = load(pagesOf(next));
    run.months.push(next);
    parts.push(part.assets);
    after += part.assets.length;
    hasMore = part.hasMore;
    last = next;
  }

  let before = position;
  for (let i = index - 1; i >= 0 && before < AHEAD; i -= 1) {
    const previous = months[i] as string;
    const part = load(pagesOf(previous));
    run.months.unshift(previous);
    if (part.hasMore) {
      // Its end is what comes before, and it loads from its start.
      run.wanted.push(previous);
      break;
    }
    parts.unshift(part.assets);
    before += part.assets.length;
  }
  return { assets: parts.flat(), ...run };
}

function load(pages: readonly BucketPage[] | undefined) {
  return {
    assets: pages?.flatMap(({ items }) => items) ?? [],
    hasMore: pages?.at(-1)?.next_cursor !== null,
  };
}
