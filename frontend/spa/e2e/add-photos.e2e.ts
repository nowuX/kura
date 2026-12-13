import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import { gate, mockLibrary, openTimeline, thumbnails } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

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

/**
 * Drops files on the page as if dragged from outside it, each a photo unlike
 * any other but one of the same name.
 */
async function drop(page: Page, names: string[]) {
  const bytes = [...(await readFile(PLAIN))];
  await page.evaluate(
    `(() => {
      const transfer = new DataTransfer();
      for (const name of ${JSON.stringify(names)}) {
        const bytes = new Uint8Array(${JSON.stringify(bytes)});
        transfer.items.add(new File([bytes, name], name, { type: "image/jpeg" }));
      }
      const tell = (type) => document.querySelector("main").dispatchEvent(
        new DragEvent(type, { dataTransfer: transfer, bubbles: true, cancelable: true }),
      );
      tell("dragover");
      tell("drop");
    })()`,
  );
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

function cell(page: Page, id: string) {
  return page.locator(`main a[href$="/photos/${id}"]`);
}

function check(page: Page, id: string) {
  return cell(page, id)
    .locator("..")
    .getByRole("button", { name: /^Select / });
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

function add(page: Page) {
  return bar(page).getByRole("button", { name: "Add", exact: true });
}

function header(page: Page) {
  return page.locator("main p").filter({ hasText: /\d items?\b/ });
}

test("Add photos selects from the timeline with a click, a key or a range, and adds them", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const [first, second, third, fourth] = await upload(page, kura, [
    "a.jpg",
    "b.jpg",
    "c.jpg",
    "d.jpg",
  ]);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums`);
  await page.getByRole("link", { name: /Trip/ }).click();
  await page.getByRole("link", { name: "Add photos" }).click();
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  await expect(
    bar(page).getByRole("heading", { name: "Add to «Trip»" }),
  ).toBeVisible();
  await expect(bar(page)).toContainText("0 selected");
  await expect(add(page)).toBeDisabled();
  // Every check shows, nothing selected yet.
  await expect(check(page, fourth)).toBeVisible();

  // A click selects instead of opening the viewer, and again deselects.
  await cell(page, first).click();
  await expect(check(page, first)).toHaveAttribute("aria-pressed", "true");
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  await cell(page, second).click();
  await cell(page, second).click();
  await expect(check(page, second)).toHaveAttribute("aria-pressed", "false");
  await expect(bar(page)).toContainText("1 selected");
  // So does Enter.
  await cell(page, second).focus();
  await page.keyboard.press("Enter");
  await expect(check(page, second)).toHaveAttribute("aria-pressed", "true");
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  // Shift + click, a range.
  await cell(page, fourth).click({ modifiers: ["Shift"] });
  await expect(bar(page)).toContainText("4 selected");
  await cell(page, third).click();
  await expect(bar(page)).toContainText("3 selected");
  // No trash here.
  await page.keyboard.press("Delete");
  await expect(bar(page)).toContainText("3 selected");

  await add(page).click();
  await expect(page).toHaveURL(`${kura}/albums/${album}`);
  await expect(header(page)).toContainText("3 items");
  await expect(thumbnails(page)).toHaveCount(3);
  expect(
    new Set(await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`)),
  ).toEqual(new Set([first, second, fourth]));
  // It went back, so back leaves the album.
  await page.goBack();
  await expect(page).toHaveURL(`${kura}/albums`);
});

test("Cancel and Esc return with no change, from a link too", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const [first] = await upload(page, kura, ["a.jpg", "b.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();

  await page.getByRole("link", { name: "Add photos" }).click();
  await cell(page, first).click();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();

  // Opened from a link, it returns to the album all the same.
  await page.goto(`${kura}/albums/${album}/add`);
  await cell(page, first).click();
  await bar(page).getByRole("button", { name: "Cancel" }).click();
  await expect(page).toHaveURL(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();
  expect(
    await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`),
  ).toEqual([]);

  await page.goto(`${kura}/albums/0193d9a0-0000-7000-8000-000000000000/add`);
  await expect(page.getByText("Nothing here")).toBeVisible();
});

test("files dropped on Add photos go into its album, the selection kept", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const [first] = await upload(page, kura, ["a.jpg"]);
  await page
    .getByRole("region", { name: "Uploads" })
    .getByRole("button", { name: "Close" })
    .click();
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}/add`);
  await cell(page, first).click();

  await drop(page, ["b.jpg"]);
  const panel = page.getByRole("region", { name: "Uploads" });
  await expect(panel).toContainText("Uploads finished");
  await expect(panel).toContainText("Uploaded: 1");
  await expect(thumbnails(page)).toHaveCount(2);
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  await expect(bar(page)).toContainText("1 selected");
  const [added] = await ids(
    page,
    `${kura}/api/v1/timeline/buckets?album=${album}`,
  );
  expect(added).not.toBe(first);
  expect(await ids(page, `${kura}/api/v1/timeline/buckets`)).toContain(added);
});

test("a big selection goes in batches, and a failed one stays selected", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 1500 }] });
  const sent: { album: string; count: number }[] = [];
  let failing = true;
  await page.route("**/api/v1/assets/bulk", async (route) => {
    const { album, ids } = route.request().postDataJSON();
    sent.push({ album, count: ids.length });
    const fails = failing && sent.length === 2;
    await route.fulfill({ status: fails ? 500 : 204 });
  });
  await openTimeline(page, kura);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}/add`);
  await cell(page, "2025-12-0").click();
  await expect(async () => {
    await page.evaluate("scrollTo(0, document.documentElement.scrollHeight)");
    await expect(cell(page, "2025-12-1499")).toBeVisible({ timeout: 500 });
  }).toPass();
  await cell(page, "2025-12-1499").click({ modifiers: ["Shift"] });
  await expect(bar(page)).toContainText("1500 selected");

  await add(page).click();
  await expect(page.getByRole("alert")).toHaveText(
    "Something went wrong. Try again.",
  );
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  await expect(bar(page)).toContainText("500 selected");

  failing = false;
  await add(page).click();
  await expect(page).toHaveURL(`${kura}/albums/${album}`);
  expect(sent).toEqual([
    { album, count: 1000 },
    { album, count: 500 },
    { album, count: 500 },
  ]);
});

test("leaving while it adds, the user is not taken to the album", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const [first] = await upload(page, kura, ["a.jpg"]);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}/add`);
  await cell(page, first).click();
  const { held, release } = gate();
  await page.route("**/api/v1/assets/bulk", async (route) => {
    await held;
    await route.fallback();
  });
  await add(page).click();
  await expect(add(page)).toBeDisabled();
  await page
    .getByRole("navigation", { name: "Main" })
    .getByRole("link", { name: "Favorites" })
    .click();
  await expect(page).toHaveURL(`${kura}/favorites`);
  // Back, the screen is another one, which the first must not close.
  await page.goBack();
  await expect(bar(page)).toContainText("0 selected");
  const answer = page.waitForResponse("**/api/v1/assets/bulk");
  release();
  await answer;
  // Long enough for what must not happen.
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(`${kura}/albums/${album}/add`);
  expect(
    await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`),
  ).toEqual([first]);
});
