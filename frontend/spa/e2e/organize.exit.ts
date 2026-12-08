// The exit tests of 0.3 (design/roadmap.md), against the Compose stack.

import { mkdtemp, readFile, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { type Stack, setUpOwner, test } from "./compose";
import { expect } from "./instance";
import { thumbnails } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

/**
 * Uploads photos unlike each other, without EXIF, each dated by its file's
 * modification time; waits for their thumbnails, which come from `codec`.
 */
async function upload(page: Page, dates: Date[]) {
  const plain = await readFile(PLAIN);
  const folder = await mkdtemp(join(tmpdir(), "kura-photos-"));
  try {
    const paths = await Promise.all(
      dates.map(async (date, index) => {
        const path = join(folder, `${index}.jpg`);
        await writeFile(path, Buffer.concat([plain, Buffer.from(`${index}`)]));
        await utimes(path, date, date);
        return path;
      }),
    );
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Upload", exact: true }).click();
    await (await chooser).setFiles(paths);
    await expect(thumbnails(page)).toHaveCount(dates.length, {
      timeout: 30_000,
    });
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
  await page
    .getByRole("region", { name: "Uploads" })
    .getByRole("button", { name: "Close" })
    .click();
}

/** The ids of a view, the timeline without `view`, in its order. */
async function ids(page: Page, { url }: Stack, view?: string) {
  const query = view ? `?view=${view}` : "";
  const months = await page.request.get(
    `${url}/api/v1/timeline/buckets${query}`,
  );
  const all: string[] = [];
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${url}/api/v1/timeline/buckets/${month}${query}`,
    );
    for (const { id } of (await answer.json()).items) {
      all.push(id);
    }
  }
  return all;
}

/** The checks of the grid, in its order. */
function checks(page: Page) {
  return page.locator("main").getByRole("button", { name: /^Select / });
}

function selected(page: Page) {
  return page.locator('main button[aria-pressed="true"]');
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

async function select(page: Page, place: number, modifiers?: ["Shift"]) {
  await thumbnails(page).nth(place).hover();
  await checks(page).nth(place).click({ modifiers });
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

/** The asset whose cell has the focus. */
function focused(page: Page): Promise<string | undefined> {
  return page.evaluate(
    "document.activeElement?.closest('[data-asset-id]')?.dataset.assetId",
  );
}

/** Noon UTC mid-month, in that month in every time zone. */
function day(month: number, date: number) {
  return new Date(Date.UTC(2025, month - 1, 10 + date, 12));
}

/** The thumbnail of an asset in the grid. */
function thumbnail(page: Page, id: string | undefined) {
  return page.locator(`main [data-asset-id="${id}"] img[src*="/thumb?"]`);
}

/** Goes to a view of the sidebar, and waits for it. */
async function open(page: Page, { url }: Stack, name: string, path: string) {
  await page.getByRole("link", { name }).click();
  await expect(page).toHaveURL(`${url}${path}`);
}

test("favorite, archive, trash, restore, and the trash emptied", async ({
  page,
  stack,
}) => {
  test.slow();
  await setUpOwner(page, stack);
  await upload(page, [day(3, 2), day(3, 1)]);
  const [kept, purged] = await ids(page, stack);

  await select(page, 0);
  await bar(page).getByRole("button", { name: "Favorite" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Unfavorite" }),
  ).toBeVisible();
  await bar(page).getByRole("button", { name: "Clear selection" }).click();
  await open(page, stack, "Favorites", "/favorites");
  await expect(thumbnail(page, kept)).toBeVisible();

  await select(page, 0);
  await bar(page).getByRole("button", { name: "Archive" }).click();
  // Archived, it is no longer among the favorites shown.
  await expect(thumbnails(page)).toHaveCount(0);
  await open(page, stack, "Archive", "/archive");
  await expect(thumbnail(page, kept)).toBeVisible();
  expect(await ids(page, stack, "archive")).toEqual([kept]);

  await select(page, 0);
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(thumbnails(page)).toHaveCount(0);
  await open(page, stack, "Trash", "/trash");
  await expect(thumbnail(page, kept)).toBeVisible();
  await select(page, 0);
  await bar(page).getByRole("button", { name: "Restore" }).click();
  await expect(page.getByText("The trash is empty")).toBeVisible();
  // Back where it was, archived and a favorite.
  await open(page, stack, "Archive", "/archive");
  await expect(thumbnail(page, kept)).toBeVisible();
  const detail = await page.request.get(`${stack.url}/api/v1/assets/${kept}`);
  expect(await detail.json()).toMatchObject({
    favorite: true,
    archived: true,
    trashed: false,
  });

  await open(page, stack, "Photos", "/");
  await expect(thumbnail(page, purged)).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(1);
  await select(page, 0);
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(thumbnails(page)).toHaveCount(0);
  await open(page, stack, "Trash", "/trash");
  await expect(thumbnail(page, purged)).toBeVisible();
  await page.getByRole("button", { name: "Empty trash" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("1 item will be deleted forever.");
  await dialog.getByRole("button", { name: "Empty trash" }).click();
  await expect(page.getByText("The trash is empty")).toBeVisible();
  // Gone at once, and deleted in the background; the other one kept.
  const gone = await page.request.get(`${stack.url}/api/v1/assets/${purged}`);
  expect(gone.status()).toBe(404);
  await expect
    .poll(() => stack.compose("logs", "--no-color", "api"), {
      timeout: 20_000,
    })
    .toContain("purged a batch of assets");
  expect(await ids(page, stack, "archive")).toEqual([kept]);
});

test("a Shift range across months", async ({ page, stack }) => {
  test.slow();
  await setUpOwner(page, stack);
  await upload(page, [day(3, 2), day(3, 1), day(2, 1), day(1, 2), day(1, 1)]);
  const all = await ids(page, stack);
  const months = await page.request.get(`${stack.url}/api/v1/timeline/buckets`);
  expect((await months.json()).items).toHaveLength(3);

  await select(page, 0);
  await select(page, 3, ["Shift"]);
  await expect(bar(page)).toContainText("4 selected");
  await expect(checks(page).nth(4)).toHaveAttribute("aria-pressed", "false");
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(thumbnails(page)).toHaveCount(1);
  expect(await ids(page, stack)).toEqual([all[4]]);
  expect((await ids(page, stack, "trash")).sort()).toEqual(
    all.slice(0, 4).sort(),
  );
});

test("browsing, selecting and trashing with the keyboard only", async ({
  page,
  stack,
}) => {
  test.slow();
  await setUpOwner(page, stack);
  await upload(page, [day(3, 4), day(3, 3), day(3, 2), day(3, 1)]);
  const [a, b, c, d] = await ids(page, stack);
  const press = (key: string) => page.keyboard.press(key);

  await press("ArrowRight");
  await expect.poll(() => focused(page)).toBe(a);
  await press(" ");
  await press("ArrowRight");
  await expect.poll(() => focused(page)).toBe(b);
  await press(" ");
  await expect(selected(page)).toHaveCount(2);
  // Without asking, and the focus goes on to the next.
  await press("Delete");
  await expect(thumbnails(page)).toHaveCount(2);
  await expect.poll(() => focused(page)).toBe(c);

  await press("Enter");
  await expect(page).toHaveURL(`${stack.url}/photos/${c}`);
  await expect(viewer(page)).toBeVisible();
  await press("ArrowRight");
  await expect(page).toHaveURL(`${stack.url}/photos/${d}`);
  await press("ArrowLeft");
  await expect(page).toHaveURL(`${stack.url}/photos/${c}`);
  await press("Delete");
  await expect(page).toHaveURL(`${stack.url}/photos/${d}`);
  await press("Escape");
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${stack.url}/`);
  await expect(thumbnails(page)).toHaveCount(1);
  await expect.poll(() => focused(page)).toBe(d);

  await press(" ");
  await expect(selected(page)).toHaveCount(1);
  await press("Escape");
  await expect(selected(page)).toHaveCount(0);
  expect((await ids(page, stack, "trash")).sort()).toEqual([a, b, c].sort());
});
