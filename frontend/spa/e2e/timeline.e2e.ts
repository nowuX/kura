import type { Page } from "@playwright/test";
import { devices } from "@playwright/test";
import { expect, test } from "./instance";
import { mockLibrary, openTimeline, thumbnails, twoYears } from "./library";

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

test("a month seen from its end grows upward as it loads", async ({
  page,
  kura,
}) => {
  let release = () => {};
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  const held = "2024-12";
  const asked = await mockLibrary(page, {
    months: twoYears(150),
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
  await expect(page.locator('main img[src*="/2024-12-149/"]')).toBeInViewport();
  const after = await first.boundingBox();
  expect(await page.evaluate("document.documentElement.scrollHeight")).not.toBe(
    height,
  );
  expect(Math.abs((after?.y ?? 0) - (before?.y ?? 0))).toBeLessThan(3);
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
