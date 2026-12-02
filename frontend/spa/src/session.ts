import type { QueryClient } from "@tanstack/react-query";
import { meQueryKey } from "@/api/@tanstack/react-query.gen";

/** The sign-ins and sign-outs of this browser, in every tab. */
export interface Session {
  /** A sign-in succeeded: goes on to `next`. */
  start(next: string): void;
  /** The user signed out. */
  finish(): void;
  /** `api` no longer accepts the session. */
  lost(): void;
}

/**
 * Every change of session loads the page again, so nothing of the previous
 * user is left in memory: queries, requests in flight, event streams, uploads.
 * `unmount` clears the screen first, so a page the browser keeps for "back"
 * has nothing to show.
 */
export function createSession(
  queryClient: QueryClient,
  unmount: () => void,
): Session {
  const otherTabs = new BroadcastChannel("kura.session");
  let isLeaving = false;
  /** Empties the page and then leaves it, whatever else happens meanwhile. */
  const leave = (navigate: () => void) => {
    if (!isLeaving) {
      isLeaving = true;
      unmount();
      queryClient.clear();
      navigate();
    }
  };
  const reload = () => leave(() => location.reload());
  const change = (address: string) =>
    leave(() => {
      otherTabs.postMessage(null);
      location.replace(address);
    });

  otherTabs.addEventListener("message", reload);
  window.addEventListener("pageshow", (event) => {
    if (event.persisted) {
      // It may be a page left by `leave`, already empty.
      isLeaving = false;
      reload();
    }
  });

  return {
    start: change,
    finish: () => change("/login"),
    lost() {
      // Only a page that had a session can lose it.
      if (queryClient.getQueryData(meQueryKey()) !== undefined) {
        const { pathname, search, hash } = location;
        change(loginAddress(pathname + search + hash));
      }
    },
  };
}

/** The login page that brings the user back to `next`. */
export function loginAddress(next: string): string {
  return `/login?next=${encodeURIComponent(next)}`;
}

/**
 * The address a `?next=` leads to, or the home when it is of another site.
 * Resolved as the browser would, which reads `/\evil.com` as `//evil.com`.
 */
export function nextAddress(next: string | undefined, origin: string): string {
  const home = `${origin}/`;
  try {
    const address = new URL(next ?? home, origin);
    // The origin of a `blob:` address is that of the page that made it.
    const isPage = address.protocol !== "blob:" && address.origin === origin;
    const { pathname, search, hash } = address;
    return isPage ? origin + pathname + search + hash : home;
  } catch {
    // Not an address.
    return home;
  }
}
