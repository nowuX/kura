import type { Page, Route } from "@playwright/test";
import type { Asset } from "../src/api/types.gen";
import { expect, photos, signIn } from "./instance";

const THUMBHASH = "3OcRJYB4d3h/iIeHeEh3eIhw+j3A";
const PIXEL = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
  "base64",
);
const SHAPES = [
  [4000, 3000],
  [3000, 4000],
  [1920, 1080],
  [1000, 1000],
];

export interface Library {
  /** Newest first. */
  months: { month: string; count: number }[];
  pageSize?: number;
  /** What a month has, newest first. */
  list?: (month: string) => Asset[];
  /** Takes the request of a page instead of the library, when it wants it. */
  answer?: (route: Route, month: string) => Promise<boolean>;
}

/** Answers the timeline of a made-up library, and lists the pages asked for. */
export async function mockLibrary(
  page: Page,
  library: Library,
): Promise<string[]> {
  const { months, pageSize = 1000, answer } = library;
  const list = library.list ?? ((month) => generate(months, month));
  const asked: string[] = [];
  await page.route("**/api/v1/assets/*/thumb?*", (route) =>
    route.fulfill({ contentType: "image/png", body: PIXEL }),
  );
  await page.route("**/api/v1/timeline/buckets", (route) =>
    route.fulfill({ json: { items: months } }),
  );
  await page.route("**/api/v1/timeline/buckets/*", async (route) => {
    const url = new URL(route.request().url());
    const month = url.pathname.split("/").at(-1) ?? "";
    const from = Number(url.searchParams.get("cursor") ?? 0);
    asked.push(from === 0 ? month : `${month}+${from}`);
    if (await answer?.(route, month)) {
      return;
    }
    const all = list(month);
    const items = all.slice(from, from + pageSize);
    const end = from + items.length;
    await route.fulfill({
      json: { items, next_cursor: end < all.length ? String(end) : null },
    });
  });
  await page.route("**/api/v1/assets/*/preview?*", (route) =>
    route.fulfill({ contentType: "image/png", body: PIXEL }),
  );
  await page.route(/\/api\/v1\/assets\/[^/]+$/, async (route) => {
    const id = new URL(route.request().url()).pathname.split("/").at(-1) ?? "";
    const found = list(id.slice(0, 7)).find((item) => item.id === id);
    if (!found) {
      return route.fulfill({ status: 404 });
    }
    const { captured_at } = found;
    const uploaded_at = "2025-12-31T10:00:00.000Z";
    const json = {
      captured_at,
      uploaded_at,
      file_name: "a.jpg",
      type: "photo",
      favorite: false,
      archived: false,
      trashed: false,
    };
    await route.fulfill({ json: { ...json, preview_v: "p1" } });
  });
  return asked;
}

/** The made-up assets of a month of `months`. */
export function generate(months: Library["months"], month: string) {
  const count = months.find((item) => item.month === month)?.count ?? 0;
  return Array.from({ length: count }, (_, i) => asset(month, i, count));
}

export function asset(month: string, index: number, count: number): Asset {
  const day = 28 - Math.floor((index / count) * 28);
  const [width = 1, height = 1] = SHAPES[index % SHAPES.length] ?? [];
  return {
    id: `${month}-${index}`,
    captured_at: `${month}-${String(day).padStart(2, "0")}T10:00:00.000`,
    width,
    height,
    type: "photo",
    state: "ready",
    thumbhash: THUMBHASH,
    v: "k3",
  };
}

/** The last 24 months of 2024 and 2025, newest first. */
export function twoYears(count: number) {
  return ["2025", "2024"].flatMap((year) =>
    Array.from({ length: 12 }, (_, index) => ({
      month: `${year}-${String(12 - index).padStart(2, "0")}`,
      count,
    })),
  );
}

/** Holds what waits for `held` until `release` is called. */
export function gate() {
  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  return { held, release };
}

/** Lets the test send the events, instead of `api`. */
export async function mockEvents(page: Page) {
  await page.addInitScript({
    content: `
      window.EventSource = class extends EventTarget {
        constructor() {
          super();
          window.events = this;
          setTimeout(() => this.dispatchEvent(new Event("open")));
        }
        close() {}
      };
    `,
  });
  return (name: string, month: string, id: string) =>
    sendEvent(page, name, { assets: [{ id, capture_month: month }] });
}

/** Sends an event of any kind, once `mockEvents` took the stream's place. */
export function sendEvent(page: Page, name: string, data: unknown) {
  const init = JSON.stringify({ data: JSON.stringify(data) });
  return page.evaluate(
    `events.dispatchEvent(new MessageEvent(${JSON.stringify(name)}, ${init}))`,
  );
}

export async function openTimeline(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
}

export function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}
