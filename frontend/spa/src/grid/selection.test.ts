import { QueryClient } from "@tanstack/react-query";
import { beforeEach, expect, test } from "vitest";
import { client } from "@/api/client.gen";
import { monthsOptions } from "./month-query";
import { createSelection, rangeBetween } from "./selection";

/** Each month's ids, newest first. */
const LIBRARY: Record<string, string[]> = {
  "2025-12": ["d3", "d2", "d1"],
  "2025-11": ["n5", "n4", "n3", "n2", "n1"],
  "2025-10": ["o3", "o2", "o1"],
};
const PAGE = 2;
/** The pages asked for, `<month>+<from>`, with `v` when for a view. */
let asked: string[];
let failing: string | undefined;
let queryClient: QueryClient;

beforeEach(() => {
  asked = [];
  failing = undefined;
  queryClient = new QueryClient({
    defaultOptions: {
      queries: { staleTime: Number.POSITIVE_INFINITY, retry: false },
    },
  });
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: async (request) => {
      const url = new URL((request as Request).url);
      const month = url.pathname.split("/").at(-1) ?? "";
      const from = Number(url.searchParams.get("cursor") ?? 0);
      const page = `${month}+${from}`;
      asked.push(`${page}${url.search.includes("view") ? "v" : ""}`);
      if (page === failing) {
        return new Response(null, { status: 500 });
      }
      const all = LIBRARY[month] ?? [];
      const items = all.slice(from, from + PAGE).map((id) => ({ id }));
      const end = from + items.length;
      return Response.json({
        items,
        next_cursor: end < all.length ? String(end) : null,
      });
    },
  });
  const items = Object.entries(LIBRARY).map(([month, ids]) => ({
    month,
    count: ids.length,
  }));
  queryClient.setQueryData(monthsOptions().queryKey, { items });
  queryClient.setQueryData(monthsOptions("favorites").queryKey, { items });
});

function ids(selection: ReturnType<typeof createSelection>): string[] {
  return [...selection.store.get().keys()];
}

test("a range is every id between two, either way round", () => {
  const all = ["a", "b", "c", "d"];
  expect(rangeBetween(all, "b", "d")).toEqual(["b", "c", "d"]);
  expect(rangeBetween(all, "d", "b")).toEqual(["b", "c", "d"]);
  expect(rangeBetween(all, "gone", "c")).toEqual(["c"]);
});

test("a click selects or deselects one", () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("d2", "2025-12");
  selection.toggle("n4", "2025-11");
  expect(ids(selection)).toEqual(["d2", "n4"]);
  selection.toggle("n4", "2025-11");
  selection.toggle("d2", "2025-12");
  expect(ids(selection)).toEqual([]);
});

test("a range loads the months and pages between first", async () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("d2", "2025-12");
  await selection.selectRange("o2", "2025-10");
  expect(ids(selection).sort()).toEqual(
    ["d2", "d1", "n5", "n4", "n3", "n2", "n1", "o3", "o2"].sort(),
  );
  // Of the oldest month, only up to where the range ends.
  expect(asked.sort()).toEqual(
    [
      "2025-12+0",
      "2025-12+2",
      "2025-11+0",
      "2025-11+2",
      "2025-11+4",
      "2025-10+0",
    ].sort(),
  );
  expect(ids(selection).at(-1)).toBe("o2");
});

test("a range in one month loads only up to its ends", async () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("n5", "2025-11");
  await selection.selectRange("n4", "2025-11");
  expect(ids(selection)).toEqual(["n5", "n4"]);
  expect(asked).toEqual(["2025-11+0"]);
});

test("a range adds to what is selected, upward too, in its own view", async () => {
  const selection = createSelection(queryClient, "favorites");
  selection.toggle("o1", "2025-10");
  selection.toggle("n2", "2025-11");
  await selection.selectRange("n4", "2025-11");
  expect(ids(selection).sort()).toEqual(["o1", "n2", "n3", "n4"].sort());
  expect(asked.every((page) => page.endsWith("v"))).toBe(true);
});

test("deselecting the last one selected moves the start to the one before", async () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("n5", "2025-11");
  selection.toggle("d3", "2025-12");
  selection.toggle("d3", "2025-12");
  await selection.selectRange("n3", "2025-11");
  expect(ids(selection).sort()).toEqual(["n5", "n4", "n3"].sort());
});

test("with nothing selected, Shift selects just that one", async () => {
  const selection = createSelection(queryClient, "timeline");
  await selection.selectRange("n3", "2025-11");
  expect(ids(selection)).toEqual(["n3"]);
  expect(asked).toEqual([]);
});

test("a click while a range loads wins over it", async () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("d3", "2025-12");
  const range = selection.selectRange("o1", "2025-10");
  selection.toggle("d1", "2025-12");
  await range;
  expect(ids(selection)).toEqual(["d3", "d1"]);
});

test("a page that fails leaves the selection as it was", async () => {
  failing = "2025-11+2";
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("d3", "2025-12");
  await selection.selectRange("o1", "2025-10");
  expect(ids(selection)).toEqual(["d3"]);
});

test("an action's deselect and clear take what they name, and stop a range", async () => {
  const selection = createSelection(queryClient, "timeline");
  let changes = 0;
  selection.store.subscribe(() => {
    changes += 1;
  });
  selection.toggle("d3", "2025-12");
  selection.toggle("d1", "2025-12");
  selection.toggle("n5", "2025-11");
  changes = 0;
  selection.deselect(["gone"]);
  expect(changes).toBe(0);
  selection.deselect(["d3", "n5"]);
  expect(ids(selection)).toEqual(["d1"]);

  const range = selection.selectRange("o1", "2025-10");
  selection.clear();
  await range;
  expect(ids(selection)).toEqual([]);
});

test("an action starting drops a range still loading", async () => {
  const selection = createSelection(queryClient, "timeline");
  selection.toggle("d3", "2025-12");
  const range = selection.selectRange("o1", "2025-10");
  selection.stopRange();
  await range;
  expect(ids(selection)).toEqual(["d3"]);
});
