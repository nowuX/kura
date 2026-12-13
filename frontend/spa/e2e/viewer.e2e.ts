import { join } from "node:path";
import type { Page } from "@playwright/test";
import type { Asset } from "../src/api/types.gen";
import { expect, photos, signIn, test } from "./instance";
import {
  asset,
  gate,
  generate,
  mockEvents,
  mockLibrary,
  openTimeline,
  thumbnails,
  twoYears,
} from "./library";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

/** The preview on screen. */
function preview(page: Page, id: string) {
  return viewer(page).locator(
    `[aria-hidden="false"] img[src="/api/v1/assets/${id}/preview?v=p1"]`,
  );
}

function cell(page: Page, id: string) {
  return page.locator(`main a[href="/photos/${id}"]`);
}

/** Signs in and goes to `path`, as a link would. */
async function openLink(page: Page, url: string, path: string) {
  await page.goto(`${url}${path}`);
  await signIn(page);
}

test("an uploaded photo opens from the grid, and back closes it", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(join(FIXTURES, "plain.jpg"));
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });

  await thumbnails(page).click();
  await expect(page).toHaveURL(/\/photos\/[0-9a-f-]{36}$/);
  const image = viewer(page).locator('img[src*="/preview?v="]');
  await expect(image).toBeVisible();
  await expect(image).not.toHaveJSProperty("naturalWidth", 0);
  await page.goBack();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/`);
  await page.goForward();
  await expect(image).toBeVisible();
});

test("the arrows follow the grid, and closing returns to the same place", async ({
  page,
  kura,
}) => {
  const months = twoYears(3);
  await mockLibrary(page, { months });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  await page.evaluate("scrollTo(0, 400)");
  await cell(page, "2025-11-1").hover();
  await page.waitForTimeout(500);
  const y: number = await page.evaluate("scrollY");
  expect(y).toBeGreaterThan(200);
  await cell(page, "2025-11-1").click();
  await expect(preview(page, "2025-11-1")).toBeVisible();

  for (const id of ["2025-11-2", "2025-10-0", "2025-10-1"]) {
    await page.keyboard.press("ArrowRight");
    await expect(preview(page, id)).toBeVisible();
    await expect(page).toHaveURL(`${kura}/photos/${id}`);
  }
  const previous = viewer(page).getByRole("button", { name: "Previous photo" });
  await viewer(page).hover();
  for (const id of ["2025-10-0", "2025-11-2", "2025-11-1", "2025-11-0"]) {
    await previous.click();
    await expect(preview(page, id)).toBeVisible();
  }
  for (const key of [" ", "PageDown", "End"]) {
    await page.keyboard.press(key);
  }
  await page.keyboard.press("Escape");
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/`);
  expect(await page.evaluate("scrollY")).toBe(y);
  // On the asset that was open, not the one it was opened from.
  await expect(cell(page, "2025-11-0")).toBeFocused();

  // The arrows left no step behind.
  await cell(page, "2025-11-1").click();
  await page.keyboard.press("ArrowRight");
  await expect(preview(page, "2025-11-2")).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(`${kura}/`);
  await expect(viewer(page)).toHaveCount(0);
  expect(await page.evaluate("scrollY")).toBe(y);
});

test("every photo is reached, whatever the size of its month", async ({
  page,
  kura,
}) => {
  test.slow();
  const months = twoYears(3);
  await mockLibrary(page, { months, pageSize: 2 });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const button = (name: string) => viewer(page).getByRole("button", { name });
  await expect(button("Previous photo")).toHaveCount(0);
  const ids = months.flatMap(({ month }) =>
    [0, 1, 2].map((i) => `${month}-${i}`),
  );
  for (const id of ids.slice(1)) {
    await expect(button("Next photo")).toBeEnabled();
    await page.keyboard.press("ArrowRight");
    await expect(page).toHaveURL(`${kura}/photos/${id}`);
  }
  await expect(preview(page, "2024-01-2")).toBeVisible();
  await expect(button("Next photo")).toHaveCount(0);
});

test("a link opens it, with its month loaded up to it", async ({
  page,
  kura,
}) => {
  const months = twoYears(250);
  const asked = await mockLibrary(page, { months, pageSize: 50 });
  await openLink(page, kura, "/photos/2024-06-120?a=1#b");
  await expect(preview(page, "2024-06-120")).toBeVisible();
  await expect(page).toHaveURL(`${kura}/photos/2024-06-120?a=1#b`);
  expect(asked.filter((page) => page.startsWith("2024-06"))).toEqual([
    "2024-06",
    "2024-06+50",
    "2024-06+100",
    "2024-06+150",
  ]);
  expect(asked.some((page) => page.startsWith("2024-07"))).toBe(false);
  await page.keyboard.press("ArrowLeft");
  await expect(preview(page, "2024-06-119")).toBeVisible();
  await viewer(page).getByRole("button", { name: "Close" }).click();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/`);
  await expect(photos(page)).toBeAttached();
});

test("a link to the first of a month reaches the month before", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: twoYears(150), pageSize: 60 });
  await openLink(page, kura, "/photos/2024-06-0");
  await expect(preview(page, "2024-06-0")).toBeVisible();
  const previous = viewer(page).getByRole("button", { name: "Previous photo" });
  await expect(previous).toBeVisible();
  await viewer(page).hover();
  await previous.click();
  await expect(preview(page, "2024-07-149")).toBeVisible();
});

test("a link to what does not exist is not found", async ({ page, kura }) => {
  await openLink(page, kura, "/photos/01980000-0000-7000-8000-000000000000");
  await expect(page.getByText("Nothing here")).toBeVisible();
  await page.goto(`${kura}/photos/nothing`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  await page.getByRole("link", { name: "Go to Photos" }).click();
  await expect(photos(page)).toBeAttached();
});

test("a link that cannot load says why, and can be retried or closed", async ({
  page,
  kura,
}) => {
  let failing = true;
  await mockLibrary(page, {
    months: [{ month: "2025-12", count: 4 }],
    answer: async (route) => {
      if (failing) {
        await route.fulfill({
          status: 400,
          json: { errors: [{ code: "auth.busy", message: "" }] },
        });
      }
      return failing;
    },
  });
  await openLink(page, kura, "/photos/2025-12-2");
  const notice = viewer(page).getByRole("alert");
  await expect(notice).toHaveText("Too many attempts, wait a moment.");
  failing = false;
  await viewer(page).getByRole("button", { name: "Try again" }).click();
  await expect(preview(page, "2025-12-2")).toBeVisible();
  failing = true;
  await page.reload();
  await expect(notice).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(`${kura}/`);
});

test("zoom stops at the size of a large preview", async ({ page, kura }) => {
  const months = [{ month: "2025-12", count: 4 }];
  await mockLibrary(page, { months });
  await openTimeline(page, kura);
  // 4000 by 3000, so its preview is 2048 by 1536.
  await cell(page, "2025-12-0").click();
  const image = preview(page, "2025-12-0");
  await expect(image).toBeVisible();
  const width = async () => (await image.boundingBox())?.width ?? 0;
  expect(await width()).toBeLessThan(1000);
  await page.mouse.move(640, 360);
  await page.keyboard.down("Control");
  for (let i = 0; i < 20; i += 1) {
    await page.mouse.wheel(0, -200);
  }
  await page.keyboard.up("Control");
  await expect.poll(width).toBeGreaterThan(2040);
  expect(await width()).toBeLessThan(2050);
  await viewer(page).getByRole("button", { name: "Zoom" }).click();
  await expect.poll(width).toBeLessThan(1000);
  // The original is never asked for.
  expect(
    await page.evaluate(
      'performance.getEntriesByType("resource").filter(({ name }) => name.includes("/original")).length',
    ),
  ).toBe(0);
});

test("a small preview fills the window, and can be zoomed too", async ({
  page,
  kura,
}) => {
  await page.setViewportSize({ width: 2560, height: 1440 });
  await mockLibrary(page, { months: [{ month: "2025-12", count: 4 }] });
  await openTimeline(page, kura);
  // 1920 by 1080, and 1000 by 1000.
  for (const [id, size] of [
    ["2025-12-2", 2560],
    ["2025-12-3", 1440],
  ] as const) {
    await cell(page, id).click();
    const image = preview(page, id);
    await expect(image).toBeVisible();
    const width = async () =>
      Math.round((await image.boundingBox())?.width ?? 0);
    expect(await width()).toBe(size);
    await viewer(page).getByRole("button", { name: "Zoom" }).click();
    await expect.poll(width).toBe(size * 2);
    await page.goBack();
    await expect(viewer(page)).toHaveCount(0);
  }
});

test("only the back arrow closes it, not a click around the photo", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 4 }] });
  await openTimeline(page, kura);
  // 1000 by 1000, so there is black on both sides.
  await cell(page, "2025-12-3").click();
  await expect(preview(page, "2025-12-3")).toBeVisible();
  await page.mouse.click(200, 600);
  await page.mouse.click(1100, 150);
  await page.waitForTimeout(500);
  await expect(viewer(page)).toBeVisible();
  const back = viewer(page).getByRole("button", { name: "Close" });
  const box = await back.boundingBox();
  expect(box?.x).toBeLessThan(100);
  expect(box?.y).toBeLessThan(100);
  await back.click();
  await expect(viewer(page)).toHaveCount(0);
});

test.describe("by touch", () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 800 } });

  type Point = { x: number; y: number };

  /** Fingers going together from one place to another. */
  async function touch(page: Page, from: Point[], to: Point[]) {
    const client = await page.context().newCDPSession(page);
    const send = (type: string, touchPoints: Point[]) =>
      client.send("Input.dispatchTouchEvent", {
        type: type as "touchStart",
        touchPoints: touchPoints.map((point, id) => ({ ...point, id })),
      });
    await send("touchStart", from);
    for (let step = 1; step <= 10; step += 1) {
      const at = (a: number, b: number) => a + ((b - a) * step) / 10;
      await send(
        "touchMove",
        from.map(({ x, y }, i) => ({
          x: at(x, to[i]?.x ?? x),
          y: at(y, to[i]?.y ?? y),
        })),
      );
      await page.waitForTimeout(16);
    }
    await send("touchEnd", []);
  }

  test("a swipe changes photo, a pinch zooms and a swipe down closes", async ({
    page,
    kura,
  }) => {
    await mockLibrary(page, { months: [{ month: "2025-12", count: 4 }] });
    await openTimeline(page, kura);
    await cell(page, "2025-12-0").tap();
    await expect(preview(page, "2025-12-0")).toBeVisible();
    await touch(page, [{ x: 330, y: 400 }], [{ x: 60, y: 400 }]);
    const image = preview(page, "2025-12-1");
    await expect(image).toBeVisible();
    await expect(page).toHaveURL(`${kura}/photos/2025-12-1`);
    await page.waitForTimeout(500);

    const width = async () => (await image.boundingBox())?.width ?? 0;
    const fit = await width();
    await touch(
      page,
      [
        { x: 180, y: 400 },
        { x: 210, y: 400 },
      ],
      [
        { x: 80, y: 400 },
        { x: 310, y: 400 },
      ],
    );
    await expect.poll(width).toBeGreaterThan(fit * 2);
    await page.waitForTimeout(500);
    await page.goBack();
    await expect(viewer(page)).toHaveCount(0);
    await cell(page, "2025-12-1").tap();
    await expect(image).toBeVisible();
    await touch(page, [{ x: 195, y: 300 }], [{ x: 195, y: 750 }]);
    await expect(viewer(page)).toHaveCount(0);
    await expect(page).toHaveURL(`${kura}/`);
  });
});

test("a photo being processed, or that failed, says so", async ({
  page,
  kura,
}) => {
  const sendEvent = await mockEvents(page);
  const months = [{ month: "2025-12", count: 3 }];
  let isReady = false;
  await mockLibrary(page, {
    months,
    list: (month) =>
      generate(months, month).map((item, index) =>
        index === 2 || isReady
          ? item
          : {
              ...item,
              state: index === 0 ? "processing" : "failed",
              v: undefined,
              thumbhash: undefined,
            },
      ),
  });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const slide = viewer(page).locator('[aria-hidden="false"]');
  await expect(slide.getByText("Processing")).toBeVisible();
  await page.keyboard.press("ArrowRight");
  await expect(slide.getByText("Could not be processed")).toBeVisible();
  await page.keyboard.press("ArrowLeft");
  await expect(slide.getByText("Processing")).toBeVisible();

  isReady = true;
  await sendEvent("asset.updated", "2025-12", "2025-12-0");
  await expect(preview(page, "2025-12-0")).toBeVisible();
  await page.keyboard.press("ArrowRight");
  await expect(preview(page, "2025-12-1")).toBeVisible();
});

test("photos that come in do not change the one on screen", async ({
  page,
  kura,
}) => {
  const sendEvent = await mockEvents(page);
  const months = [
    { month: "2025-12", count: 3 },
    { month: "2025-11", count: 3 },
  ];
  const added: Asset[] = [];
  const add = async (month: string, id: string) => {
    const item = { ...asset(month, 0, 100), id };
    added.unshift(item);
    const bucket = months.find((bucket) => bucket.month === month);
    if (bucket) {
      bucket.count += 1;
    }
    await sendEvent("asset.created", month, id);
    await expect(cell(page, id)).toHaveCount(1);
  };
  const original = new Map(
    months.map(({ month }) => [month, generate(months, month)]),
  );
  await mockLibrary(page, {
    months,
    list: (month) => [
      ...added.filter(({ captured_at }) => captured_at.startsWith(month)),
      ...(original.get(month) ?? []),
    ],
  });
  await openTimeline(page, kura);
  await cell(page, "2025-11-1").click();
  const image = preview(page, "2025-11-1");
  await expect(image).toBeVisible();
  await viewer(page).getByRole("button", { name: "Zoom" }).click();
  const width = async () => (await image.boundingBox())?.width ?? 0;
  await expect.poll(width).toBeGreaterThan(1500);

  await add("2025-11", "2025-11-new");
  await add("2025-12", "2025-12-new");
  await add("2025-11", "2025-11-newer");
  await expect(image).toBeVisible();
  // It is not even drawn again.
  expect(await width()).toBeGreaterThan(1500);
  await expect(page).toHaveURL(`${kura}/photos/2025-11-1`);
  for (const id of [
    "2025-11-0",
    "2025-11-new",
    "2025-11-newer",
    "2025-12-2",
    "2025-12-1",
    "2025-12-0",
    "2025-12-new",
  ]) {
    await page.keyboard.press("ArrowLeft");
    await expect(preview(page, id)).toBeVisible();
  }
  await add("2025-12", "2025-12-newer");
  await page.keyboard.press("ArrowLeft");
  await expect(preview(page, "2025-12-newer")).toBeVisible();
});

test("a photo that leaves gives way to the next, whatever month is fetched last", async ({
  page,
  kura,
}) => {
  const sendEvent = await mockEvents(page);
  const months = [
    { month: "2025-12", count: 1 },
    { month: "2025-11", count: 3 },
  ];
  const asked: string[] = [];
  let held: Promise<void> | undefined;
  await mockLibrary(page, {
    months,
    answer: async (_, month) => {
      asked.push(month);
      if (month === "2025-11") {
        await held;
      }
      return false;
    },
  });
  // From a link, so the grid under it does not follow the months either.
  await openLink(page, kura, "/photos/2025-12-0");
  await expect(preview(page, "2025-12-0")).toBeVisible();
  await expect.poll(() => asked).toContain("2025-11");
  await viewer(page).getByRole("button", { name: "Add to album" }).click();
  const dialog = page.getByRole("dialog", { name: "Add to album" });
  await expect(dialog).toBeVisible();

  const november = gate();
  held = november.held;
  asked.length = 0;
  await sendEvent("asset.updated", "2025-11", "2025-11-0");
  await expect.poll(() => asked).toContain("2025-11");
  months.shift();
  await sendEvent("asset.removed", "2025-12", "2025-12-0");
  await expect.poll(() => asked).toContain("2025-12");
  // The album was being chosen for the one that left.
  await expect(dialog).toBeHidden();
  november.release();
  await expect(preview(page, "2025-11-0")).toBeVisible();
  await expect(page).toHaveURL(`${kura}/photos/2025-11-0`);
  await expect(dialog).toBeHidden();
});

test("a preview that failed is tried again when the connection returns", async ({
  page,
  kura,
}) => {
  await mockEvents(page);
  await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
  let isDown = true;
  await page.route("**/api/v1/assets/*/preview?*", (route) =>
    isDown ? route.abort() : route.fallback(),
  );
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  await expect(
    viewer(page)
      .locator('[aria-hidden="false"]')
      .getByText("This photo could not be loaded."),
  ).toBeVisible();
  isDown = false;
  await page.evaluate('events.dispatchEvent(new Event("error"))');
  await expect(preview(page, "2025-12-0")).toBeVisible({ timeout: 10_000 });
  // The ones loaded ahead had failed too.
  for (const id of ["2025-12-1", "2025-12-2", "2025-12-3"]) {
    await page.keyboard.press("ArrowRight");
    await expect(preview(page, id)).toBeVisible();
  }
});

test("a preview that failed ahead is tried again when its turn comes", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 2 }] });
  let isDown = true;
  const failed: string[] = [];
  await page.route("**/api/v1/assets/2025-12-1/preview?*", (route) => {
    if (isDown) {
      failed.push(route.request().url());
      return route.abort();
    }
    return route.fallback();
  });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  await expect(preview(page, "2025-12-0")).toBeVisible();
  await expect(
    viewer(page).getByText("This photo could not be loaded."),
  ).toHaveCount(1);
  expect(failed).toHaveLength(1);
  isDown = false;
  await page.keyboard.press("ArrowRight");
  await expect(preview(page, "2025-12-1")).toBeVisible();
  await expect(
    viewer(page).getByText("This photo could not be loaded."),
  ).toHaveCount(0);
});

test("a session that ends leaves no photo on screen", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 2 }] });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  await expect(preview(page, "2025-12-0")).toBeVisible();
  await page.request.post(`${kura}/api/v1/auth/logout`, {
    headers: { origin: kura },
  });
  await expect(page).toHaveURL(/\/login\?next=/);
  await expect(page.locator(".pswp")).toHaveCount(0);
});

test("the viewer in Spanish", async ({ page, kura }) => {
  await page.addInitScript({
    content: 'localStorage.setItem("kura.language", "es")',
  });
  await mockLibrary(page, { months: [{ month: "2025-12", count: 3 }] });
  await page.goto(`${kura}/login`);
  await page.getByLabel("Usuario").fill("Ana");
  await page
    .getByLabel("Contraseña", { exact: true })
    .fill("correct horse battery");
  await page.getByRole("button", { name: "Iniciar sesión" }).click();
  await cell(page, "2025-12-1").click();
  const dialog = page.getByRole("dialog", { name: "Visor de fotos" });
  for (const name of ["Foto anterior", "Foto siguiente", "Zoom", "Cerrar"]) {
    await expect(dialog.getByRole("button", { name })).toBeVisible();
  }
  await expect(dialog.getByRole("link", { name: "Descargar" })).toBeVisible();
  expect(await dialog.locator("[aria-roledescription]").count()).toBe(0);
});
