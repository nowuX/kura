import { InfiniteQueryObserver, QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { detailQueryKey } from "@/api/@tanstack/react-query.gen";
import { client } from "@/api/client.gen";
import { monthOptions } from "@/grid/month-query";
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
        const { pathname } = new URL((request as Request).url);
        answers.push({
          path: pathname.replace("/api/v1/timeline/", ""),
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
