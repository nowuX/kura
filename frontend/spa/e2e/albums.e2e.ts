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

function navigation(page: Page) {
  return page.getByRole("navigation", { name: "Main" });
}

function dialog(page: Page) {
  return page.getByRole("dialog", { name: "Create album" });
}

function card(page: Page, name: string) {
  return page
    .getByRole("main")
    .getByRole("link")
    .filter({ has: page.getByRole("heading", { name, exact: true }) });
}

/** Creates an album as another device would, returning its id. */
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

/** Uploads a photo with the upload button, returning its id. */
async function uploadPhoto(page: Page, url: string): Promise<string> {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles({
    name: "a.jpg",
    mimeType: "image/jpeg",
    buffer: await readFile(PLAIN),
  });
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    "Uploaded: 1",
  );
  const months = await page.request.get(`${url}/api/v1/timeline/buckets`);
  const [{ month }] = (await months.json()).items;
  const assets = await page.request.get(
    `${url}/api/v1/timeline/buckets/${month}`,
  );
  return (await assets.json()).items[0].id;
}

test("the album list starts empty, and a created album is a card in it", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const link = navigation(page).getByRole("link", { name: "Albums" });
  await link.click();
  await expect(page).toHaveURL(`${kura}/albums`);
  await expect(link).toHaveAttribute("aria-current", "page");
  await expect(
    page.getByRole("heading", { level: 1, name: "Albums" }),
  ).toBeVisible();
  await expect(page.getByText("No albums yet")).toBeVisible();
  await expect(
    page.getByText("or select photos in the timeline and choose Add to album"),
  ).toBeVisible();

  await page.getByRole("button", { name: "Create album" }).click();
  const name = dialog(page).getByLabel("Name");
  await expect(name).toBeFocused();
  await name.fill("Trip");
  await dialog(page)
    .getByRole("button", { name: "Create", exact: true })
    .click();
  await expect(dialog(page)).toBeHidden();
  // It opens the new album.
  await expect(page).toHaveURL(/\/albums\/[0-9a-f-]{36}$/);
  await page.goBack();
  await expect(card(page, "Trip")).toContainText("0 items");
  await expect(card(page, "Trip").locator("img")).toHaveCount(0);
  await expect(page.getByText("No albums yet")).toBeHidden();
});

test("the create dialog marks the name errors of the server", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums`);
  await page.getByRole("button", { name: "Create album" }).click();
  const name = dialog(page).getByLabel("Name");
  const create = dialog(page).getByRole("button", {
    name: "Create",
    exact: true,
  });
  for (const [typed, message] of [
    ["  TRIP ", "You already have an album with that name."],
    [" ‮x", "The album name is empty or has characters that are not allowed."],
    ["a".repeat(201), "The album name is too long."],
  ] as const) {
    await name.fill(typed);
    await create.click();
    await expect(name).toHaveAttribute("aria-invalid", "true");
    await expect(dialog(page).getByRole("alert")).toHaveText(message);
  }
  // Closing forgets the error.
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("button", { name: "Create album" }).click();
  await expect(dialog(page).getByLabel("Name")).toHaveAttribute(
    "aria-invalid",
    "false",
  );
  await expect(dialog(page).getByRole("alert")).toHaveCount(0);
});

test("closed while it creates, the create dialog does not open the album", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.goto(`${kura}/albums`);
  const { held, release } = gate();
  await page.route("**/api/v1/albums", async (route) => {
    if (route.request().method() === "POST") {
      await held;
    }
    await route.fallback();
  });
  await page.getByRole("button", { name: "Create album" }).click();
  await dialog(page).getByLabel("Name").fill("Trip");
  const create = dialog(page).getByRole("button", {
    name: "Create",
    exact: true,
  });
  await create.click();
  await expect(create).toBeDisabled();
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  await expect(dialog(page)).toBeHidden();
  release();
  await expect(card(page, "Trip")).toBeVisible();
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(`${kura}/albums`);
});

test("cards follow other devices and the changes of their assets", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.goto(`${kura}/albums`);
  await expect(page.getByText("No albums yet")).toBeVisible();
  const trip = await createAlbum(page, kura, "Trip");
  await expect(card(page, "Trip")).toContainText("0 items");
  await createAlbum(page, kura, "Beach");
  const names = page.getByRole("main").getByRole("link").getByRole("heading");
  await expect(names).toHaveText(["Beach", "Trip"]);

  const asset = await uploadPhoto(page, kura);
  await bulk(page, kura, { action: "album_add", album: trip, ids: [asset] });
  await expect(names).toHaveText(["Trip", "Beach"]);
  await expect(card(page, "Trip")).toContainText(/1 item · \w/);
  const cover = card(page, "Trip").locator(
    `img[src^="/api/v1/assets/${asset}/thumb?v="]`,
  );
  await expect(cover).not.toHaveJSProperty("naturalWidth", 0);
  const box = await cover.boundingBox();
  expect(box?.width).toBeCloseTo(box?.height ?? 0, 0);

  await bulk(page, kura, { action: "trash", ids: [asset] });
  await expect(card(page, "Trip")).toContainText("0 items");
  await expect(card(page, "Trip").locator("img")).toHaveCount(0);
  await expect(names).toHaveText(["Trip", "Beach"]);
  await bulk(page, kura, { action: "restore", ids: [asset] });
  await expect(cover).toBeVisible();
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 800 } });

  test("Albums is in the bottom bar, and cards go two to a row", async ({
    page,
    kura,
  }) => {
    await open(page, kura);
    for (const name of ["One", "Two", "Three"]) {
      await createAlbum(page, kura, name);
    }
    await navigation(page).getByRole("link", { name: "Albums" }).click();
    await expect(page).toHaveURL(`${kura}/albums`);
    const [three, two, one] = await Promise.all(
      ["Three", "Two", "One"].map(async (name) => {
        await expect(card(page, name)).toBeVisible();
        return card(page, name).boundingBox();
      }),
    );
    expect(two?.y).toBe(three?.y);
    expect(two?.x).toBeGreaterThan(three?.x ?? 0);
    expect(one?.y).toBeGreaterThan(three?.y ?? 0);
  });
});
