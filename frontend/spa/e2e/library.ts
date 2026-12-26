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

interface Library {
  /** Newest first. */
  months: { month: string; count: number }[];
  pageSize?: number;
  /** Takes the request of a page instead of the library, when it wants it. */
  answer?: (route: Route, month: string) => Promise<boolean>;
}

/** Answers the timeline of a made-up library, and lists the pages asked for. */
export async function mockLibrary(
  page: Page,
  library: Library,
): Promise<string[]> {
  const { months, pageSize = 1000, answer } = library;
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
    const all = generate(months, month);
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
    const found = generate(months, id.slice(0, 7)).find(
      (item) => item.id === id,
    );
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
function generate(months: Library["months"], month: string) {
  const count = months.find((item) => item.month === month)?.count ?? 0;
  return Array.from({ length: count }, (_, i) => asset(month, i, count));
}

function asset(month: string, index: number, count: number): Asset {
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

export async function openTimeline(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
}

export function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}

/** Uploads one file with the button, and waits until the server has it. */
export async function upload(page: Page, path: string) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(path);
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    "Uploaded: 1",
  );
}
