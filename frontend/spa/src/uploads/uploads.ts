import { isUnauthorized } from "@/errors/api-error";
import { createStore, type Store } from "@/lib/store";
import { type SendFile, sendFile } from "./send";

/** A file being sent, or that could not be. */
export interface Upload {
  id: number;
  file: File;
  /** From 0 to 1. */
  progress: number;
}

export interface FailedUpload {
  id: number;
  file: File;
  error: unknown;
}

export interface UploadsState {
  queued: number;
  sending: readonly Upload[];
  failed: readonly FailedUpload[];
  uploaded: number;
  /** Something is queued or being sent. */
  isBusy: boolean;
}

export interface Uploads {
  store: Store<UploadsState>;
  add(files: readonly File[]): void;
  retry(ids: readonly number[]): void;
  /** Forgets what has ended. */
  clear(): void;
  /** Aborts everything, for good: the session ended. */
  stop(): void;
}

// Provisional: to be set by measuring. Without a secure context the browser
// has six connections per host for everything (design/frontend-grid.md).
const SECURE_CONCURRENCY = 4;
const INSECURE_CONCURRENCY = 2;

interface Waiting {
  id: number;
  file: File;
}

/** `onUnauthorized` hears when `api` refuses the session. */
export function createUploads(
  onUnauthorized: () => void,
  send: SendFile = sendFile,
): Uploads {
  const concurrency = window.isSecureContext
    ? SECURE_CONCURRENCY
    : INSECURE_CONCURRENCY;
  let nextId = 0;
  let queue: Waiting[] = [];
  let isStopped = false;
  const sending = new Map<number, Upload>();
  const failed = new Map<number, FailedUpload>();
  const aborts = new Map<number, () => void>();
  let uploaded = 0;

  const read = (): UploadsState => ({
    queued: queue.length,
    sending: [...sending.values()],
    failed: [...failed.values()],
    uploaded,
    isBusy: queue.length > 0 || sending.size > 0,
  });
  const store = createStore(read());

  const publish = () => {
    const wasBusy = store.get().isBusy;
    const state = read();
    if (state.isBusy && !wasBusy) {
      window.addEventListener("beforeunload", askBeforeLeaving);
    } else if (!state.isBusy && wasBusy) {
      window.removeEventListener("beforeunload", askBeforeLeaving);
    }
    store.set(state);
  };

  const start = ({ id, file }: Waiting) => {
    sending.set(id, { id, file, progress: 0 });
    const { done, abort } = send(file, (progress) => {
      if (sending.has(id)) {
        sending.set(id, { id, file, progress });
        publish();
      }
    });
    aborts.set(id, abort);
    done.then(
      () => finish(id, () => (uploaded += 1)),
      (error: unknown) => {
        if (isUnauthorized(error)) {
          onUnauthorized();
        }
        finish(id, () => failed.set(id, { id, file, error }));
      },
    );
  };

  const finish = (id: number, record: () => void) => {
    if (isStopped) {
      return;
    }
    sending.delete(id);
    aborts.delete(id);
    record();
    pump();
  };

  const pump = () => {
    const room = concurrency - sending.size;
    if (room > 0) {
      for (const waiting of queue.splice(0, room)) {
        start(waiting);
      }
    }
    publish();
  };

  return {
    store,
    add(files) {
      if (isStopped) {
        return;
      }
      for (const file of files) {
        nextId += 1;
        queue.push({ id: nextId, file });
      }
      pump();
    },
    retry(ids) {
      for (const id of ids) {
        const upload = failed.get(id);
        if (upload && failed.delete(id)) {
          queue.push({ id, file: upload.file });
        }
      }
      pump();
    },
    clear() {
      failed.clear();
      uploaded = 0;
      publish();
    },
    stop() {
      isStopped = true;
      queue = [];
      sending.clear();
      failed.clear();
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
