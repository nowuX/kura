import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { meQueryKey } from "@/api/@tanstack/react-query.gen";
import {
  createSession,
  LOGOUT_KEY,
  loginAddress,
  nextAddress,
} from "./session";

const ORIGIN = "https://photos.example.com";

describe("nextAddress", () => {
  test.each([
    [undefined, "/"],
    ["", "/"],
    ["/", "/"],
    ["/photos/0193?a=1#b", "/photos/0193?a=1#b"],
    ["photos", "/photos"],
    [`${ORIGIN}/photos`, "/photos"],
    ["//evil.com", "/"],
    ["/\\evil.com", "/"],
    ["https://evil.com/photos", "/"],
    ["http://photos.example.com/", "/"],
    ["https://photos.example.com:444/", "/"],
    ["https://photos.example.com@evil.com/", "/"],
    ["javascript:alert(1)", "/"],
    ["data:text/html,hi", "/"],
    ["https://", "/"],
    [`blob:${ORIGIN}/0193`, "/"],
    ["https://user:secret@photos.example.com/photos", "/photos"],
    // The same site, however its path looks.
    [`${ORIGIN}//evil.com`, "//evil.com"],
  ])("%s leads to %s", (next, path) => {
    expect(nextAddress(next, ORIGIN)).toBe(ORIGIN + path);
  });
});

test("the login page remembers the whole address", () => {
  const address = loginAddress("/photos/0193?a=1&b=2#c");
  const { pathname, searchParams } = new URL(address, ORIGIN);
  expect(pathname).toBe("/login");
  expect(searchParams.get("next")).toBe("/photos/0193?a=1&b=2#c");
});

describe("a session", () => {
  const page = { replace: vi.fn(), reload: vi.fn() };
  const tab = { addEventListener: vi.fn(), postMessage: vi.fn() };
  const unmount = vi.fn();
  const queryClient = new QueryClient();

  beforeEach(() => {
    vi.clearAllMocks();
    queryClient.setQueryData(meQueryKey(), { name: "ana", is_owner: true });
    vi.stubGlobal("window", new EventTarget());
    vi.stubGlobal("location", {
      ...page,
      pathname: "/photos/0193",
      search: "",
      hash: "",
    });
    vi.stubGlobal(
      "BroadcastChannel",
      class {
        addEventListener = tab.addEventListener;
        postMessage = tab.postMessage;
      },
    );
  });

  afterEach(() => vi.unstubAllGlobals());

  function expectDropped() {
    expect(unmount).toHaveBeenCalledOnce();
    expect(queryClient.getQueryCache().getAll()).toEqual([]);
  }

  test.each([
    ["start", `${ORIGIN}/photos`],
    ["finish", "/login"],
    ["lost", "/login?next=%2Fphotos%2F0193"],
  ] as const)("%s drops everything and tells the other tabs", (change, to) => {
    createSession(queryClient, unmount)[change](`${ORIGIN}/photos`);
    expectDropped();
    expect(tab.postMessage).toHaveBeenCalledOnce();
    expect(page.replace).toHaveBeenCalledExactlyOnceWith(to);
  });

  test("is lost only if there was one", () => {
    queryClient.clear();
    createSession(queryClient, unmount).lost();
    expect(unmount).not.toHaveBeenCalled();
    expect(page.replace).not.toHaveBeenCalled();
  });

  /** Runs `check` while a sign-out waits for its answer. */
  async function whileSigningOut(check: () => void) {
    let answer = () => {};
    const answered = new Promise<void>((resolve) => (answer = resolve));
    const logout = queryClient
      .getMutationCache()
      .build(queryClient, {
        mutationKey: LOGOUT_KEY,
        mutationFn: () => answered,
      })
      .execute(undefined);
    try {
      check();
    } finally {
      answer();
      await logout;
    }
  }

  test("lost while signing out is signing out", async () => {
    const session = createSession(queryClient, unmount);
    await whileSigningOut(() => session.lost());
    expect(page.replace).toHaveBeenCalledExactlyOnceWith("/login");
  });

  test("another tab's change while signing out is signing out", async () => {
    createSession(queryClient, unmount);
    const [, onMessage] = tab.addEventListener.mock.calls[0] ?? [];
    await whileSigningOut(() => onMessage());
    expectDropped();
    expect(page.replace).toHaveBeenCalledExactlyOnceWith("/login");
    expect(page.reload).not.toHaveBeenCalled();
    expect(tab.postMessage).not.toHaveBeenCalled();
  });

  test("changes only once", () => {
    const session = createSession(queryClient, unmount);
    session.lost();
    session.lost();
    session.finish();
    const [, onMessage] = tab.addEventListener.mock.calls[0] ?? [];
    onMessage();
    expectDropped();
    expect(page.replace).toHaveBeenCalledOnce();
    expect(page.reload).not.toHaveBeenCalled();
    expect(tab.postMessage).toHaveBeenCalledOnce();
  });

  test("another tab's change drops everything and loads the page again", () => {
    createSession(queryClient, unmount);
    const [, onMessage] = tab.addEventListener.mock.calls[0] ?? [];
    onMessage();
    expectDropped();
    expect(page.reload).toHaveBeenCalledOnce();
    expect(tab.postMessage).not.toHaveBeenCalled();
  });

  test("a page the browser had kept is loaded again", () => {
    createSession(queryClient, unmount);
    const shown = (persisted: boolean) =>
      Object.assign(new Event("pageshow"), { persisted });
    window.dispatchEvent(shown(false));
    expect(page.reload).not.toHaveBeenCalled();
    window.dispatchEvent(shown(true));
    expectDropped();
    expect(page.reload).toHaveBeenCalledOnce();
  });

  test("a page it already left is loaded again when kept", () => {
    createSession(queryClient, unmount).finish();
    const event = Object.assign(new Event("pageshow"), { persisted: true });
    window.dispatchEvent(event);
    expect(page.reload).toHaveBeenCalledOnce();
  });
});
