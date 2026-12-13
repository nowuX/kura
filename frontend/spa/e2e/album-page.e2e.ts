import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, photos, signIn, test } from "./instance";
import { gate, mockEvents, sendEvent } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

async function open(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
}

/**
 * Uploads photos unlike any other into an empty library, returning their ids,
 * newest first.
 */
async function upload<const Names extends readonly string[]>(
  page: Page,
  url: string,
  names: Names,
): Promise<{ [Index in keyof Names]: string }> {
  const plain = await readFile(PLAIN);
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(
    names.map((name) => ({
      name,
      mimeType: "image/jpeg",
      // What follows a JPEG's end is not read.
      buffer: Buffer.concat([plain, Buffer.from(name)]),
    })),
  );
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    `Uploaded: ${names.length}`,
  );
  const uploaded = await ids(page, `${url}/api/v1/timeline/buckets`);
  expect(uploaded).toHaveLength(names.length);
  return uploaded as { [Index in keyof Names]: string };
}

/** The ids of a grid, in its order, from its endpoints. */
async function ids(page: Page, buckets: string): Promise<string[]> {
  const [path, query = ""] = buckets.split("?");
  const months = await page.request.get(buckets);
  const found: string[] = [];
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${path}/${month}${query && `?${query}`}`,
    );
    for (const { id } of (await answer.json()).items) {
      found.push(id);
    }
  }
  return found;
}

async function createAlbum(page: Page, url: string, name: string) {
  const answer = await page.request.post(`${url}/api/v1/albums`, {
    headers: { origin: url },
    data: { name },
  });
  expect(answer.status()).toBe(201);
  return (await answer.json()).id as string;
}

async function bulk(page: Page, url: string, data: Record<string, unknown>) {
  const answer = await page.request.post(`${url}/api/v1/assets/bulk`, {
    headers: { origin: url },
    data,
  });
  expect(answer.status()).toBe(204);
}

function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}

function cell(page: Page, id: string) {
  return page.locator(`main a[href$="/photos/${id}"]`);
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

function header(page: Page) {
  return page.locator("main p").filter({ hasText: /\d items?\b/ });
}

test("creating an album opens it, empty, with its way back", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.goto(`${kura}/albums`);
  await page.getByRole("button", { name: "Create album" }).click();
  await page.getByRole("dialog").getByLabel("Name").fill("Trip");
  await page.getByRole("button", { name: "Create", exact: true }).click();
  await expect(page).toHaveURL(/\/albums\/[0-9a-f-]{36}$/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Trip");
  await expect(header(page)).toHaveText("0 items");
  await expect(page.getByText("This album is empty")).toBeVisible();
  await expect(
    page.getByRole("navigation", { name: "Main" }).getByRole("link", {
      name: "Albums",
    }),
  ).toHaveAttribute("aria-current", "page");
  await page.getByRole("main").getByRole("link", { name: "Albums" }).click();
  await expect(page).toHaveURL(`${kura}/albums`);
  await expect(page.getByRole("heading", { name: "Trip" })).toBeVisible();
  // The card opens it.
  await page.getByRole("link", { name: /Trip/ }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Trip");
});

test("an album shows its assets, archived ones too, and its viewer goes through them only", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [outside, archived, kept] = await upload(page, kura, [
    "a.jpg",
    "b.jpg",
    "c.jpg",
  ]);
  const album = await createAlbum(page, kura, "Trip");
  await bulk(page, kura, {
    action: "album_add",
    album,
    ids: [archived, kept],
  });
  await bulk(page, kura, { action: "archive", ids: [archived] });
  const inAlbum = await ids(
    page,
    `${kura}/api/v1/timeline/buckets?album=${album}`,
  );
  expect(new Set(inAlbum)).toEqual(new Set([archived, kept]));

  await page.goto(`${kura}/albums/${album}`);
  await expect(header(page)).toContainText("2 items");
  await expect(thumbnails(page)).toHaveCount(2);
  await expect(cell(page, outside)).toHaveCount(0);

  await cell(page, inAlbum[0] ?? "").click();
  await expect(page).toHaveURL(`${kura}/albums/${album}/photos/${inAlbum[0]}`);
  await expect(viewer(page)).toBeVisible();
  await page.keyboard.press("ArrowRight");
  await expect(page).toHaveURL(`${kura}/albums/${album}/photos/${inAlbum[1]}`);
  // The last of the album: the arrows go no further.
  await page.keyboard.press("ArrowRight");
  await expect(page).toHaveURL(`${kura}/albums/${album}/photos/${inAlbum[1]}`);
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(`${kura}/albums/${album}`);

  // Direct links: one in the album opens; one outside it is not found.
  await page.goto(`${kura}/albums/${album}/photos/${archived}`);
  await expect(viewer(page)).toBeVisible();
  await expect(
    viewer(page).getByRole("button", { name: "Unarchive" }),
  ).toBeVisible();
  await page.goto(`${kura}/albums/${album}/photos/${outside}`);
  await expect(viewer(page).getByText("Nothing here")).toBeVisible();
});

test("in an album, favorite and archive keep assets in the grid, the selection and the viewer", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first, second] = await upload(page, kura, ["a.jpg", "b.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await bulk(page, kura, { action: "album_add", album, ids: [first, second] });
  await bulk(page, kura, { action: "archive", ids: [first] });
  await page.goto(`${kura}/albums/${album}`);
  await expect(thumbnails(page)).toHaveCount(2);
  for (const id of [first, second]) {
    await cell(page, id).hover();
    await cell(page, id)
      .locator("..")
      .getByRole("button", { name: /^Select / })
      .click();
  }
  await expect(bar(page)).toContainText("2 selected");

  // Mixed: archives both, and both stay.
  await bar(page).getByRole("button", { name: "Archive" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Unarchive" }),
  ).toBeVisible();
  await expect(bar(page)).toContainText("2 selected");
  await expect(thumbnails(page)).toHaveCount(2);
  await bar(page).getByRole("button", { name: "Unarchive" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Archive" }),
  ).toBeVisible();
  await bar(page).getByRole("button", { name: "Favorite" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Unfavorite" }),
  ).toBeVisible();
  await expect(bar(page)).toContainText("2 selected");
  await expect(thumbnails(page)).toHaveCount(2);

  // The trash takes them out, and the header follows.
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(bar(page)).toHaveCount(0);
  await expect(page.getByText("This album is empty")).toBeVisible();
  await expect(header(page)).toHaveText("0 items");
  await bulk(page, kura, { action: "restore", ids: [first, second] });
  await expect(thumbnails(page)).toHaveCount(2);
  await expect(header(page)).toContainText("2 items");

  await cell(page, first).click();
  await viewer(page).getByRole("button", { name: "Archive" }).click();
  await expect(
    viewer(page).getByRole("button", { name: "Unarchive" }),
  ).toBeVisible();
  await expect(page).toHaveURL(`${kura}/albums/${album}/photos/${first}`);
});

test("holding Shift marks no range under the album's menu", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const all = await upload(page, kura, ["a.jpg", "b.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await bulk(page, kura, { action: "album_add", album, ids: all });
  await page.goto(`${kura}/albums/${album}`);
  await cell(page, all[0]).hover();
  await cell(page, all[0])
    .locator("..")
    .getByRole("button", { name: /^Select / })
    .click();
  const marked = page.locator("main [data-in-range]");
  await page.keyboard.down("Shift");
  await cell(page, all[1]).hover();
  await expect(marked).toHaveCount(2);
  await page.keyboard.up("Shift");

  await page.getByRole("button", { name: "Album options" }).click();
  await expect(page.getByRole("menu")).toBeVisible();
  await page.keyboard.down("Shift");
  await cell(page, all[1]).hover();
  await expect(page.getByRole("menu")).toBeVisible();
  await expect(marked).toHaveCount(0);
  await page.keyboard.up("Shift");
});

test("an event while an album opens does not stop the page", async ({
  page,
  kura,
}) => {
  await mockEvents(page);
  await open(page, kura);
  const [asset] = await upload(page, kura, ["a.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await page
    .getByRole("navigation", { name: "Main" })
    .getByRole("link", { name: "Albums" })
    .click();
  const { held, release } = gate();
  await page.route(`**/api/v1/albums/${album}`, async (route) => {
    await held;
    await route.fallback();
  });
  const asked = page.waitForRequest(`**/api/v1/albums/${album}`);
  await page.getByRole("link", { name: /Trip/ }).click();
  await asked;
  await bulk(page, kura, { action: "album_add", album, ids: [asset] });
  await sendEvent(page, "album.changed", { albums: [{ id: album }] });
  release();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Trip");
  await expect(header(page)).toContainText("1 item");
  await expect(thumbnails(page)).toHaveCount(1);
});

test("an album is renamed and deleted from its menu", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [asset] = await upload(page, kura, ["a.jpg"]);
  await createAlbum(page, kura, "Beach");
  const album = await createAlbum(page, kura, "Trip");
  await bulk(page, kura, { action: "album_add", album, ids: [asset] });
  await page.goto(`${kura}/albums/${album}`);
  const menu = page.getByRole("button", { name: "Album options" });

  await menu.click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  const dialog = page.getByRole("dialog", { name: "Rename album" });
  const name = dialog.getByLabel("Name");
  await expect(name).toHaveValue("Trip");
  // While composing a character, `Esc` is the input method's.
  await name.dispatchEvent("keydown", { key: "Escape", isComposing: true });
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(menu).toBeFocused();

  await menu.click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  await name.fill("beach");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toHaveText(
    "You already have an album with that name.",
  );
  await name.fill("Summer trip");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    "Summer trip",
  );

  await menu.click();
  await page.getByRole("menuitem", { name: "Delete album" }).click();
  const confirm = page.getByRole("alertdialog");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toBeHidden();
  await expect(menu).toBeFocused();
  await menu.click();
  await page.getByRole("menuitem", { name: "Delete album" }).click();
  await expect(confirm).toContainText("Delete «Summer trip»?");
  await expect(confirm).toContainText(
    "The photos are not deleted, only the album",
  );
  await confirm.getByRole("button", { name: "Delete album" }).click();
  await expect(page).toHaveURL(`${kura}/albums`);
  await expect(page.getByRole("heading", { name: "Beach" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Summer trip" })).toHaveCount(
    0,
  );
  expect(await ids(page, `${kura}/api/v1/timeline/buckets`)).toEqual([asset]);
});

test("an album that does not exist, or goes, is not found", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.goto(`${kura}/albums/0193d9a0-0000-7000-8000-000000000000`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  // Inside the app, with its navigation.
  await expect(page.getByRole("navigation", { name: "Main" })).toBeVisible();

  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Trip");
  const [asset] = await upload(page, kura, ["a.jpg"]);
  await bulk(page, kura, { action: "album_add", album, ids: [asset] });
  await expect(thumbnails(page)).toHaveCount(1);
  await expect(header(page)).toContainText("1 item");
  const answer = await page.request.patch(`${kura}/api/v1/albums/${album}`, {
    headers: { origin: kura },
    data: { name: "Renamed elsewhere" },
  });
  expect(answer.status()).toBe(204);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    "Renamed elsewhere",
  );
  const deleted = await page.request.delete(`${kura}/api/v1/albums/${album}`, {
    headers: { origin: kura },
  });
  expect(deleted.status()).toBe(204);
  await expect(page.getByText("Nothing here")).toBeVisible();
});
