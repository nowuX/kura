import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { listAlbumsQueryKey } from "@/api/@tanstack/react-query.gen";
import { client } from "@/api/client.gen";
import { monthOptions, monthsOptions } from "@/grid/month-query";
import { configureApi } from "@/query";
import { createUploads, type Uploads } from "@/uploads/uploads";
import { connection } from "./connection";
import { followEvents, HIDDEN_MS, RETRY_MS } from "./stream";

class FakeEventSource extends EventTarget {
  isClosed = false;
  constructor(readonly url: string) {
    super();
    sources.push(this);
  }
  close() {
    this.isClosed = true;
  }
  tell(type: string, data?: unknown) {
    this.dispatchEvent(
      Object.assign(new Event(type), { data: JSON.stringify(data) }),
    );
  }
}

const sources: FakeEventSource[] = [];
const onUnauthorized = vi.fn();
const refetchAll = vi.fn();
let me: () => Promise<Response>;
let uploads: Uploads;
let stop: (() => void) | undefined;
let endUpload: () => void;
let page: EventTarget & { visibilityState: string };

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  sources.length = 0;
  page = Object.assign(new EventTarget(), { visibilityState: "visible" });
  vi.stubGlobal("window", new EventTarget());
  vi.stubGlobal("document", page);
  vi.stubGlobal("EventSource", FakeEventSource);
  connection.set({ isOffline: false, opens: 0 });
  me = async () => Response.json({ name: "ana", is_owner: true });
  configureApi(onUnauthorized);
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: () => me(),
  });
  uploads = createUploads(
    () => {},
    () => ({
      done: new Promise((resolve) => {
        endUpload = () => resolve(undefined);
      }),
      abort: () => {},
    }),
    async () => ({ max_upload_size: 1024, uploads_per_user: 16 }),
  );
});

afterEach(() => {
  stop?.();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function follow() {
  const queryClient = new QueryClient();
  queryClient.invalidateQueries = refetchAll;
  stop = followEvents(queryClient, uploads);
}

/** The newest stream. */
function stream(): FakeEventSource {
  const last = sources.at(-1);
  if (!last) {
    throw new Error("no stream");
  }
  return last;
}

function setVisibility(visibilityState: string) {
  page.visibilityState = visibilityState;
  page.dispatchEvent(new Event("visibilitychange"));
}

test("the first stream refetches nothing, a reconnect everything", async () => {
  follow();
  expect(stream().url).toBe("/api/v1/events");
  stream().tell("open");
  expect(refetchAll).not.toHaveBeenCalled();

  stream().tell("error");
  expect(stream().isClosed).toBe(true);
  await vi.advanceTimersByTimeAsync(RETRY_MS);
  expect(sources).toHaveLength(2);
  expect(connection.get().isOffline).toBe(false);
  stream().tell("open");
  expect(refetchAll).toHaveBeenCalledExactlyOnceWith();
  expect(connection.get().opens).toBe(2);
});

test("a first stream that was late refetches what it may have missed", async () => {
  follow();
  stream().tell("error");
  await vi.advanceTimersByTimeAsync(RETRY_MS);
  stream().tell("open");
  expect(refetchAll).toHaveBeenCalledOnce();
});

test.each([
  ["no answer", () => Promise.reject(new TypeError("failed"))],
  ["a proxy's answer", async () => new Response("", { status: 502 })],
])("%s is told until the stream is back", async (_, answer) => {
  follow();
  stream().tell("open");
  me = answer;
  stream().tell("error");
  await vi.advanceTimersByTimeAsync(0);
  expect(connection.get().isOffline).toBe(true);

  await vi.advanceTimersByTimeAsync(RETRY_MS);
  stream().tell("error");
  await vi.advanceTimersByTimeAsync(RETRY_MS);
  expect(connection.get().isOffline).toBe(true);
  stream().tell("open");
  expect(connection.get().isOffline).toBe(false);
});

test("a server that never answers counts as no connection", async () => {
  follow();
  me = () => new Promise(() => {});
  client.setConfig({
    fetch: (request) =>
      new Promise((_, reject) => {
        const { signal } = request as Request;
        signal.addEventListener("abort", () => reject(signal.reason));
      }),
  });
  stream().tell("error");
  await vi.advanceTimersByTimeAsync(10_000);
  expect(connection.get().isOffline).toBe(true);
});

test("a session that ended is told, and is not a lost connection", async () => {
  follow();
  stream().tell("open");
  me = async () => new Response("", { status: 401 });
  stream().tell("error");
  await vi.advanceTimersByTimeAsync(0);
  expect(onUnauthorized).toHaveBeenCalledOnce();
  expect(connection.get().isOffline).toBe(false);
});

test("a tab hidden for a minute has no stream until it is seen", async () => {
  follow();
  stream().tell("open");
  setVisibility("hidden");
  await vi.advanceTimersByTimeAsync(HIDDEN_MS - 1);
  expect(stream().isClosed).toBe(false);
  await vi.advanceTimersByTimeAsync(1);
  expect(stream().isClosed).toBe(true);
  expect(sources).toHaveLength(1);

  setVisibility("visible");
  expect(sources).toHaveLength(2);
  stream().tell("open");
  expect(refetchAll).toHaveBeenCalledOnce();
});

test("a tab hidden for less keeps its stream", async () => {
  follow();
  setVisibility("hidden");
  await vi.advanceTimersByTimeAsync(HIDDEN_MS - 1);
  setVisibility("visible");
  await vi.advanceTimersByTimeAsync(HIDDEN_MS);
  expect(sources).toHaveLength(1);
  expect(stream().isClosed).toBe(false);
});

test("a hidden tab keeps its stream while it uploads", async () => {
  follow();
  uploads.add([new File(["a"], "a.jpg")]);
  setVisibility("hidden");
  await vi.advanceTimersByTimeAsync(2 * HIDDEN_MS);
  expect(stream().isClosed).toBe(false);
  endUpload();
  await vi.advanceTimersByTimeAsync(0);
  expect(stream().isClosed).toBe(true);
});

test("a hidden tab with no connection stops retrying", async () => {
  follow();
  stream().tell("error");
  setVisibility("hidden");
  for (let i = 0; i < 30; i += 1) {
    await vi.advanceTimersByTimeAsync(RETRY_MS);
    if (!stream().isClosed) {
      stream().tell("error");
    }
  }
  const { length } = sources;
  await vi.advanceTimersByTimeAsync(HIDDEN_MS);
  expect(sources).toHaveLength(length);
});

test("nothing is left when it ends", async () => {
  follow();
  stream().tell("error");
  stop?.();
  await vi.advanceTimersByTimeAsync(HIDDEN_MS);
  expect(sources).toHaveLength(1);
  setVisibility("hidden");
  setVisibility("visible");
  uploads.add([new File(["a"], "a.jpg")]);
  expect(sources).toHaveLength(1);
});

test("every asset event refetches what it names", async () => {
  follow();
  stream().tell("open");
  for (const type of ["asset.created", "asset.updated", "asset.removed"]) {
    // The refetches of the previous event end first.
    await vi.advanceTimersByTimeAsync(0);
    refetchAll.mockClear();
    const asset = { id: "0193", capture_month: "2025-12" };
    stream().tell(type, { assets: [{ ...asset, trashed_month: "2026-01" }] });
    const keys = refetchAll.mock.calls.map(([filters]) => filters?.queryKey);
    expect(keys).toContainEqual(monthsOptions("trash").queryKey);
    expect(keys).toContainEqual(monthOptions("2026-01", "trash").queryKey);
  }
});

test("an album event refetches the album list, and so does an asset event", async () => {
  follow();
  stream().tell("open");
  const albums = listAlbumsQueryKey();
  for (const [type, data] of [
    ["album.changed", { albums: [{ id: "0193" }] }],
    ["asset.updated", { assets: [{ id: "0194", capture_month: "2025-12" }] }],
  ] as const) {
    await vi.advanceTimersByTimeAsync(0);
    refetchAll.mockClear();
    stream().tell(type, data);
    const keys = refetchAll.mock.calls.map(([filters]) => filters?.queryKey);
    expect(keys, type).toContainEqual(albums);
  }
});
