import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import { mockLibrary, openTimeline, thumbnails } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

async function uploadPhotos(page: Page, url: string, count: number) {
  await openTimeline(page, url);
  const plain = await readFile(PLAIN);
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(
    Array.from({ length: count }, (_, index) => ({
      name: `${index}.jpg`,
      mimeType: "image/jpeg",
      buffer: Buffer.concat([plain, Buffer.from(String(index))]),
    })),
  );
  await expect(thumbnails(page)).toHaveCount(count, { timeout: 20_000 });
  const months = await page.request.get(`${url}/api/v1/timeline/buckets`);
  const ids: string[] = [];
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${url}/api/v1/timeline/buckets/${month}`,
    );
    for (const { id } of (await answer.json()).items) {
      ids.push(id);
    }
  }
  return ids;
}

/** The asset whose cell has the focus. */
function focused(page: Page): Promise<string | undefined> {
  return page.evaluate(
    "document.activeElement?.closest('[data-asset-id]')?.dataset.assetId",
  );
}

function selected(page: Page) {
  return page.locator('main button[aria-pressed="true"]');
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

test("browsing, selecting and trashing with the keyboard only", async ({
  page,
  kura,
}) => {
  const [a, b, c, d, e] = await uploadPhotos(page, kura, 5);
  const press = (key: string) => page.keyboard.press(key);

  // The first arrow shows the focus, on the first asset.
  await press("ArrowRight");
  await expect.poll(() => focused(page)).toBe(a);
  await press("ArrowRight");
  await expect.poll(() => focused(page)).toBe(b);
  await press("ArrowLeft");
  await expect.poll(() => focused(page)).toBe(a);
  // With Ctrl it is the browser's.
  await press("Control+ArrowRight");
  await expect.poll(() => focused(page)).toBe(a);

  await press(" ");
  await press("ArrowRight");
  await press(" ");
  await expect(selected(page)).toHaveCount(2);
  await press("Escape");
  await expect(selected(page)).toHaveCount(0);

  // `Delete` moves the selection to the trash, without asking.
  await press(" ");
  await press("ArrowLeft");
  await press(" ");
  // With `Shift` it is not the app's.
  await press("Shift+Delete");
  await expect(selected(page)).toHaveCount(2);
  await press("Delete");
  await expect(thumbnails(page)).toHaveCount(3);
  await expect(selected(page)).toHaveCount(0);
  // The focused one left with it: the focus goes to the next.
  await expect.poll(() => focused(page)).toBe(c);

  // With nothing selected, the focused one, and the focus goes to the next.
  await press("Backspace");
  await expect(thumbnails(page)).toHaveCount(2);
  await expect.poll(() => focused(page)).toBe(d);

  // `Enter` opens the viewer, whose keys are the web's.
  await press("Enter");
  await expect(page).toHaveURL(`${kura}/photos/${d}`);
  await press("ArrowRight");
  await expect(page).toHaveURL(`${kura}/photos/${e}`);
  await press("ArrowLeft");
  await press("ArrowRight");
  await expect(page).toHaveURL(`${kura}/photos/${e}`);
  await press("Escape");
  await expect(viewer(page)).toHaveCount(0);
  // The focus is on the asset that was open.
  await expect.poll(() => focused(page)).toBe(e);

  // In the viewer, `Delete` trashes and goes to the next, the previous here.
  await press("Enter");
  await expect(page).toHaveURL(`${kura}/photos/${e}`);
  await press("Delete");
  await expect(page).toHaveURL(`${kura}/photos/${d}`);
  await press("Escape");
  await expect(thumbnails(page)).toHaveCount(1);

  // In the trash, `Delete` deletes forever, asking with the count.
  await page.getByRole("link", { name: "Trash" }).click();
  await expect(thumbnails(page)).toHaveCount(4);
  await press("ArrowRight");
  await press(" ");
  await press("ArrowRight");
  await press(" ");
  const opener = await focused(page);
  await press("Delete");
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("2 items will be deleted forever.");
  // `Esc` closes the dialog only, and the focus goes back.
  await press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(selected(page)).toHaveCount(2);
  await expect.poll(() => focused(page)).toBe(opener);
  await press("Escape");
  await expect(selected(page)).toHaveCount(0);
  const before = await focused(page);
  expect(before).toBeDefined();
  await press("Delete");
  await expect(dialog).toContainText("1 item will be deleted forever.");
  await dialog.getByRole("button", { name: "Delete permanently" }).click();
  await expect(thumbnails(page)).toHaveCount(3);
  await expect.poll(() => focused(page)).not.toBe(before);
  expect(await focused(page)).toBeDefined();

  // And from its viewer.
  await press("Enter");
  await expect(viewer(page)).toBeVisible();
  await press("Delete");
  await expect(dialog).toContainText("1 item will be deleted forever.");
  // The focus starts on "Cancel".
  await press("Tab");
  await press("Enter");
  await expect(viewer(page)).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(2);
});

test("the arrows cross months, loading what comes next", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, {
    months: [
      { month: "2025-12", count: 3 },
      { month: "2025-11", count: 3 },
    ],
  });
  await openTimeline(page, kura);
  await expect(thumbnails(page)).toHaveCount(6);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => focused(page)).toBe("2025-12-0");
  await page.keyboard.press("ArrowDown");
  await expect.poll(() => focused(page)).toMatch(/^2025-11-/);
  await page.keyboard.press("ArrowUp");
  await expect.poll(() => focused(page)).toMatch(/^2025-12-/);
  // Not while a menu is open: its arrows are its own.
  await page.getByRole("button", { name: "Account menu" }).click();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menu")).toHaveCount(0);
});

test("an arrow toward what is not loaded loads it, and the focus is remembered", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, {
    months: [
      { month: "2025-12", count: 90 },
      { month: "2025-11", count: 3 },
    ],
    pageSize: 20,
  });
  await openTimeline(page, kura);
  await expect(thumbnails(page).first()).toBeVisible();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => focused(page)).toBe("2025-12-0");
  // Down through the pages still to load, into the next month.
  let at: string | undefined;
  for (let press = 0; press < 80; press += 1) {
    await page.keyboard.press("ArrowDown");
    await page.waitForTimeout(50);
    at = await focused(page);
    if (at?.startsWith("2025-11-")) {
      break;
    }
  }
  expect(at).toMatch(/^2025-11-/);
  await expect(thumbnails(page).filter({ visible: true })).not.toHaveCount(0);

  // Away from it, the first arrow brings it back.
  await page.evaluate("document.activeElement.blur(); scrollTo(0, 0)");
  await expect.poll(() => page.evaluate("scrollY")).toBe(0);
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => focused(page)).toBe(at);
  await expect(page.locator(`[data-asset-id="${at}"] a`)).toBeInViewport();
});
