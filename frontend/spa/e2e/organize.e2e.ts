import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import {
  generate,
  mockEvents,
  mockLibrary,
  openTimeline,
  thumbnails,
} from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

/** Uploads photos unlike any other, the same for the same name. */
async function upload(page: Page, names: string[]) {
  const plain = await readFile(PLAIN);
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(
    names.map((name) => ({
      name,
      mimeType: "image/jpeg",
      buffer: Buffer.concat([plain, Buffer.from(name)]),
    })),
  );
}

/** The ids of a grid, the timeline without `view`, in its order. */
async function ids(page: Page, url: string, view?: string) {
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

async function bulk(page: Page, url: string, action: string, ids: string[]) {
  const answer = await page.request.post(`${url}/api/v1/assets/bulk`, {
    headers: { origin: url },
    data: { action, ids },
  });
  expect(answer.status()).toBe(204);
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

/** A button of the viewer's top bar, shown first. */
async function viewerButton(page: Page, name: string) {
  await viewer(page).hover();
  return viewer(page).getByRole("button", { name, exact: true });
}

/** The image of the slide on screen, there and drawn. */
function shownImage(page: Page) {
  return viewer(page).locator(
    '.pswp__item[aria-hidden="false"] img.pswp__img:not(.pswp__img--placeholder)',
  );
}

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

async function uploadThree(page: Page, url: string) {
  await openTimeline(page, url);
  await upload(page, ["a.jpg", "b.jpg", "c.jpg"]);
  await expect(thumbnails(page)).toHaveCount(3, { timeout: 20_000 });
  return ids(page, url);
}

test("the viewer's actions, and the next asset taking the place of one that leaves", async ({
  page,
  kura,
}) => {
  const [newest, middle, oldest] = await uploadThree(page, kura);
  await page.goto(`${kura}/photos/${newest}`);
  const favorite = await viewerButton(page, "Favorite");
  await expect(favorite).toHaveAttribute("aria-pressed", "false");
  await favorite.click();
  await expect(favorite).toHaveAttribute("aria-pressed", "true");

  // Archived, it leaves the timeline: the next one takes its place.
  await (await viewerButton(page, "Archive")).click();
  await expect(page).toHaveURL(`${kura}/photos/${middle}`);
  await expect(viewer(page)).toBeVisible();
  await expect(shownImage(page)).toBeVisible();
  await (await viewerButton(page, "Next photo")).click();
  await expect(page).toHaveURL(`${kura}/photos/${oldest}`);
  // The last one: the previous takes its place.
  await (await viewerButton(page, "Move to trash")).click();
  await expect(page).toHaveURL(`${kura}/photos/${middle}`);
  await expect(shownImage(page)).toBeVisible();
  // None left: back to the grid.
  await (await viewerButton(page, "Move to trash")).click();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/`);
  await expect(thumbnails(page)).toHaveCount(0);

  await page.goto(`${kura}/archive/photos/${newest}`);
  await expect(await viewerButton(page, "Favorite")).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await (await viewerButton(page, "Unarchive")).click();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/archive`);

  // From the trash, only restore and delete permanently.
  const [first, second] = await ids(page, kura, "trash");
  await page.goto(`${kura}/trash/photos/${first}`);
  await viewer(page).hover();
  await expect(
    viewer(page).getByRole("button", { name: "Favorite" }),
  ).toHaveCount(0);
  await (await viewerButton(page, "Restore")).click();
  await expect(page).toHaveURL(`${kura}/trash/photos/${second}`);
  await (await viewerButton(page, "Delete permanently")).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("1 item will be deleted forever.");
  // Its `Esc` closes the dialog, not the viewer.
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(viewer(page)).toBeVisible();
  await (await viewerButton(page, "Delete permanently")).click();
  await dialog.getByRole("button", { name: "Delete permanently" }).click();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page.getByText("The trash is empty")).toBeVisible();
  // The one restored and the one unarchived.
  expect((await ids(page, kura)).sort()).toEqual([first, newest].sort());
});

test("an asset trashed elsewhere leaves the viewer for the next one", async ({
  page,
  kura,
}) => {
  const [newest, middle] = await uploadThree(page, kura);
  await page.goto(`${kura}/photos/${newest}`);
  await expect(viewer(page)).toBeVisible();
  await bulk(page, kura, "trash", [newest ?? ""]);
  await expect(page).toHaveURL(`${kura}/photos/${middle}`);
  await expect(viewer(page)).toBeVisible();
});

test("the trash empties after asking, with the count", async ({
  page,
  kura,
}) => {
  const [newest, middle] = await uploadThree(page, kura);
  await page.getByRole("link", { name: "Trash" }).click();
  await expect(page.getByText("The trash is empty")).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toHaveCount(
    0,
  );
  await bulk(page, kura, "trash", [newest ?? "", middle ?? ""]);
  await expect(thumbnails(page)).toHaveCount(2);
  await page.getByRole("button", { name: "Empty trash" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("2 items will be deleted forever.");
  await expect(dialog).toContainText("This cannot be undone.");
  await dialog.getByRole("button", { name: "Empty trash" }).click();
  await expect(page.getByText("The trash is empty")).toBeVisible();
  await expect(page.getByRole("button", { name: "Empty trash" })).toHaveCount(
    0,
  );
  await page.getByRole("link", { name: "Photos" }).click();
  await expect(thumbnails(page)).toHaveCount(1);
});

test("a file found in the trash is restored from the upload panel", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await upload(page, ["a.jpg"]);
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
  await bulk(page, kura, "trash", await ids(page, kura));
  await expect(thumbnails(page)).toHaveCount(0);
  await page.getByRole("button", { name: "Close" }).click();

  await upload(page, ["a.jpg"]);
  await expect(panel(page)).toContainText("In the trash: 1");
  await expect(panel(page)).toContainText("In the trash");
  await panel(page).getByRole("button", { name: "Restore a.jpg" }).click();
  await expect(panel(page)).toContainText("Already present: 1");
  await expect(panel(page)).not.toContainText("In the trash");
  await expect(thumbnails(page)).toHaveCount(1);
});

test("the only asset of a month leaving takes the viewer to the next month", async ({
  page,
  kura,
}) => {
  const all = [
    { month: "2025-12", count: 1 },
    { month: "2025-11", count: 3 },
  ];
  const months = [...all];
  const removed = new Set<string>();
  await mockLibrary(page, {
    months,
    list: (month) => generate(all, month).filter(({ id }) => !removed.has(id)),
  });
  const send = await mockEvents(page);
  await openTimeline(page, kura);
  await page.goto(`${kura}/photos/2025-12-0`);
  await expect(shownImage(page)).toBeVisible();
  removed.add("2025-12-0");
  months.shift();
  await send("asset.removed", "2025-12", "2025-12-0");
  await expect(page).toHaveURL(`${kura}/photos/2025-11-0`);
  await expect(shownImage(page)).toBeVisible();
});

test("unfavorited in the favorites, it leaves; a selected one leaves the selection", async ({
  page,
  kura,
}) => {
  const [newest, middle] = await uploadThree(page, kura);
  await bulk(page, kura, "favorite", [newest ?? "", middle ?? ""]);
  await page.getByRole("link", { name: "Favorites" }).click();
  await expect(thumbnails(page)).toHaveCount(2);
  await thumbnails(page).nth(0).hover();
  await page
    .locator("main")
    .getByRole("button", { name: /^Select / })
    .nth(0)
    .click();
  await thumbnails(page).nth(1).hover();
  await page
    .locator("main")
    .getByRole("button", { name: /^Select / })
    .nth(1)
    .click();
  const bar = page.getByRole("region", { name: "Selection" });
  await expect(bar).toContainText("2 selected");

  await thumbnails(page).nth(0).click();
  await expect(page).toHaveURL(`${kura}/favorites/photos/${newest}`);
  const favorite = await viewerButton(page, "Favorite");
  await expect(favorite).toHaveAttribute("aria-pressed", "true");
  await favorite.click();
  await expect(page).toHaveURL(`${kura}/favorites/photos/${middle}`);
  await page.goBack();
  await expect(thumbnails(page)).toHaveCount(1);
  await expect(bar).toContainText("1 selected");
  await bar.getByRole("button", { name: "Move to trash" }).click();
  await expect(
    page.getByText("Mark photos with ♡ to see them here"),
  ).toBeVisible();
});
