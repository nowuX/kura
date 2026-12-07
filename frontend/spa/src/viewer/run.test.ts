import { expect, test } from "vitest";
import type { BucketItem, BucketPage } from "@/api/types.gen";
import { findRun } from "./run";

interface Library {
  [month: string]: { pages: number[]; hasMore?: boolean } | undefined;
}

const MONTHS = ["2025-03", "2025-02", "2025-01"];

function asset(id: string): BucketItem {
  return {
    id,
    captured_at: "2025-01-01T10:00:00.000",
    width: 4,
    height: 3,
    type: "photo",
    state: "ready",
    favorite: false,
    archived: false,
  };
}

/** The run of a library whose assets are `<month>/<place in it>`. */
function run(library: Library, month: string, id: string) {
  const pagesOf = (of: string): BucketPage[] | undefined => {
    let count = 0;
    return library[of]?.pages.map((length, index, { length: pages }) => ({
      items: Array.from({ length }, () => asset(`${of}/${count++}`)),
      next_cursor: index < pages - 1 || library[of]?.hasMore ? "more" : null,
    }));
  };
  const { assets, ...rest } = findRun(MONTHS, pagesOf, month, id);
  return { ids: assets?.map((asset) => asset.id), ...rest };
}

test("a run goes over whole months, in the grid's order", () => {
  const library = {
    "2025-03": { pages: [2] },
    "2025-02": { pages: [1, 1] },
    "2025-01": { pages: [1] },
  };
  expect(run(library, "2025-02", "2025-02/1")).toEqual({
    ids: ["2025-03/0", "2025-03/1", "2025-02/0", "2025-02/1", "2025-01/0"],
    months: MONTHS,
    wanted: [],
  });
});

test("the month loads up to the asset", () => {
  const library = { "2025-02": { pages: [10], hasMore: true } };
  expect(run({}, "2025-02", "2025-02/12")).toEqual({
    ids: undefined,
    months: ["2025-02"],
    wanted: ["2025-02"],
  });
  expect(run(library, "2025-02", "2025-02/12").wanted).toEqual(["2025-02"]);
  expect(run(library, "2025-02", "2025-02/9").ids).toHaveLength(10);
});

test("an asset that is not in its month is not found", () => {
  const library = { "2025-02": { pages: [10] } };
  expect(run(library, "2025-02", "2025-02/12")).toEqual({
    ids: undefined,
    months: ["2025-02"],
    wanted: [],
  });
});

test("far from its ends a run wants nothing more", () => {
  const library = {
    "2025-03": { pages: [2], hasMore: true },
    "2025-02": { pages: [1000], hasMore: true },
  };
  expect(run(library, "2025-02", "2025-02/500")).toMatchObject({
    months: ["2025-02"],
    wanted: [],
  });
});

test("near an end it wants what comes next, and never skips what is not loaded", () => {
  const inside = { "2025-02": { pages: [100], hasMore: true } };
  expect(run(inside, "2025-02", "2025-02/60")).toMatchObject({
    months: ["2025-02"],
    wanted: ["2025-02"],
  });
  const after = { "2025-02": { pages: [100] } };
  expect(run(after, "2025-02", "2025-02/60")).toMatchObject({
    months: ["2025-02", "2025-01"],
    wanted: ["2025-01"],
  });
  const before = {
    "2025-03": { pages: [1000], hasMore: true },
    "2025-02": { pages: [100] },
  };
  const { ids, ...rest } = run(before, "2025-02", "2025-02/10");
  expect(ids?.[0]).toBe("2025-02/0");
  expect(rest).toEqual({
    months: ["2025-03", "2025-02"],
    wanted: ["2025-03"],
  });
});

test("a month the list does not have yet stands alone", () => {
  const library = { "2025-04": { pages: [2] }, "2025-03": { pages: [2] } };
  expect(run(library, "2025-04", "2025-04/0")).toEqual({
    ids: ["2025-04/0", "2025-04/1"],
    months: ["2025-04"],
    wanted: [],
  });
});
