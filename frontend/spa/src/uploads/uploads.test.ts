import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { client } from "@/api/client.gen";
import { ApiError } from "@/errors/api-error";
import { createUploads, type UploadLimits } from "./uploads";

interface Sent {
  name: string;
  progress: (progress: number) => void;
  resolve: () => void;
  reject: (error: unknown) => void;
  abort: () => void;
}

const onUnauthorized = vi.fn();
const DEFAULT_LIMITS: UploadLimits = {
  max_upload_size: 1024,
  uploads_per_user: 16,
};
let sent: Sent[];
let page: EventTarget & { isSecureContext: boolean };
let readLimits: ReturnType<typeof vi.fn<() => Promise<UploadLimits>>>;

beforeEach(() => {
  sent = [];
  onUnauthorized.mockReset();
  readLimits = vi.fn(async () => DEFAULT_LIMITS);
  page = Object.assign(new EventTarget(), { isSecureContext: true });
  vi.stubGlobal("window", page);
});

afterEach(() => {
  client.setConfig({ fetch: globalThis.fetch });
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

function create() {
  return createUploads(
    onUnauthorized,
    (file, progress) => {
      const abort = vi.fn();
      const done = new Promise<void>((resolve, reject) => {
        sent.push({ name: file.name, progress, resolve, reject, abort });
      });
      return { done, abort };
    },
    () => readLimits(),
  );
}

function files(count: number, size = 1): File[] {
  return Array.from(
    { length: count },
    (_, i) => new File(["a".repeat(size)], `${i}.jpg`),
  );
}

/** An answer of `api` with its code. */
function refusal(status: number, code: string): ApiError {
  return new ApiError(status, [{ code, message: code }]);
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
  await settle();
  expect(sent).toHaveLength(limit);
  expect(uploads.store.get()).toMatchObject({ queued: 6 - limit });
  sent[0]?.resolve();
  await settle();
  expect(sent.map(({ name }) => name)).toContain(`${limit}.jpg`);
  expect(uploads.store.get()).toMatchObject({ uploaded: 1 });
  expect(uploads.store.get().sending).toHaveLength(limit);
});

test("the server's limits are read before a batch, and again for the next", async () => {
  const uploads = create();
  uploads.add(files(1));
  expect(sent).toHaveLength(0);
  expect(uploads.store.get()).toMatchObject({ queued: 1, isBusy: true });
  await settle();
  expect(sent).toHaveLength(1);
  uploads.add(files(1));
  expect(sent).toHaveLength(2);
  expect(readLimits).toHaveBeenCalledOnce();
  for (const { resolve } of sent) {
    resolve();
  }
  await settle();
  uploads.add(files(1));
  await settle();
  expect(readLimits).toHaveBeenCalledTimes(2);
});

test("fewer go at once when the server allows fewer", async () => {
  readLimits.mockResolvedValue({ ...DEFAULT_LIMITS, uploads_per_user: 3 });
  const uploads = create();
  uploads.add(files(6));
  await settle();
  expect(sent).toHaveLength(3);
});

test("files above max_upload_size are skipped unsent", async () => {
  const uploads = create();
  uploads.add([...files(1, 1024), ...files(2, 1025)]);
  await settle();
  expect(sent).toHaveLength(1);
  expect(uploads.store.get().skipped).toEqual({
    unsupported: 0,
    tooLarge: 2,
    tooManyPixels: 0,
  });
});

test("when the limits cannot be read the files fail, and can be retried", async () => {
  const error = new ApiError(null, []);
  readLimits.mockRejectedValueOnce(error);
  const uploads = create();
  uploads.add(files(2));
  await settle();
  expect(sent).toHaveLength(0);
  const state = uploads.store.get();
  expect(state).toMatchObject({ queued: 0, isBusy: false });
  expect(state.failed.map((failed) => failed.error)).toEqual([error, error]);
  uploads.retry(state.failed.map(({ id }) => id));
  await settle();
  expect(sent).toHaveLength(2);
});

test("what is already there or refused is counted, not failed", async () => {
  const uploads = create();
  uploads.add(files(5));
  await settle();
  const answers = [
    refusal(409, "asset.duplicate"),
    refusal(415, "asset.unsupported_format"),
    refusal(413, "asset.too_large"),
    refusal(413, "asset.too_many_pixels"),
  ];
  for (const [index, answer] of answers.entries()) {
    sent[index]?.reject(answer);
  }
  await settle();
  sent[4]?.resolve();
  await settle();
  expect(uploads.store.get()).toMatchObject({
    uploaded: 1,
    present: 1,
    skipped: { unsupported: 1, tooLarge: 1, tooManyPixels: 1 },
    failed: [],
    isBusy: false,
  });
});

test("too many uploads at once are tried again, waiting longer each time", async () => {
  vi.useFakeTimers();
  readLimits.mockResolvedValue({ ...DEFAULT_LIMITS, uploads_per_user: 1 });
  const uploads = create();
  uploads.add(files(2));
  await vi.advanceTimersByTimeAsync(0);
  for (const wait of [1000, 2000]) {
    sent.at(-1)?.reject(refusal(429, "asset.too_many_uploads"));
    await vi.advanceTimersByTimeAsync(wait - 1);
    expect(sent).toHaveLength(wait / 1000);
    expect(uploads.store.get()).toMatchObject({ queued: 2, failed: [] });
    await vi.advanceTimersByTimeAsync(1);
    expect(sent.at(-1)?.name).toBe("0.jpg");
  }
  sent.at(-1)?.resolve();
  await vi.advanceTimersByTimeAsync(0);
  expect(sent.at(-1)?.name).toBe("1.jpg");
  expect(uploads.store.get()).toMatchObject({ uploaded: 1, queued: 0 });
});

test("a full server stops the rest of the queue, until it is retried", async () => {
  readLimits.mockResolvedValue({ ...DEFAULT_LIMITS, uploads_per_user: 2 });
  const uploads = create();
  uploads.add(files(5));
  await settle();
  const full = refusal(507, "server.storage_full");
  sent[0]?.reject(full);
  await settle();
  expect(sent).toHaveLength(2);
  let state = uploads.store.get();
  expect(state).toMatchObject({ queued: 0, isStorageFull: true });
  expect(state.failed.map(({ file }) => file.name)).toEqual([
    "0.jpg",
    "2.jpg",
    "3.jpg",
    "4.jpg",
  ]);
  expect(state.failed.every(({ error }) => error === full)).toBe(true);
  // The one already sending goes on.
  sent[1]?.resolve();
  await settle();
  expect(uploads.store.get()).toMatchObject({ uploaded: 1, isBusy: false });

  uploads.retry(state.failed.map(({ id }) => id));
  await settle();
  state = uploads.store.get();
  expect(state).toMatchObject({ isStorageFull: false, queued: 2 });
  expect(sent).toHaveLength(4);
});

test("the progress of each file is known", async () => {
  const uploads = create();
  uploads.add(files(2));
  await settle();
  sent[1]?.progress(0.5);
  expect(uploads.store.get().sending.map(({ progress }) => progress)).toEqual([
    0, 0.5,
  ]);
});

test("a failed file does not stop the others, and can be retried", async () => {
  const uploads = create();
  uploads.add(files(5));
  await settle();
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
  await settle();
  expect(sent.at(-1)?.name).toBe("0.jpg");
  sent.at(-1)?.resolve();
  await settle();
  expect(uploads.store.get()).toMatchObject({ uploaded: 5, failed: [] });
});

test("what ended can be forgotten", async () => {
  const uploads = create();
  uploads.add(files(3));
  await settle();
  sent[0]?.resolve();
  sent[1]?.reject(new ApiError(null, []));
  sent[2]?.reject(refusal(409, "asset.duplicate"));
  await settle();
  uploads.clear();
  expect(uploads.store.get()).toMatchObject({
    uploaded: 0,
    present: 0,
    skipped: { unsupported: 0, tooLarge: 0, tooManyPixels: 0 },
    isStorageFull: false,
    failed: [],
  });
});

test("a batch of files all too large ends at once", async () => {
  const uploads = create();
  uploads.add(files(2, 2000));
  expect(asksBeforeLeaving()).toBe(true);
  await settle();
  expect(sent).toHaveLength(0);
  expect(uploads.store.get()).toMatchObject({
    isBusy: false,
    skipped: { tooLarge: 2 },
  });
  expect(asksBeforeLeaving()).toBe(false);
});

test("refusals of the same wave wait once, up to a longest wait, afresh in the next batch", async () => {
  vi.useFakeTimers();
  const uploads = create();
  uploads.add(files(4));
  await vi.advanceTimersByTimeAsync(0);
  for (const { reject } of sent) {
    reject(refusal(429, "asset.too_many_uploads"));
  }
  await vi.advanceTimersByTimeAsync(999);
  expect(sent).toHaveLength(4);
  await vi.advanceTimersByTimeAsync(1);
  expect(sent).toHaveLength(8);
  // Doubling, never past 30 s.
  for (const wait of [2000, 4000, 8000, 16_000, 30_000, 30_000]) {
    const before = sent.length;
    for (const { reject } of sent.slice(-4)) {
      reject(refusal(429, "asset.too_many_uploads"));
    }
    await vi.advanceTimersByTimeAsync(wait - 1);
    expect(sent).toHaveLength(before);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toHaveLength(before + 4);
  }
  for (const { resolve } of sent.slice(-4)) {
    resolve();
  }
  await vi.advanceTimersByTimeAsync(0);
  expect(uploads.store.get()).toMatchObject({ uploaded: 4, isBusy: false });
  uploads.add(files(1));
  await vi.advanceTimersByTimeAsync(0);
  sent.at(-1)?.reject(refusal(429, "asset.too_many_uploads"));
  await vi.advanceTimersByTimeAsync(1000);
  expect(sent.at(-1)?.name).toBe("0.jpg");
});

test("a full server ends the wait of a refusal, so a retry goes at once", async () => {
  vi.useFakeTimers();
  readLimits.mockResolvedValue({ ...DEFAULT_LIMITS, uploads_per_user: 2 });
  const uploads = create();
  uploads.add(files(3));
  await vi.advanceTimersByTimeAsync(0);
  sent[0]?.reject(refusal(429, "asset.too_many_uploads"));
  await vi.advanceTimersByTimeAsync(0);
  sent[1]?.reject(refusal(507, "server.storage_full"));
  await vi.advanceTimersByTimeAsync(0);
  const { failed } = uploads.store.get();
  expect(failed).toHaveLength(3);
  uploads.retry(failed.map(({ id }) => id));
  await vi.advanceTimersByTimeAsync(0);
  expect(sent).toHaveLength(4);
});

test("nothing added or retried leaves a full server told", async () => {
  const uploads = create();
  uploads.add(files(1));
  await settle();
  sent[0]?.reject(refusal(507, "server.storage_full"));
  await settle();
  uploads.add([]);
  uploads.retry([12345]);
  expect(uploads.store.get()).toMatchObject({ isStorageFull: true });
});

test("a stop during the read of the limits or a wait starts nothing", async () => {
  vi.useFakeTimers();
  let answer: (limits: UploadLimits) => void = () => {};
  readLimits.mockReturnValueOnce(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  const reading = create();
  reading.add(files(1));
  reading.stop();
  answer(DEFAULT_LIMITS);
  await vi.advanceTimersByTimeAsync(0);
  expect(sent).toHaveLength(0);

  const waiting = create();
  waiting.add(files(1));
  await vi.advanceTimersByTimeAsync(0);
  sent[0]?.reject(refusal(429, "asset.too_many_uploads"));
  await vi.advanceTimersByTimeAsync(0);
  waiting.stop();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(sent).toHaveLength(1);
  expect(waiting.store.get().isBusy).toBe(false);
});

test("leaving the page is asked about only during an upload", async () => {
  const uploads = create();
  expect(asksBeforeLeaving()).toBe(false);
  uploads.add(files(1));
  expect(asksBeforeLeaving()).toBe(true);
  await settle();
  sent[0]?.resolve();
  await settle();
  expect(asksBeforeLeaving()).toBe(false);
});

test("the end of the session aborts everything, and nothing starts", async () => {
  const uploads = create();
  uploads.add(files(6));
  await settle();
  uploads.stop();
  for (const { abort, reject } of sent) {
    expect(abort).toHaveBeenCalledOnce();
    reject(new ApiError(null, []));
  }
  await settle();
  uploads.add(files(2));
  await settle();
  expect(sent).toHaveLength(4);
  expect(asksBeforeLeaving()).toBe(false);
  expect(uploads.store.get()).toEqual({
    queued: 0,
    waiting: [],
    sending: [],
    failed: [],
    inTrash: [],
    uploaded: 0,
    present: 0,
    skipped: { unsupported: 0, tooLarge: 0, tooManyPixels: 0 },
    isStorageFull: false,
    isBusy: false,
    speed: undefined,
  });
});

test("a refused session is told before another file goes", async () => {
  const uploads = create();
  onUnauthorized.mockImplementation(() => uploads.stop());
  uploads.add(files(6));
  await settle();
  sent[0]?.reject(new ApiError(401, []));
  await settle();
  expect(onUnauthorized).toHaveBeenCalledOnce();
  expect(sent).toHaveLength(4);
});

test("a queued file can be taken out, and goes nowhere", async () => {
  const uploads = create();
  uploads.add(files(6));
  await settle();
  const [fifth, sixth] = uploads.store.get().waiting;
  expect([fifth?.file.name, sixth?.file.name]).toEqual(["4.jpg", "5.jpg"]);
  uploads.cancel([fifth?.id ?? 0]);
  expect(uploads.store.get()).toMatchObject({ queued: 1 });
  expect(uploads.store.get().waiting.map(({ file }) => file.name)).toEqual([
    "5.jpg",
  ]);
  for (const { resolve } of sent) {
    resolve();
  }
  await settle();
  sent[4]?.resolve();
  await settle();
  expect(sent.map(({ name }) => name)).toEqual([
    "0.jpg",
    "1.jpg",
    "2.jpg",
    "3.jpg",
    "5.jpg",
  ]);
  expect(uploads.store.get()).toMatchObject({ uploaded: 5, failed: [] });
});

test("a file being sent can be stopped, and is not counted as failed", async () => {
  const uploads = create();
  uploads.add(files(5));
  await settle();
  const [first] = uploads.store.get().sending;
  uploads.cancel([first?.id ?? 0]);
  expect(sent[0]?.abort).toHaveBeenCalledOnce();
  // Its place goes to the next one.
  expect(sent).toHaveLength(5);
  sent[0]?.reject(new ApiError(null, []));
  for (const { resolve } of sent.slice(1)) {
    resolve();
  }
  await settle();
  expect(uploads.store.get()).toMatchObject({
    uploaded: 4,
    failed: [],
    isBusy: false,
  });
});

test("the speed is that of the last seconds, and falls when the sending stops", async () => {
  vi.useFakeTimers();
  const uploads = create();
  uploads.add(files(2, 1000));
  await vi.advanceTimersByTimeAsync(0);
  expect(uploads.store.get().speed).toBeUndefined();
  await vi.advanceTimersByTimeAsync(1000);
  sent[0]?.progress(0.5);
  sent[1]?.progress(0.5);
  expect(uploads.store.get().speed).toBe(1000);
  await vi.advanceTimersByTimeAsync(1000);
  sent[0]?.resolve();
  await vi.advanceTimersByTimeAsync(0);
  // What the finished one sent counts.
  expect(uploads.store.get().speed).toBe(500);
  await vi.advanceTimersByTimeAsync(4000);
  expect(uploads.store.get().speed).toBe(0);
  sent[1]?.resolve();
  await vi.advanceTimersByTimeAsync(0);
  expect(uploads.store.get()).toMatchObject({
    speed: undefined,
    isBusy: false,
  });
});

test("a file found in the trash can be restored, and then is already present", async () => {
  const restored: unknown[] = [];
  let status = 500;
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: async (request) => {
      restored.push(await (request as Request).json());
      return new Response(null, { status });
    },
  });
  const uploads = create();
  uploads.add(files(2));
  await settle();
  sent[0]?.reject(
    new ApiError(409, [
      { code: "asset.duplicate_in_trash", message: "", asset_id: "a1" },
    ]),
  );
  // Without the asset there is nothing to restore.
  sent[1]?.reject(refusal(409, "asset.duplicate_in_trash"));
  await settle();
  const [trashed] = uploads.store.get().inTrash;
  expect(trashed).toMatchObject({ assetId: "a1", isRestoring: false });
  expect(uploads.store.get().failed).toHaveLength(1);

  uploads.restore(trashed?.id ?? 0);
  expect(uploads.store.get().inTrash[0]?.isRestoring).toBe(true);
  await settle();
  expect(restored).toEqual([{ action: "restore", ids: ["a1"] }]);
  expect(uploads.store.get().inTrash[0]?.error).toBeDefined();
  expect(uploads.store.get().present).toBe(0);

  status = 204;
  uploads.restore(trashed?.id ?? 0);
  await settle();
  expect(uploads.store.get()).toMatchObject({ inTrash: [], present: 1 });
});

test("files of the same content in the trash are restored together", async () => {
  const restored: unknown[] = [];
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: async (request) => {
      restored.push(await (request as Request).json());
      return new Response(null, { status: 204 });
    },
  });
  const uploads = create();
  uploads.add(files(2));
  await settle();
  for (const each of sent) {
    each.reject(
      new ApiError(409, [
        { code: "asset.duplicate_in_trash", message: "", asset_id: "a1" },
      ]),
    );
  }
  await settle();
  expect(uploads.store.get().inTrash).toHaveLength(2);
  uploads.restore(uploads.store.get().inTrash[1]?.id ?? 0);
  expect(uploads.store.get().inTrash.every((each) => each.isRestoring)).toBe(
    true,
  );
  await settle();
  expect(restored).toHaveLength(1);
  expect(uploads.store.get()).toMatchObject({ inTrash: [], present: 2 });
});
