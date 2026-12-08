import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import { mockLibrary, openTimeline } from "./library";

/** The link of an asset to its viewer. */
function cell(page: Page, id: string) {
  return page.locator(`main a[href$="/photos/${id}"]`);
}

/** The check of an asset, next to its link. */
function check(page: Page, id: string) {
  return cell(page, id)
    .locator("..")
    .getByRole("button", { name: /^Select / });
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

function selected(page: Page) {
  return page.locator('main button[aria-pressed="true"]');
}

test("the check selects, the photo still opens, and the selection stays", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
  await openTimeline(page, kura);
  await expect(check(page, "2025-12-1")).toHaveCSS("opacity", "0");
  await cell(page, "2025-12-1").hover();
  await expect(check(page, "2025-12-1")).toHaveCSS("opacity", "1");
  await check(page, "2025-12-1").click();
  await expect(check(page, "2025-12-1")).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  // Every check shows while something is selected.
  await page.mouse.move(0, 0);
  await expect(check(page, "2025-12-4")).toHaveCSS("opacity", "1");

  await cell(page, "2025-12-3").click();
  await expect(viewer(page)).toBeVisible();
  await expect(page).toHaveURL(`${kura}/photos/2025-12-3`);
  await page.goBack();
  await expect(viewer(page)).toHaveCount(0);
  await expect(selected(page)).toHaveCount(1);

  // Shift + click on a photo selects the range from the last one selected.
  await cell(page, "2025-12-4").click({ modifiers: ["Shift"] });
  await expect(viewer(page)).toHaveCount(0);
  await expect(selected(page)).toHaveCount(4);
  await expect(check(page, "2025-12-0")).toHaveAttribute(
    "aria-pressed",
    "false",
  );
  await check(page, "2025-12-2").click();
  await expect(selected(page)).toHaveCount(3);
  // On a check too, from the last one still selected.
  await check(page, "2025-12-5").click({ modifiers: ["Shift"] });
  await expect(selected(page)).toHaveCount(4);
  await expect(check(page, "2025-12-2")).toHaveAttribute(
    "aria-pressed",
    "false",
  );

  // Another view starts with nothing selected, and so does coming back.
  await page.getByRole("link", { name: "Favorites" }).click();
  await page.getByRole("link", { name: "Photos" }).click();
  await expect(check(page, "2025-12-1")).toHaveAttribute(
    "aria-pressed",
    "false",
  );
  await expect(selected(page)).toHaveCount(0);
});

test("holding Shift over a photo marks the range a click would select", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
  await openTimeline(page, kura);
  const marked = page.locator("main [data-in-range]");
  const isMarked = (id: string) => cell(page, id).locator("..");

  await cell(page, "2025-12-3").hover();
  await page.keyboard.down("Shift");
  await expect(marked, "nothing selected, no range").toHaveCount(0);
  await page.keyboard.up("Shift");

  await cell(page, "2025-12-1").hover();
  await check(page, "2025-12-1").click();
  await page.keyboard.down("Shift");
  await cell(page, "2025-12-4").hover();
  await expect(marked).toHaveCount(4);
  for (const id of ["2025-12-1", "2025-12-4"]) {
    await expect(isMarked(id)).toHaveAttribute("data-in-range");
  }
  for (const id of ["2025-12-0", "2025-12-5"]) {
    await expect(isMarked(id)).not.toHaveAttribute("data-in-range");
  }
  await page.keyboard.up("Shift");
  await expect(marked, "Shift released").toHaveCount(0);

  // Pressed while over a photo, it marks too, and the mouse leaving clears it.
  await cell(page, "2025-12-5").hover();
  await page.keyboard.down("Shift");
  await expect(marked).toHaveCount(5);
  await page.mouse.move(0, 0);
  await expect(marked).toHaveCount(0);

  await cell(page, "2025-12-4").hover();
  await expect(marked).toHaveCount(4);
  // Another modifier makes the click open the link elsewhere: no range.
  await page.keyboard.down("Control");
  await expect(marked).toHaveCount(0);
  await page.keyboard.up("Control");
  await expect(marked).toHaveCount(4);
  await page.mouse.down();
  await page.mouse.up();
  await expect(selected(page)).toHaveCount(4);
  await expect(marked, "selected, no longer a preview").toHaveCount(0);
  await page.keyboard.up("Shift");
});

test("a range across months loads the pages between first", async ({
  page,
  kura,
}) => {
  const asked = await mockLibrary(page, {
    months: [
      { month: "2025-12", count: 30 },
      { month: "2025-11", count: 300 },
      { month: "2025-10", count: 30 },
    ],
    pageSize: 100,
  });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").hover();
  await check(page, "2025-12-0").click();
  await page.evaluate("scrollTo(0, document.documentElement.scrollHeight)");
  await expect(async () => {
    await page.evaluate("scrollTo(0, document.documentElement.scrollHeight)");
    await expect(cell(page, "2025-10-29")).toBeVisible({ timeout: 500 });
  }).toPass();
  await cell(page, "2025-10-29").click({ modifiers: ["Shift"] });
  await expect(check(page, "2025-10-29")).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  expect(asked).toEqual(
    expect.arrayContaining(["2025-11", "2025-11+100", "2025-11+200"]),
  );
  // In the middle of the month that was never seen whole.
  await page.evaluate("scrollTo(0, document.documentElement.scrollHeight / 2)");
  await expect(selected(page).first()).toBeVisible();
  await expect(page.locator('main button[aria-pressed="false"]')).toHaveCount(
    0,
  );
});

test.describe("by touch", () => {
  test.use({ hasTouch: true, viewport: { width: 390, height: 800 } });

  /** Holds a finger on an asset, moving it `by` pixels down first. */
  async function longPress(page: Page, id: string, by = 0) {
    const box = await cell(page, id).boundingBox();
    const point = {
      x: (box?.x ?? 0) + (box?.width ?? 0) / 2,
      y: (box?.y ?? 0) + (box?.height ?? 0) / 2,
    };
    const client = await page.context().newCDPSession(page);
    await client.send("Input.dispatchTouchEvent", {
      type: "touchStart",
      touchPoints: [point],
    });
    if (by > 0) {
      await client.send("Input.dispatchTouchEvent", {
        type: "touchMove",
        touchPoints: [{ ...point, y: point.y + by }],
      });
    }
    await page.waitForTimeout(700);
    await client.send("Input.dispatchTouchEvent", {
      type: "touchEnd",
      touchPoints: [],
    });
  }

  test("a long press selects, then taps select or deselect", async ({
    page,
    kura,
  }) => {
    await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
    await openTimeline(page, kura);
    await longPress(page, "2025-12-1");
    await expect(check(page, "2025-12-1")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await expect(viewer(page)).toHaveCount(0);

    await cell(page, "2025-12-2").tap();
    await expect(selected(page)).toHaveCount(2);
    await expect(viewer(page)).toHaveCount(0);
    await cell(page, "2025-12-1").tap();
    await cell(page, "2025-12-2").tap();
    await expect(selected(page)).toHaveCount(0);

    // Out of selection mode a tap opens the photo again.
    await cell(page, "2025-12-3").tap();
    await expect(viewer(page)).toBeVisible();
  });

  test("a finger that moves does not select", async ({ page, kura }) => {
    await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
    await openTimeline(page, kura);
    await longPress(page, "2025-12-1", 20);
    await expect(viewer(page)).toHaveCount(0);
    await expect(selected(page)).toHaveCount(0);
  });
});
