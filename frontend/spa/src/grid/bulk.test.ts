import { QueryClient } from "@tanstack/react-query";
import { beforeEach, expect, test } from "vitest";
import { client } from "@/api/client.gen";
import { barActionsOf, isAllFavorite, leavesView, runBulk } from "./bulk";
import { monthOptions } from "./month-query";

/** The bodies sent, and the answer of each request in turn. */
let sent: { action: string; ids: string[] }[];
let statuses: number[];

beforeEach(() => {
  sent = [];
  statuses = [];
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: async (request) => {
      sent.push(await (request as Request).json());
      return new Response(null, { status: statuses.shift() ?? 204 });
    },
  });
});

function ids(count: number) {
  return Array.from({ length: count }, (_, index) => `a${index}`);
}

test("a selection goes in requests of 1000, one after the other", async () => {
  const done: number[] = [];
  await runBulk(ids(2500), "trash", (batch) => done.push(batch.length));
  expect(sent.map((body) => body.ids.length)).toEqual([1000, 1000, 500]);
  expect(sent.every((body) => body.action === "trash")).toBe(true);
  expect(sent[1]?.ids[0]).toBe("a1000");
  expect(done).toEqual([1000, 1000, 500]);
});

test("a request that fails stops the rest, the earlier ones done", async () => {
  statuses = [204, 500];
  const done: string[][] = [];
  await expect(
    runBulk(ids(2500), "archive", (batch) => done.push([...batch])),
  ).rejects.toBeDefined();
  expect(sent).toHaveLength(2);
  expect(done.map((batch) => batch.length)).toEqual([1000]);
});

test("each view offers its own actions", () => {
  expect(barActionsOf("timeline")).toEqual([
    "toggle_favorite",
    "archive",
    "trash",
    "download",
  ]);
  expect(barActionsOf("recent")).toEqual(barActionsOf("timeline"));
  expect(barActionsOf("favorites")).toEqual([
    "remove_favorite",
    "archive",
    "trash",
    "download",
  ]);
  expect(barActionsOf("archive")).toEqual([
    "toggle_favorite",
    "unarchive",
    "trash",
    "download",
  ]);
  expect(barActionsOf("trash")).toEqual(["restore", "purge"]);
});

test("only favoriting outside the favorites keeps assets in the view", () => {
  expect(leavesView("timeline", "favorite")).toBe(false);
  expect(leavesView("archive", "unfavorite")).toBe(false);
  expect(leavesView("favorites", "unfavorite")).toBe(true);
  expect(leavesView("timeline", "archive")).toBe(true);
  expect(leavesView("archive", "unarchive")).toBe(true);
  expect(leavesView("trash", "restore")).toBe(true);
  expect(leavesView("trash", "purge")).toBe(true);
});

test("a selection is all favorites only when each loaded one is", () => {
  const queryClient = new QueryClient();
  const item = (id: string, favorite: boolean) => ({ id, favorite });
  queryClient.setQueryData(monthOptions("2025-12", "timeline").queryKey, {
    pages: [{ items: [item("a", true), item("b", false)], next_cursor: "2" }],
    pageParams: [undefined],
  } as never);
  queryClient.setQueryData(monthOptions("2025-11", "timeline").queryKey, {
    pages: [{ items: [item("c", true)], next_cursor: null }],
    pageParams: [undefined],
  } as never);
  const all = (entries: [string, string][]) =>
    isAllFavorite(queryClient, "timeline", new Map(entries));
  expect(
    all([
      ["a", "2025-12"],
      ["c", "2025-11"],
    ]),
  ).toBe(true);
  expect(
    all([
      ["a", "2025-12"],
      ["b", "2025-12"],
    ]),
  ).toBe(false);
  // Its month not loaded.
  expect(all([["d", "2025-10"]])).toBe(false);
  expect(all([])).toBe(false);
});
