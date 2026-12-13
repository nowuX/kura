import {
  InfiniteQueryObserver,
  QueryClient,
  QueryObserver,
} from "@tanstack/react-query";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import {
  albumHeaderOptions,
  albumHeaderQueryKey,
  detailQueryKey,
} from "@/api/@tanstack/react-query.gen";
import { client } from "@/api/client.gen";
import { albumView, monthOptions, monthsOptions } from "@/grid/month-query";
import { createRefetch } from "./refetch";

let answers: {
  path: string;
  give: (items?: unknown[], next?: string) => void;
}[];
let queryClient: QueryClient;

beforeEach(() => {
  answers = [];
  queryClient = new QueryClient({
    defaultOptions: { queries: { staleTime: Number.POSITIVE_INFINITY } },
  });
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: (request) =>
      new Promise((resolve) => {
        const { pathname, search } = new URL((request as Request).url);
        answers.push({
          path: pathname.replace("/api/v1/timeline/", "") + search,
          give: (items = [], next) =>
            resolve(Response.json({ items, next_cursor: next ?? null })),
        });
      }),
  });
});

afterEach(() => queryClient.clear());

function event(...months: string[]): string {
  const assets = months.map((month) => ({ id: "0193", capture_month: month }));
  return JSON.stringify({ assets });
}

function observe(month: string) {
  return new InfiniteQueryObserver(queryClient, monthOptions(month)).subscribe(
    () => {},
  );
}

async function settle() {
  await vi.waitFor(() => expect(queryClient.isFetching()).toBe(0));
}

test("an event makes the details it names old", async () => {
  const details = ["0193", "0194"].map((id) =>
    detailQueryKey({ path: { id } }),
  );
  for (const key of details) {
    queryClient.setQueryData(key, { file_name: "a.jpg" });
  }
  createRefetch(queryClient).assets(event("2025-12"));
  const areOld = details.map(
    (key) => queryClient.getQueryState(key)?.isInvalidated,
  );
  expect(areOld).toEqual([true, false]);
});

test("an event refetches the months it names, once each", async () => {
  for (const month of ["2025-12", "2025-11"]) {
    observe(month);
    await vi.waitFor(() => expect(answers.at(-1)?.path).toContain(month));
    answers.at(-1)?.give();
    await settle();
  }
  answers = [];
  createRefetch(queryClient).assets(event("2025-12", "2025-12", "2024-01"));
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  expect(answers[0]?.path).toBe("buckets/2025-12");
});

test("events during a refetch are followed by one more, not a restart", async () => {
  observe("2025-12");
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers[0]?.give();
  await settle();

  const refetch = createRefetch(queryClient);
  refetch.assets(event("2025-12"));
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  refetch.assets(event("2025-12"));
  refetch.assets(event("2025-12"));
  answers[1]?.give();
  await vi.waitFor(() => expect(answers).toHaveLength(3));
  answers[2]?.give();
  await settle();
  expect(answers).toHaveLength(3);
});

test("an event during the first load is not lost", async () => {
  observe("2025-12");
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  createRefetch(queryClient).assets(event("2025-12"));
  answers[0]?.give();
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  answers[1]?.give();
  await settle();
  expect(answers).toHaveLength(2);
});

test("an event while a route's loader asks is followed by one more, once shown", async () => {
  const options = albumHeaderOptions({ path: { id: "0193" } });
  const loading = queryClient.ensureQueryData(options);
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  // No component reads it yet.
  createRefetch(queryClient).assets(event("2025-12"));
  // The event waits, without keeping the answer from coming.
  await new Promise((resolve) => setTimeout(resolve));
  answers[0]?.give();
  await loading;
  expect(answers).toHaveLength(1);
  new QueryObserver(queryClient, options).subscribe(() => {});
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  answers[1]?.give();
  await settle();
  expect(answers).toHaveLength(2);
});

test("a page on its way is not cut short by an event", async () => {
  const observer = new InfiniteQueryObserver(
    queryClient,
    monthOptions("2025-12"),
  );
  observer.subscribe(() => {});
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  answers[0]?.give([], "next");
  await settle();

  const nextPage = observer.fetchNextPage();
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  createRefetch(queryClient).assets(event("2025-12"));
  answers[1]?.give();
  await nextPage;
  expect(observer.getCurrentResult().data?.pages).toHaveLength(2);
  // And then both pages again.
  await vi.waitFor(() => expect(answers).toHaveLength(3));
  answers[2]?.give([], "next");
  await vi.waitFor(() => expect(answers).toHaveLength(4));
  answers[3]?.give();
  await settle();
  expect(answers).toHaveLength(4);
});

test("each view refetches the month of its own grouping and its month list", async () => {
  const views = [
    ["timeline", "2020-05"],
    ["favorites", "2020-05"],
    ["recent", "2025-12"],
    ["trash", "2026-01"],
    ["archive", "2020-04"],
  ] as const;
  for (const [view, month] of views) {
    new InfiniteQueryObserver(queryClient, monthOptions(month, view)).subscribe(
      () => {},
    );
    new QueryObserver(queryClient, monthsOptions(view)).subscribe(() => {});
  }
  await vi.waitFor(() => expect(answers).toHaveLength(views.length * 2));
  for (const answer of answers) {
    answer.give();
  }
  await settle();
  answers = [];
  const assets = [
    {
      id: "0193",
      capture_month: "2020-05",
      upload_month: "2025-12",
      trashed_month: "2026-01",
    },
  ];
  createRefetch(queryClient).assets(JSON.stringify({ assets }));
  await vi.waitFor(() => expect(answers).toHaveLength(9));
  expect(answers.map(({ path }) => path).sort()).toEqual([
    "buckets",
    "buckets/2020-05",
    "buckets/2020-05?view=favorites",
    "buckets/2025-12?view=recent",
    "buckets/2026-01?view=trash",
    "buckets?view=archive",
    "buckets?view=favorites",
    "buckets?view=recent",
    "buckets?view=trash",
  ]);
});

/** The keys of what `act` asked to refetch. */
function refetched(act: () => void) {
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");
  act();
  const keys = invalidate.mock.calls.map(([filters]) => filters?.queryKey);
  invalidate.mockRestore();
  return keys;
}

const NO_PAGES = { pages: [], pageParams: [] } as never;

test("an album event refetches its header, its month list and its months loaded", () => {
  const album = albumView("0193");
  const other = albumView("0194");
  for (const view of [album, other, "timeline" as const]) {
    queryClient.setQueryData(monthOptions("2025-12", view).queryKey, NO_PAGES);
  }
  const keys = refetched(() =>
    createRefetch(queryClient).albums(
      JSON.stringify({ albums: [{ id: "0193" }] }),
    ),
  );
  expect(keys).toContainEqual(albumHeaderQueryKey({ path: { id: "0193" } }));
  expect(keys).toContainEqual(monthsOptions(album).queryKey);
  expect(keys).toContainEqual(monthOptions("2025-12", album).queryKey);
  expect(keys).not.toContainEqual(monthOptions("2025-12", other).queryKey);
  expect(keys).not.toContainEqual(monthOptions("2025-12").queryKey);
});

test("an asset event refetches the albums seen: headers, month lists, months", () => {
  const album = albumView("0193");
  queryClient.setQueryData(monthsOptions(album).queryKey, { items: [] });
  queryClient.setQueryData(albumHeaderQueryKey({ path: { id: "0193" } }), {
    name: "Trip",
  } as never);
  const keys = refetched(() =>
    createRefetch(queryClient).assets(event("2025-12")),
  );
  expect(keys).toContainEqual(albumHeaderQueryKey({ path: { id: "0193" } }));
  expect(keys).toContainEqual(monthsOptions(album).queryKey);
  expect(keys).toContainEqual(monthOptions("2025-12", album).queryKey);
});
