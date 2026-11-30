import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page, Route } from "@playwright/test";
import { devices } from "@playwright/test";
import { expect, photos, signIn, test } from "./instance";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);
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
async function mockLibrary(page: Page, library: Library): Promise<string[]> {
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
    const count = months.find((item) => item.month === month)?.count ?? 0;
    const items = [];
    for (let i = from; i < Math.min(count, from + pageSize); i += 1) {
      items.push(asset(month, i, count));
    }
    const end = from + items.length;
    await route.fulfill({
      json: { items, next_cursor: end < count ? String(end) : null },
    });
  });
  return asked;
}

function asset(month: string, index: number, count: number) {
  const day = 28 - Math.floor((index / count) * 28);
  const [width, height] = SHAPES[index % SHAPES.length] ?? [1, 1];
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
function twoYears(count: number) {
  return ["2025", "2024"].flatMap((year) =>
    Array.from({ length: 12 }, (_, index) => ({
      month: `${year}-${String(12 - index).padStart(2, "0")}`,
      count,
    })),
  );
}

async function openTimeline(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
}

function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}

/** The thumbnails in the window: their `src` and their place in it. */
function visible(page: Page): Promise<{ src: string; y: number }[]> {
  return page.evaluate(`
    [...document.querySelectorAll('main img[src*="/thumb?"]')]
      .map((img) => ({ src: img.src, y: img.getBoundingClientRect().y }))
      .filter(({ y }) => y > 60 && y < innerHeight - 60)
  `);
}

async function scrollTo(page: Page, part: number) {
  await page.evaluate(
    `scrollTo(0, ${part} * (document.documentElement.scrollHeight - innerHeight))`,
  );
}

/** Months loading make the page taller, so it takes a few goes. */
async function scrollToEnd(page: Page, day: string) {
  await expect(async () => {
    await scrollTo(page, 1);
    await expect(page.getByRole("heading", { name: day })).toBeVisible({
      timeout: 500,
    });
  }).toPass();
}

test("the month list sizes the scroll and months load as they come", async ({
  page,
  kura,
}) => {
  const asked = await mockLibrary(page, { months: twoYears(200) });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Sun, Dec 28, 2025" }),
  ).toBeVisible();
  expect(asked).toEqual(["2025-12", "2025-11"]);

  const height = await page.evaluate("document.documentElement.scrollHeight");
  expect(height).toBeGreaterThan(24 * 4000);
  await scrollToEnd(page, "Mon, Jan 1, 2024");
  expect(asked).toContain("2024-01");
  expect(asked).not.toContain("2025-06");
  expect(await thumbnails(page).count()).toBeLessThan(150);
});

test("a month loads page by page", async ({ page, kura }) => {
  const asked = await mockLibrary(page, {
    months: [{ month: "2025-12", count: 500 }],
    pageSize: 100,
  });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  expect(asked).toEqual(["2025-12"]);
  await scrollToEnd(page, "Mon, Dec 1, 2025");
  expect(asked).toEqual([
    "2025-12",
    "2025-12+100",
    "2025-12+200",
    "2025-12+300",
    "2025-12+400",
  ]);
});

test("rows fill the width and nothing overlaps", async ({ page, kura }) => {
  // Days of many photos, so most rows are full.
  await mockLibrary(page, { months: [{ month: "2025-12", count: 600 }] });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  interface Box {
    x: number;
    y: number;
    right: number;
    bottom: number;
  }
  const {
    grid,
    photos,
    headers,
  }: { grid: Box; photos: Box[]; headers: Box[] } = await page.evaluate(`
      (() => {
        const box = (element) => {
          const { x, y, right, bottom } = element.getBoundingClientRect();
          return { x, y, right, bottom };
        };
        const all = (selector) =>
          [...document.querySelectorAll(selector)].map(box);
        return {
          grid: box(document.querySelector("main section")),
          photos: all('main img[src*="/thumb?"]'),
          headers: all("main section h2"),
        };
      })()
    `);
  expect(photos.length).toBeGreaterThan(10);
  expect(headers.length).toBeGreaterThan(0);
  const boxes = [...photos, ...headers];
  for (const [index, a] of boxes.entries()) {
    for (const b of boxes.slice(index + 1)) {
      const overlap =
        a.x < b.right && b.x < a.right && a.y < b.bottom && b.y < a.bottom;
      expect(overlap).toBe(false);
    }
  }
  // The right edge of each row.
  const edges = new Map(photos.map(({ y, right }) => [Math.round(y), right]));
  const rights = [...edges.values()];
  expect(Math.max(...rights)).toBeLessThanOrEqual(grid.right);
  const full = rights.filter((right) => grid.right - right < 1);
  expect(full.length).toBeGreaterThan(rights.length / 2);
});

for (const [name, pageSize, delay] of [
  ["at once", 1000, 0],
  ["page by page", 40, 60],
] as const) {
  test(`months loading above ${name} do not move what is seen`, async ({
    page,
    kura,
  }) => {
    test.slow();
    const asked = await mockLibrary(page, {
      months: twoYears(150),
      pageSize,
      answer: async () => {
        await new Promise((resolve) => setTimeout(resolve, delay));
        return false;
      },
    });
    await openTimeline(page, kura);
    await expect(thumbnails(page).first()).toBeVisible();
    await scrollTo(page, 0.5);
    await expect
      .poll(async () => (await visible(page)).length, { timeout: 15_000 })
      .toBeGreaterThan(0);
    await page.waitForTimeout(1500);

    const before = asked.length;
    let compared = 0;
    const expectMoved = async (
      seen: { src: string; y: number }[],
      distance: number,
    ) => {
      const now = new Map((await visible(page)).map(({ src, y }) => [src, y]));
      for (const { src, y } of seen) {
        const newY = now.get(src);
        if (newY !== undefined) {
          compared += 1;
          expect(Math.abs(newY - y - distance)).toBeLessThan(3);
        }
      }
    };
    await page.mouse.move(600, 400);
    for (let step = 0; step < 50; step += 1) {
      const seen = await visible(page);
      await page.mouse.wheel(0, -300);
      await page.waitForTimeout(80);
      await expectMoved(seen, 300);
      if (step % 5 === 4) {
        // Nothing moves while months load with the scroll at rest.
        const atRest = await visible(page);
        await page.waitForTimeout(800);
        await expectMoved(atRest, 0);
      }
    }
    expect(compared).toBeGreaterThan(100);
    expect(asked.length).toBeGreaterThan(before);
  });
}

for (const [name, pageSize, held] of [
  ["its first page", 1000, "2024-12"],
  ["its second page", 60, "2024-12+60"],
] as const) {
  test(`a month seen from its end grows upward with ${name}`, async ({
    page,
    kura,
  }) => {
    let release = () => {};
    const released = new Promise<void>((resolve) => {
      release = resolve;
    });
    const asked = await mockLibrary(page, {
      months: twoYears(150),
      pageSize,
      answer: async () => {
        if (asked.at(-1) === held) {
          await released;
        }
        return false;
      },
    });
    await openTimeline(page, kura);
    await expect(thumbnails(page).first()).toBeVisible();
    await scrollTo(page, 13.5 / 24);
    const first = page.locator('main img[src*="/2024-11-0/"]');
    await page.mouse.move(600, 400);
    await expect(async () => {
      await page.mouse.wheel(0, -200);
      await expect(first).toBeInViewport({ timeout: 100 });
      expect((await first.boundingBox())?.y).toBeGreaterThan(350);
    }).toPass({ intervals: [50] });
    // At rest, with what is not loaded of the month above over it.
    await page.waitForTimeout(500);
    expect(asked).toContain(held);
    const before = await first.boundingBox();
    const height = await page.evaluate("document.documentElement.scrollHeight");
    release();
    await expect(
      page.locator('main img[src*="/2024-12-149/"]'),
    ).toBeInViewport();
    const after = await first.boundingBox();
    expect(
      await page.evaluate("document.documentElement.scrollHeight"),
    ).not.toBe(height);
    expect(Math.abs((after?.y ?? 0) - (before?.y ?? 0))).toBeLessThan(3);
  });
}

test("a change of width keeps the place", async ({ page, kura }) => {
  const months = twoYears(150);
  const asked = await mockLibrary(page, { months });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  for (const width of [800, 1280, 500, 1920]) {
    await page.waitForTimeout(500);
    await scrollTo(page, 0.5);
    await expect
      .poll(async () => (await visible(page)).length)
      .toBeGreaterThan(0);
    await page.waitForTimeout(500);
    const month = (await visible(page))[0]?.src.match(/\d{4}-\d{2}/)?.[0];
    const place = months.findIndex((item) => item.month === month);
    const before = asked.length;
    await page.setViewportSize({ width, height: 720 });
    await page.waitForTimeout(500);
    expect((await visible(page)).map(({ src }) => src).join()).toContain(
      `${month}`,
    );
    // Only the neighbors were ever drawn.
    for (const other of asked.slice(before)) {
      const index = months.findIndex((item) => item.month === other);
      expect(Math.abs(index - place)).toBeLessThanOrEqual(3);
    }
  }
});

test("a month that fails says so, and can be retried", async ({
  page,
  kura,
}) => {
  let failing = true;
  await mockLibrary(page, {
    months: [
      { month: "2025-12", count: 4 },
      { month: "2025-11", count: 4 },
    ],
    answer: async (route, month) => {
      const refuse = failing && month === "2025-11";
      if (refuse) {
        await route.fulfill({
          status: 400,
          json: { errors: [{ code: "auth.busy", message: "" }] },
        });
      }
      return refuse;
    },
  });
  await openTimeline(page, kura);
  await expect(page.getByRole("main").getByRole("alert")).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(4);
  failing = false;
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(thumbnails(page)).toHaveCount(8);
});

test("the month list fails in its place, and can be retried", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 3 }] });
  await page.route("**/api/v1/timeline/buckets", (route) =>
    route.fulfill({
      status: 429,
      json: { errors: [{ code: "auth.busy", message: "" }] },
    }),
  );
  await openTimeline(page, kura);
  await expect(page.getByRole("main").getByRole("alert")).toBeVisible();
  await page.unroute("**/api/v1/timeline/buckets");
  await page.route("**/api/v1/timeline/buckets", (route) =>
    route.fulfill({ json: { items: [{ month: "2025-12", count: 3 }] } }),
  );
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(thumbnails(page)).toHaveCount(3);
});

test("an empty library says so", async ({ page, kura }) => {
  await openTimeline(page, kura);
  await expect(page.getByText("No photos yet")).toBeVisible();
});

test("a thumbnail that cannot load shows its ThumbHash", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 3 }] });
  await page.route("**/api/v1/assets/*/thumb?*", (route) => route.abort());
  await openTimeline(page, kura);
  const cells = page.getByRole("main").getByRole("img", { name: /^Photo, / });
  await expect(cells).toHaveCount(3);
  await expect(thumbnails(page)).toHaveCount(0);
  await expect(cells.first().locator("..")).toHaveCSS(
    "background-image",
    /^url\("data:image\/png/,
  );
});

test("the timeline in Spanish", async ({ page, kura }) => {
  await page.addInitScript({
    content: 'localStorage.setItem("kura.language", "es")',
  });
  await mockLibrary(page, { months: [{ month: "2025-12", count: 3 }] });
  await page.goto(`${kura}/login`);
  await page.getByLabel("Usuario").fill("Ana");
  await page.getByLabel("Contraseña").fill("correct horse battery");
  await page.getByRole("button", { name: "Iniciar sesión" }).click();
  await expect(
    page.getByRole("heading", { name: "dom, 28 dic 2025" }),
  ).toBeVisible();
});

test("an uploaded photo shows its thumbnail", async ({ page, kura }) => {
  await openTimeline(page, kura);
  const upload = await page.request.post(`${kura}/api/v1/assets`, {
    params: { filename: "plain.jpg", mtime: "1766224800000", tz: "UTC" },
    headers: { origin: kura, "content-type": "application/octet-stream" },
    data: await readFile(join(FIXTURES, "plain.jpg")),
  });
  expect(upload.status()).toBe(201);
  const buckets = `${kura}/api/v1/timeline/buckets`;
  await expect
    .poll(async () => {
      const { items } = await (await page.request.get(buckets)).json();
      const month = items[0]?.month;
      const detail = await page.request.get(`${buckets}/${month}`);
      return (await detail.json()).items[0]?.state;
    })
    .toBe("ready");
  await page.reload();
  const image = thumbnails(page).first();
  await expect(image).toBeVisible();
  await expect(image).not.toHaveJSProperty("naturalWidth", 0);
});

test.describe("on a phone", () => {
  const { viewport, userAgent, deviceScaleFactor, isMobile, hasTouch } =
    devices["Pixel 5"];
  test.use({ viewport, userAgent, deviceScaleFactor, isMobile, hasTouch });

  test("it scrolls and never overflows", async ({ page, kura }) => {
    await mockLibrary(page, { months: twoYears(60) });
    await openTimeline(page, kura);
    await expect(thumbnails(page).first()).toBeVisible();
    const overflow: number = await page.evaluate(
      "document.documentElement.scrollWidth - innerWidth",
    );
    expect(overflow).toBeLessThanOrEqual(0);
    await scrollToEnd(page, "Mon, Jan 1, 2024");
    expect(await thumbnails(page).count()).toBeGreaterThan(0);
  });
});
