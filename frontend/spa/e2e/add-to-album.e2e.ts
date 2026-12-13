import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, photos, signIn, test } from "./instance";
import { gate } from "./library";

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
  await expect(thumbnails(page)).toHaveCount(names.length);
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

/** The ids in the album named `name`, in no particular order. */
async function albumIds(page: Page, url: string, name: string) {
  const answer = await page.request.get(`${url}/api/v1/albums`);
  const album = (await answer.json()).items.find(
    (item: { name: string }) => item.name === name,
  );
  expect(album, name).toBeDefined();
  return new Set(
    await ids(page, `${url}/api/v1/timeline/buckets?album=${album.id}`),
  );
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

async function select(page: Page, ...assets: string[]) {
  for (const id of assets) {
    await cell(page, id).hover();
    await cell(page, id)
      .locator("..")
      .getByRole("button", { name: /^Select / })
      .click();
  }
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

function dialog(page: Page) {
  return page.getByRole("dialog", { name: "Add to album" });
}

function search(page: Page) {
  return dialog(page).getByRole("textbox", { name: "Find or create an album" });
}

/** The albums the dialog lists, by name. */
function listed(page: Page) {
  return dialog(page).getByRole("list", { name: "Albums" }).getByRole("button");
}

function header(page: Page) {
  return page.locator("main p").filter({ hasText: /\d items?\b/ });
}

test("from the bar, the dialog finds an album or creates one from the name typed, and the selection stays", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first, second, third] = await upload(page, kura, [
    "a.jpg",
    "b.jpg",
    "c.jpg",
  ]);
  await createAlbum(page, kura, "Beach");
  await createAlbum(page, kura, "Mountains");
  await select(page, first, second);
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await expect(search(page)).toBeFocused();
  // Last changed first.
  await expect(listed(page)).toHaveText([/^Mountains/, /^Beach/]);
  // No separate button to create one.
  await expect(
    dialog(page).getByRole("button", { name: /^Create/ }),
  ).toHaveCount(0);

  await search(page).fill("BEA");
  await expect(listed(page)).toHaveText([/^Beach/]);
  await expect(
    dialog(page).getByRole("button", { name: "Create «BEA»" }),
  ).toBeVisible();
  // A name an album has, in any case, offers no other.
  await search(page).fill("beach");
  await expect(
    dialog(page).getByRole("button", { name: /^Create/ }),
  ).toHaveCount(0);
  await search(page).fill("Summer trip");
  await expect(listed(page)).toHaveCount(0);
  await search(page).press("Enter");
  await expect(dialog(page)).toBeHidden();
  await expect(bar(page)).toContainText("2 selected");
  const notice = page.getByRole("link", { name: "Added to «Summer trip»" });
  // It stays while pointed at, and goes after a few seconds.
  await notice.hover();
  expect(await albumIds(page, kura, "Summer trip")).toEqual(
    new Set([first, second]),
  );
  await page.waitForTimeout(6000);
  await expect(notice).toBeVisible();
  await page.mouse.move(0, 0);
  await expect(notice).toBeHidden({ timeout: 10_000 });
  await expect(bar(page)).toContainText("2 selected");

  // An existing album, chosen from the list.
  await select(page, third);
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await expect(search(page)).toHaveValue("");
  await expect(listed(page)).toHaveText([
    /^Summer trip/,
    /^Mountains/,
    /^Beach/,
  ]);
  await search(page).fill("beach");
  await search(page).press("Enter");
  // Once the photos are added, the button can take the focus back.
  await expect(
    bar(page).getByRole("button", { name: "Add to album" }),
  ).toBeFocused();
  await expect(bar(page)).toContainText("3 selected");
  await expect(thumbnails(page)).toHaveCount(3);
  const added = page.getByRole("link", { name: "Added to «Beach»" });
  await added.hover();
  expect(await albumIds(page, kura, "Beach")).toEqual(
    new Set([first, second, third]),
  );
  await added.click();
  await expect(page).toHaveURL(/\/albums\/[0-9a-f-]{36}$/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Beach");
  await expect(header(page)).toContainText("3 items");
});

test("with no albums the field creates the first, a taken name says so, and the trash adds nothing", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first, second] = await upload(page, kura, ["a.jpg", "b.jpg"]);
  await select(page, first);
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await expect(dialog(page)).toContainText("Type a name to create an album");
  await search(page).fill("Trip");
  await dialog(page).getByRole("button", { name: "Create «Trip»" }).click();
  await expect(
    page.getByRole("link", { name: "Added to «Trip»" }),
  ).toBeVisible();
  expect(await albumIds(page, kura, "Trip")).toEqual(new Set([first]));

  // Taken, with a list that does not show it yet.
  await page.route("**/api/v1/albums", (route) =>
    route.request().method() === "GET"
      ? route.fulfill({ json: { items: [] } })
      : route.fallback(),
  );
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await expect(dialog(page)).toContainText("Type a name to create an album");
  await search(page).fill("trip");
  await search(page).press("Enter");
  await expect(dialog(page).getByRole("alert")).toHaveText(
    "You already have an album with that name.",
  );
  await page.unroute("**/api/v1/albums");
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  await expect(dialog(page)).toBeHidden();

  await bulk(page, kura, { action: "trash", ids: [second] });
  await page.getByRole("link", { name: "Trash" }).click();
  await expect(thumbnails(page)).toHaveCount(1);
  await select(page, second);
  await expect(
    bar(page).getByRole("button", { name: "Restore" }),
  ).toBeVisible();
  await expect(
    bar(page).getByRole("button", { name: "Add to album" }),
  ).toHaveCount(0);
});

test("closed while it creates the album, it adds nothing", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first] = await upload(page, kura, ["a.jpg"]);
  await select(page, first);
  const button = bar(page).getByRole("button", { name: "Add to album" });
  for (const [name, close] of [
    ["Trip", () => page.keyboard.press("Escape")],
    [
      "Beach",
      () => dialog(page).getByRole("button", { name: "Cancel" }).click(),
    ],
  ] as const) {
    const { held, release } = gate();
    await page.route("**/api/v1/albums", async (route) => {
      if (route.request().method() === "POST") {
        await held;
      }
      await route.fallback();
    });
    await button.click();
    await search(page).fill(name);
    await dialog(page)
      .getByRole("button", { name: `Create «${name}»` })
      .click();
    await expect(search(page)).not.toBeEditable();
    await close();
    await expect(dialog(page)).toBeHidden();
    await expect(button).toBeFocused();
    const created = page.waitForResponse(
      (answer) => answer.request().method() === "POST",
    );
    release();
    await created;
    // Long enough for what must not happen.
    await page.waitForTimeout(500);
    await expect(page.getByRole("link", { name: /^Added to/ })).toHaveCount(0);
    expect(await albumIds(page, kura, name)).toEqual(new Set());
    await page.unroute("**/api/v1/albums");
  }
});

test("a new album is offered only once the list says none has the name", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first] = await upload(page, kura, ["a.jpg"]);
  await createAlbum(page, kura, "Trip");
  const { held, release } = gate();
  await page.route("**/api/v1/albums", async (route) => {
    await held;
    await route.fallback();
  });
  await select(page, first);
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await search(page).fill("trip");
  await expect(dialog(page).getByRole("status")).toBeVisible();
  const create = dialog(page).getByRole("button", { name: /^Create/ });
  await expect(create).toHaveCount(0);
  release();
  await expect(listed(page)).toHaveText([/^Trip/]);
  await expect(create).toHaveCount(0);
});

test("a failed add says why and keeps the selection", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first, second] = await upload(page, kura, ["a.jpg", "b.jpg"]);
  await createAlbum(page, kura, "Trip");
  await page.route("**/api/v1/assets/bulk", (route) =>
    route.fulfill({ status: 500 }),
  );
  await select(page, first, second);
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  await listed(page).filter({ hasText: "Trip" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "Something went wrong. Try again.",
  );
  await expect(page.getByRole("link", { name: /^Added to/ })).toHaveCount(0);
  await expect(bar(page)).toContainText("2 selected");
  expect(await albumIds(page, kura, "Trip")).toEqual(new Set());
});

test("from the viewer, the photo goes into an album and stays open", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const [first] = await upload(page, kura, ["a.jpg", "b.jpg"]);
  await cell(page, first).click();
  await expect(viewer(page)).toBeVisible();
  await viewer(page).getByRole("button", { name: "Add to album" }).click();
  // Esc closes the dialog, not the viewer.
  await expect(search(page)).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toBeHidden();
  await expect(viewer(page)).toBeVisible();
  await expect(
    viewer(page).getByRole("button", { name: "Add to album" }),
  ).toBeFocused();

  await viewer(page).getByRole("button", { name: "Add to album" }).click();
  // Typed over the viewer, the space and the arrows stay in the field.
  await search(page).pressSequentially("Summer tri");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.type("p");
  await expect(search(page)).toHaveValue("Summer trip");
  await expect(
    dialog(page).getByRole("button", { name: "Create «Summer trip»" }),
  ).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(dialog(page)).toBeHidden();
  await expect(page).toHaveURL(`${kura}/photos/${first}`);
  await expect(
    viewer(page).getByRole("link", { name: "Added to «Summer trip»" }),
  ).toBeVisible();
  expect(await albumIds(page, kura, "Summer trip")).toEqual(new Set([first]));
  // Only the timeline's viewer has no removing.
  await expect(
    viewer(page).getByRole("button", { name: "Remove from album" }),
  ).toHaveCount(0);
});

test("removing from an album takes assets out of it, not out of the library", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const all = await upload(page, kura, ["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await bulk(page, kura, { action: "album_add", album, ids: all });
  await page.goto(`${kura}/albums/${album}`);
  await expect(thumbnails(page)).toHaveCount(4);
  const [first, second, third, fourth] = await ids(
    page,
    `${kura}/api/v1/timeline/buckets?album=${album}`,
  );

  await select(page, first ?? "", second ?? "");
  await bar(page).getByRole("button", { name: "Remove from album" }).click();
  await expect(bar(page)).toHaveCount(0);
  await expect(thumbnails(page)).toHaveCount(2);
  await expect(header(page)).toContainText("2 items");

  // The viewer goes on to the next one.
  await cell(page, third ?? "").click();
  await viewer(page).getByRole("button", { name: "Remove from album" }).click();
  await expect(page).toHaveURL(`${kura}/albums/${album}/photos/${fourth}`);
  await expect(header(page)).toContainText("1 item");
  await page.keyboard.press("Escape");
  await expect(thumbnails(page)).toHaveCount(1);
  expect(new Set(await ids(page, `${kura}/api/v1/timeline/buckets`))).toEqual(
    new Set(all),
  );
});
