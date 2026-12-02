import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "@/errors/api-error";
import { createUploads } from "./uploads";

interface Sent {
  name: string;
  progress: (progress: number) => void;
  resolve: () => void;
  reject: (error: unknown) => void;
  abort: () => void;
}

const onUnauthorized = vi.fn();
let sent: Sent[];
let page: EventTarget & { isSecureContext: boolean };

beforeEach(() => {
  sent = [];
  onUnauthorized.mockReset();
  page = Object.assign(new EventTarget(), { isSecureContext: true });
  vi.stubGlobal("window", page);
});

afterEach(() => vi.unstubAllGlobals());

function create() {
  return createUploads(onUnauthorized, (file, progress) => {
    const abort = vi.fn();
    const done = new Promise<void>((resolve, reject) => {
      sent.push({ name: file.name, progress, resolve, reject, abort });
    });
    return { done, abort };
  });
}

function files(count: number): File[] {
  return Array.from({ length: count }, (_, i) => new File(["a"], `${i}.jpg`));
}

async function settle() {
  await new Promise((resolve) => setTimeout(resolve));
}

/** Whether leaving the page is asked about. */
function asksBeforeLeaving(): boolean {
  const event = new Event("beforeunload", { cancelable: true });
  page.dispatchEvent(event);
  return event.defaultPrevented;
}

test.each([
  [true, 4],
  [false, 2],
])("with a secure context %s, %d files go at once", async (secure, limit) => {
  page.isSecureContext = secure;
  const uploads = create();
  uploads.add(files(6));
  expect(sent).toHaveLength(limit);
  expect(uploads.store.get()).toMatchObject({ queued: 6 - limit });
  sent[0]?.resolve();
  await settle();
  expect(sent.map(({ name }) => name)).toContain(`${limit}.jpg`);
  expect(uploads.store.get()).toMatchObject({ uploaded: 1 });
  expect(uploads.store.get().sending).toHaveLength(limit);
});

test("the progress of each file is known", () => {
  const uploads = create();
  uploads.add(files(2));
  sent[1]?.progress(0.5);
  expect(uploads.store.get().sending.map(({ progress }) => progress)).toEqual([
    0, 0.5,
  ]);
});

test("a failed file does not stop the others, and can be retried", async () => {
  const uploads = create();
  uploads.add(files(5));
  const error = new ApiError(500, []);
  sent[0]?.reject(error);
  await settle();
  expect(sent).toHaveLength(5);
  const [failed] = uploads.store.get().failed;
  expect(failed).toMatchObject({ error });
  for (const { resolve } of sent) {
    resolve();
  }
  await settle();
  expect(uploads.store.get()).toMatchObject({ uploaded: 4, isBusy: false });

  uploads.retry([failed?.id ?? 0]);
  expect(uploads.store.get()).toMatchObject({ failed: [], isBusy: true });
  expect(sent.at(-1)?.name).toBe("0.jpg");
  sent.at(-1)?.resolve();
  await settle();
  expect(uploads.store.get()).toMatchObject({ uploaded: 5, failed: [] });
});

test("what ended can be forgotten", async () => {
  const uploads = create();
  uploads.add(files(2));
  sent[0]?.resolve();
  sent[1]?.reject(new ApiError(null, []));
  await settle();
  uploads.clear();
  expect(uploads.store.get()).toMatchObject({ uploaded: 0, failed: [] });
});

test("leaving the page is asked about only during an upload", async () => {
  const uploads = create();
  expect(asksBeforeLeaving()).toBe(false);
  uploads.add(files(1));
  expect(asksBeforeLeaving()).toBe(true);
  sent[0]?.resolve();
  await settle();
  expect(asksBeforeLeaving()).toBe(false);
});

test("the end of the session aborts everything, and nothing starts", async () => {
  const uploads = create();
  uploads.add(files(6));
  uploads.stop();
  for (const { abort, reject } of sent) {
    expect(abort).toHaveBeenCalledOnce();
    reject(new ApiError(null, []));
  }
  await settle();
  uploads.add(files(2));
  expect(sent).toHaveLength(4);
  expect(asksBeforeLeaving()).toBe(false);
  expect(uploads.store.get()).toEqual({
    queued: 0,
    sending: [],
    failed: [],
    uploaded: 0,
    isBusy: false,
  });
});

test("a refused session is told before another file goes", async () => {
  const uploads = create();
  onUnauthorized.mockImplementation(() => uploads.stop());
  uploads.add(files(6));
  sent[0]?.reject(new ApiError(401, []));
  await settle();
  expect(onUnauthorized).toHaveBeenCalledOnce();
  expect(sent).toHaveLength(4);
});
