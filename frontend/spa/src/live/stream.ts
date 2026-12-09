import type { QueryClient } from "@tanstack/react-query";
import { me } from "@/api/sdk.gen";
import { isUnauthorized } from "@/errors/api-error";
import type { Uploads } from "@/uploads/uploads";
import { connection } from "./connection";
import { createRefetch } from "./refetch";

const EVENTS = ["asset.created", "asset.updated", "asset.removed"];
export const RETRY_MS = 3_000;
const CHECK_TIMEOUT_MS = 10_000;
export const HIDDEN_MS = 60_000;

/**
 * Follows the user's events until the returned function is called
 * (design/events.md). A tab hidden for long has no stream, unless it uploads.
 */
export function followEvents(
  queryClient: QueryClient,
  uploads: Uploads,
): () => void {
  const refetch = createRefetch(queryClient);
  let source: EventSource | undefined;
  let check: AbortController | undefined;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let hiddenTimer: ReturnType<typeof setTimeout> | undefined;
  let isHiddenLong = false;
  let isFollowing = false;
  /** Events may have come with no stream to bring them. */
  let mayHaveMissed = connection.get().opens > 0;

  const connect = () => {
    const opening = new EventSource("/api/v1/events");
    source = opening;
    opening.addEventListener("open", () => {
      if (mayHaveMissed) {
        refetch.all();
      }
      mayHaveMissed = true;
      const { opens } = connection.get();
      connection.set({ isOffline: false, opens: opens + 1 });
    });
    for (const event of EVENTS) {
      opening.addEventListener(event, ({ data }) => refetch.assets(data));
    }
    opening.addEventListener("album.changed", ({ data }) =>
      refetch.albums(data),
    );
    opening.addEventListener("error", () => {
      // It retries some failures by itself, and never says which they were.
      opening.close();
      mayHaveMissed = true;
      checkAndRetry();
    });
  };

  const checkAndRetry = async () => {
    const checking = new AbortController();
    check = checking;
    const timeout = setTimeout(
      // Not an abort, which is never an error of `api`.
      () => checking.abort(new DOMException("", "TimeoutError")),
      CHECK_TIMEOUT_MS,
    );
    // A `401` leaves the page, as that of any other request.
    const { error } = await me({ signal: checking.signal });
    clearTimeout(timeout);
    if (check !== checking) {
      return;
    }
    const isOffline = error !== undefined && !isUnauthorized(error);
    connection.set({ ...connection.get(), isOffline });
    retryTimer = setTimeout(connect, RETRY_MS);
  };

  const disconnect = () => {
    mayHaveMissed = true;
    source?.close();
    check?.abort();
    check = undefined;
    clearTimeout(retryTimer);
  };

  const update = () => {
    const mustFollow = !isHiddenLong || uploads.store.get().isBusy;
    if (mustFollow === isFollowing) {
      return;
    }
    isFollowing = mustFollow;
    if (mustFollow) {
      connect();
    } else {
      disconnect();
    }
  };

  const onVisibilityChange = () => {
    clearTimeout(hiddenTimer);
    isHiddenLong = false;
    if (document.visibilityState === "hidden") {
      hiddenTimer = setTimeout(() => {
        isHiddenLong = true;
        update();
      }, HIDDEN_MS);
    }
    update();
  };

  document.addEventListener("visibilitychange", onVisibilityChange);
  const unsubscribe = uploads.store.subscribe(update);
  onVisibilityChange();
  return () => {
    document.removeEventListener("visibilitychange", onVisibilityChange);
    unsubscribe();
    clearTimeout(hiddenTimer);
    disconnect();
  };
}
