import type { Page } from "@playwright/test";
import { expect, photos, signIn, test } from "./instance";
import { mockLibrary, openTimeline, twoYears } from "./library";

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
