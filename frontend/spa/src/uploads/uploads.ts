import { bulk, server } from "@/api/sdk.gen";
import { ApiError, isUnauthorized } from "@/errors/api-error";
import { BULK_LIMIT } from "@/grid/bulk";
import { createStore, type Store } from "@/lib/store";
import { type SendFile, sendFile } from "./send";

/** A file being sent. */
export interface Upload {
  id: number;
  file: File;
  /** From 0 to 1. */
  progress: number;
}

/** A file waiting for its turn. */
export interface QueuedUpload {
  id: number;
  file: File;
  /** The album it goes into, fixed when it was queued. */
  album?: string;
}

export interface FailedUpload {
  id: number;
  file: File;
  album?: string;
  error: unknown;
}

/** A file whose content is in the trash, which can be restored. */
export interface TrashedUpload {
  id: number;
  file: File;
  /** Where it goes once restored (design/frontend-grid.md). */
  album?: string;
  /** The asset in the trash. */
  assetId: string;
  isRestoring: boolean;
  /** Why the last restore failed. */
  error?: unknown;
}

/** Files that were not uploaded and never will be, by why. */
export interface Skipped {
  unsupported: number;
  tooLarge: number;
  tooManyPixels: number;
}

export interface UploadsState {
  queued: number;
  /** The queued files, in the order they go. */
  waiting: readonly QueuedUpload[];
  sending: readonly Upload[];
  failed: readonly FailedUpload[];
  inTrash: readonly TrashedUpload[];
  uploaded: number;
  /** Already in the library. */
  present: number;
  /** Already in the library, and added to the album they were queued for. */
  presentAdded: number;
  /** Uploaded, or already present, but the album refused them. */
  notAdded: number;
  skipped: Skipped;
  /** The server's storage filled up, and the rest of the queue stopped. */
  isStorageFull: boolean;
  /** Something is queued, being sent or being added to its album. */
  isBusy: boolean;
  /** Bytes sent per second lately, once it is known. */
  speed: number | undefined;
}

export interface Uploads {
  store: Store<UploadsState>;
  /** Queues files, which also go into `album` when given. */
  add(files: readonly File[], album?: string): void;
  retry(ids: readonly number[]): void;
  /** Takes out of the trash the asset a file found there. */
  restore(id: number): void;
  /** Takes files out of the queue, or stops sending them: none is uploaded. */
  cancel(ids: readonly number[]): void;
  /** Forgets what has ended. */
  clear(): void;
  /** Aborts everything, for good: the session ended. */
  stop(): void;
}

/** An asset that goes into the album its file was queued for. */
interface ToAdd {
  album: string;
  assetId: string;
  /** Found already in the library, not uploaded. */
  isPresent: boolean;
}

/** What the server accepts (`GET /api/v1/server`). */
export interface UploadLimits {
  max_upload_size: number;
  uploads_per_user: number;
}

export type ReadLimits = () => Promise<UploadLimits>;

// Without a secure context the browser has six connections per host for
// everything (design/frontend-grid.md).
const SECURE_CONCURRENCY = 4;
const INSECURE_CONCURRENCY = 2;
/** The wait after a `429 asset.too_many_uploads`, doubling up to the last. */
const FIRST_RETRY_MS = 1000;
const LAST_RETRY_MS = 30_000;
/** The speed is that of this last span, measured at least this often. */
const SPEED_SPAN_MS = 3000;
const SPEED_TICK_MS = 1000;

const readServer: ReadLimits = async () =>
  (await server({ throwOnError: true })).data;

const noneSkipped = (): Skipped => ({
  unsupported: 0,
  tooLarge: 0,
  tooManyPixels: 0,
});

/**
 * `onUnauthorized` hears when `api` refuses the session. The limits are read
 * before each batch, when nothing else is uploading.
 */
export function createUploads(
  onUnauthorized: () => void,
  send: SendFile = sendFile,
  readLimits: ReadLimits = readServer,
): Uploads {
  const ownConcurrency = window.isSecureContext
    ? SECURE_CONCURRENCY
    : INSECURE_CONCURRENCY;
  let nextId = 0;
  let queue: QueuedUpload[] = [];
  let isStopped = false;
  const sending = new Map<number, Upload>();
  const failed = new Map<number, FailedUpload>();
  const inTrash = new Map<number, TrashedUpload>();
  const aborts = new Map<number, () => void>();
  let uploaded = 0;
  let present = 0;
  let presentAdded = 0;
  let notAdded = 0;
  /** Assets waiting to go into their album, in the order they came. */
  let toAdd: ToAdd[] = [];
  /** An `album_add` is on its way: one at a time. */
  let isAdding = false;
  let skipped = noneSkipped();
  let isStorageFull = false;
  /** Known for the batch in progress; read again for the next one. */
  let limits: UploadLimits | undefined;
  let isReadingLimits = false;
  let retryMs = FIRST_RETRY_MS;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  /** Of the files no longer being sent, in this batch. */
  let sentBefore = 0;
  let samples: { at: number; bytes: number }[] = [];
  let ticker: ReturnType<typeof setInterval> | undefined;

  const sentBytes = () => {
    let bytes = sentBefore;
    for (const { file, progress } of sending.values()) {
      bytes += file.size * progress;
    }
    return bytes;
  };

  /** Bytes per second over the last span, from the samples taken so far. */
  const measure = (): number | undefined => {
    const now = Date.now();
    samples.push({ at: now, bytes: sentBytes() });
    // The oldest kept is the last one at or before the span's start.
    while ((samples[1]?.at ?? now) <= now - SPEED_SPAN_MS) {
      samples.shift();
    }
    const first = samples[0];
    const span = first ? now - first.at : 0;
    if (!first || span < SPEED_TICK_MS) {
      return undefined;
    }
    return ((sentBytes() - first.bytes) * 1000) / span;
  };

  // A restore too: what it restores then goes into its album.
  const busy = () =>
    queue.length > 0 ||
    sending.size > 0 ||
    toAdd.length > 0 ||
    isAdding ||
    [...inTrash.values()].some(({ isRestoring }) => isRestoring);

  const read = (speed?: number): UploadsState => ({
    queued: queue.length,
    waiting: [...queue],
    sending: [...sending.values()],
    failed: [...failed.values()],
    inTrash: [...inTrash.values()],
    uploaded,
    present,
    presentAdded,
    notAdded,
    skipped,
    isStorageFull,
    isBusy: busy(),
    speed,
  });
  const store = createStore(read());

  const publish = () => {
    const wasBusy = store.get().isBusy;
    const isBusy = busy();
    if (isBusy && !wasBusy) {
      window.addEventListener("beforeunload", askBeforeLeaving);
      // A stalled upload slows down too.
      ticker = setInterval(publish, SPEED_TICK_MS);
    } else if (!isBusy && wasBusy) {
      window.removeEventListener("beforeunload", askBeforeLeaving);
    }
    if (!isBusy) {
      // The next batch starts afresh.
      limits = undefined;
      clearRetry();
      retryMs = FIRST_RETRY_MS;
      clearInterval(ticker);
      ticker = undefined;
      sentBefore = 0;
      samples = [];
    }
    store.set(read(isBusy ? measure() : undefined));
  };

  /** Ends the sending of a file, keeping what it sent in the speed. */
  const takeOut = (id: number) => {
    const upload = sending.get(id);
    if (upload) {
      sentBefore += upload.file.size * upload.progress;
    }
    sending.delete(id);
    aborts.delete(id);
  };

  const start = ({ id, file, album }: QueuedUpload) => {
    sending.set(id, { id, file, progress: 0 });
    const { done, abort } = send(file, (progress) => {
      if (sending.has(id)) {
        sending.set(id, { id, file, progress });
        publish();
      }
    });
    aborts.set(id, abort);
    done.then(
      (assetId) =>
        finish(id, () => {
          uploaded += 1;
          retryMs = FIRST_RETRY_MS;
          if (album !== undefined) {
            if (assetId === undefined) {
              notAdded += 1;
            } else {
              toAdd.push({ album, assetId, isPresent: false });
            }
          }
        }),
      (error: unknown) => {
        if (isUnauthorized(error)) {
          onUnauthorized();
        }
        finish(id, () => refused({ id, file, album }, error));
      },
    );
  };

  /** A file found already in the library, which also goes into its album. */
  const found = (album: string | undefined, assetId: string | undefined) => {
    if (album === undefined || assetId === undefined) {
      present += 1;
    } else {
      presentAdded += 1;
      toAdd.push({ album, assetId, isPresent: true });
    }
  };

  /**
   * Sends the assets waiting for an album in one request, up to the bulk
   * limit, those that come meanwhile waiting for the next; the ones refused
   * are counted as not added, their duplicates as merely present.
   */
  const addWaiting = () => {
    const first = toAdd[0];
    if (isAdding || isStopped || !first) {
      return;
    }
    const batch = toAdd
      .filter(({ album }) => album === first.album)
      .slice(0, BULK_LIMIT);
    const taken = new Set(batch);
    toAdd = toAdd.filter((each) => !taken.has(each));
    isAdding = true;
    bulk({
      body: {
        action: "album_add",
        ids: batch.map(({ assetId }) => assetId),
        album: first.album,
      },
      throwOnError: true,
    })
      // A refused session is told by the client.
      .catch(() => {
        const presents = batch.filter(({ isPresent }) => isPresent).length;
        presentAdded -= presents;
        present += presents;
        notAdded += batch.length;
      })
      .then(() => {
        isAdding = false;
        if (!isStopped) {
          addWaiting();
          publish();
        }
      });
  };

  /** Records what `api` answered instead of taking the file. */
  const refused = (upload: QueuedUpload, error: unknown) => {
    switch (error instanceof ApiError ? error.entries[0]?.code : undefined) {
      case "asset.duplicate":
        found(
          upload.album,
          (error instanceof ApiError && error.entries[0]?.asset_id) ||
            undefined,
        );
        break;
      case "asset.duplicate_in_trash": {
        const assetId = (error as ApiError).entries[0]?.asset_id;
        if (assetId) {
          inTrash.set(upload.id, { ...upload, assetId, isRestoring: false });
        } else {
          failed.set(upload.id, { ...upload, error });
        }
        break;
      }
      case "asset.unsupported_format":
        skipped = { ...skipped, unsupported: skipped.unsupported + 1 };
        break;
      case "asset.too_large":
        skipped = { ...skipped, tooLarge: skipped.tooLarge + 1 };
        break;
      case "asset.too_many_pixels":
        skipped = { ...skipped, tooManyPixels: skipped.tooManyPixels + 1 };
        break;
      case "asset.too_many_uploads":
        // Another device, or large files adding up: it goes again later.
        queue.unshift(upload);
        waitBeforeMore();
        break;
      case "server.storage_full":
        // Every other file would get the same answer.
        isStorageFull = true;
        clearRetry();
        for (const waiting of [upload, ...queue]) {
          failed.set(waiting.id, { ...waiting, error });
        }
        queue = [];
        break;
      default:
        failed.set(upload.id, { ...upload, error });
    }
  };

  /** Refusals of the same wave share one wait. */
  const waitBeforeMore = () => {
    if (retryTimer !== undefined) {
      return;
    }
    retryTimer = setTimeout(() => {
      retryTimer = undefined;
      pump();
    }, retryMs);
    retryMs = Math.min(retryMs * 2, LAST_RETRY_MS);
  };

  const clearRetry = () => {
    clearTimeout(retryTimer);
    retryTimer = undefined;
  };

  const finish = (id: number, record: () => void) => {
    // Stopped, or cancelled.
    if (isStopped || !sending.has(id)) {
      return;
    }
    takeOut(id);
    record();
    addWaiting();
    pump();
  };

  /** The files too large for the server leave the queue unsent. */
  const skipTooLarge = ({ max_upload_size }: UploadLimits) => {
    const fitting = queue.filter(({ file }) => file.size <= max_upload_size);
    const tooLarge = queue.length - fitting.length;
    if (tooLarge > 0) {
      skipped = { ...skipped, tooLarge: skipped.tooLarge + tooLarge };
      queue = fitting;
    }
  };

  const readLimitsFirst = () => {
    isReadingLimits = true;
    readLimits().then(
      (read) => {
        isReadingLimits = false;
        if (!isStopped) {
          limits = read;
          pump();
        }
      },
      (error: unknown) => {
        isReadingLimits = false;
        if (isStopped) {
          return;
        }
        // The session is told by the client; the files can be retried.
        for (const waiting of queue) {
          failed.set(waiting.id, { ...waiting, error });
        }
        queue = [];
        publish();
      },
    );
  };

  const pump = () => {
    if (!limits) {
      if (queue.length > 0 && !isReadingLimits) {
        readLimitsFirst();
      }
      publish();
      return;
    }
    skipTooLarge(limits);
    const concurrency = Math.min(ownConcurrency, limits.uploads_per_user);
    const room = concurrency - sending.size;
    if (room > 0 && retryTimer === undefined) {
      for (const waiting of queue.splice(0, room)) {
        start(waiting);
      }
    }
    publish();
  };

  return {
    store,
    add(files, album) {
      if (isStopped || files.length === 0) {
        return;
      }
      isStorageFull = false;
      for (const file of files) {
        nextId += 1;
        queue.push({ id: nextId, file, album });
      }
      pump();
    },
    retry(ids) {
      const again = ids.flatMap((id) => {
        const upload = failed.get(id);
        return upload ? [upload] : [];
      });
      if (isStopped || again.length === 0) {
        return;
      }
      isStorageFull = false;
      for (const { id, file, album } of again) {
        failed.delete(id);
        queue.push({ id, file, album });
      }
      pump();
    },
    restore(id) {
      const trashed = inTrash.get(id);
      if (isStopped || !trashed || trashed.isRestoring) {
        return;
      }
      const { assetId } = trashed;
      // Files with the same content found the same asset: restored together.
      const each = (change: (upload: TrashedUpload) => TrashedUpload) => {
        for (const upload of inTrash.values()) {
          if (upload.assetId === assetId) {
            inTrash.set(upload.id, change(upload));
          }
        }
      };
      each((upload) => ({ ...upload, isRestoring: true, error: undefined }));
      publish();
      bulk({ body: { action: "restore", ids: [assetId] }, throwOnError: true })
        .then(
          () => {
            // None left after signing out.
            for (const upload of [...inTrash.values()]) {
              if (upload.assetId === assetId) {
                inTrash.delete(upload.id);
                found(upload.album, assetId);
              }
            }
            addWaiting();
          },
          // A refused session is told by the client.
          (error: unknown) =>
            each((upload) => ({ ...upload, isRestoring: false, error })),
        )
        .then(() => {
          if (!isStopped) {
            publish();
          }
        });
    },
    cancel(ids) {
      if (isStopped) {
        return;
      }
      const cancelled = new Set(ids);
      queue = queue.filter(({ id }) => !cancelled.has(id));
      for (const id of cancelled) {
        const abort = aborts.get(id);
        if (abort) {
          takeOut(id);
          abort();
        }
      }
      pump();
    },
    clear() {
      failed.clear();
      inTrash.clear();
      uploaded = 0;
      present = 0;
      presentAdded = 0;
      notAdded = 0;
      skipped = noneSkipped();
      isStorageFull = false;
      publish();
    },
    stop() {
      isStopped = true;
      clearRetry();
      queue = [];
      toAdd = [];
      isAdding = false;
      sending.clear();
      failed.clear();
      inTrash.clear();
      for (const abort of aborts.values()) {
        abort();
      }
      aborts.clear();
      publish();
    },
  };
}

function askBeforeLeaving(event: BeforeUnloadEvent) {
  event.preventDefault();
  // What some browsers need to ask.
  event.returnValue = true;
}
