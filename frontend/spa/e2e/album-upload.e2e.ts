import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import { openTimeline, thumbnails } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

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

/** Chooses files with the upload button, as `drop` makes them. */
async function choose(page: Page, names: string[]) {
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

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

async function closePanel(page: Page) {
  await expect(panel(page)).toContainText("Uploads finished");
  await panel(page).getByRole("button", { name: "Close" }).click();
}

/** The ids of a grid, from its endpoints. */
async function ids(page: Page, buckets: string): Promise<Set<string>> {
  const [path, query = ""] = buckets.split("?");
  const months = await page.request.get(buckets);
  const found = new Set<string>();
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${path}/${month}${query && `?${query}`}`,
    );
    for (const { id } of (await answer.json()).items) {
      found.add(id);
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

function header(page: Page) {
  return page.locator("main p").filter({ hasText: /\d items?\b/ });
}

test("files dropped or chosen on an album go into it, a duplicate too", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await expect(page.getByText("No photos yet")).toBeVisible();
  await drop(page, ["a.jpg"]);
  await expect(thumbnails(page)).toHaveCount(1);
  await closePanel(page);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();

  await drop(page, ["a.jpg", "b.jpg"]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(panel(page)).toContainText(
    "Already present (added to album): 1",
  );
  await expect(header(page)).toContainText("2 items");
  await expect(thumbnails(page)).toHaveCount(2);
  await closePanel(page);

  await choose(page, ["c.jpg"]);
  await expect(header(page)).toContainText("3 items");
  await closePanel(page);
  const timeline = await ids(page, `${kura}/api/v1/timeline/buckets`);
  expect(timeline.size).toBe(3);
  expect(
    await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`),
  ).toEqual(timeline);

  // Elsewhere they go into no album.
  await page.goto(`${kura}/`);
  await expect(thumbnails(page)).toHaveCount(3);
  await drop(page, ["d.jpg"]);
  await expect(thumbnails(page)).toHaveCount(4);
  await closePanel(page);
  expect(
    (await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`)).size,
  ).toBe(3);
});

test("a duplicate in the trash goes into the album only once restored", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await expect(page.getByText("No photos yet")).toBeVisible();
  await drop(page, ["a.jpg"]);
  await expect(thumbnails(page)).toHaveCount(1);
  await closePanel(page);
  const [trashed = ""] = await ids(page, `${kura}/api/v1/timeline/buckets`);
  const answer = await page.request.post(`${kura}/api/v1/assets/bulk`, {
    headers: { origin: kura },
    data: { action: "trash", ids: [trashed] },
  });
  expect(answer.status()).toBe(204);
  const album = await createAlbum(page, kura, "Trip");
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();

  await drop(page, ["a.jpg"]);
  await expect(panel(page)).toContainText("In the trash: 1");
  await expect(page.getByText("This album is empty")).toBeVisible();
  await panel(page).getByRole("button", { name: "Restore a.jpg" }).click();
  await expect(panel(page)).toContainText(
    "Already present (added to album): 1",
  );
  await expect(header(page)).toContainText("1 item");
  expect(
    await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`),
  ).toEqual(new Set([trashed]));
});

test("files the album refuses are uploaded but not added", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const album = await createAlbum(page, kura, "Trip");
  await page.route("**/api/v1/assets/bulk", (route) =>
    route.fulfill({ status: 404 }),
  );
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();
  await drop(page, ["a.jpg", "b.jpg"]);
  await expect(panel(page)).toContainText("Uploads finished");
  await expect(panel(page)).toContainText("Uploaded: 2");
  await expect(panel(page)).toContainText(
    "Uploaded but not added to the album: 2",
  );
  expect(
    (await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`)).size,
  ).toBe(0);
});

test("the album is fixed when the files are queued, even if the page is left", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  const album = await createAlbum(page, kura, "Trip");
  // Held until the album page is left.
  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(/\/api\/v1\/assets\?/, async (route) => {
    await held;
    await route.continue();
  });
  await page.goto(`${kura}/albums/${album}`);
  await expect(page.getByText("This album is empty")).toBeVisible();
  await drop(page, ["a.jpg"]);
  await expect(panel(page)).toContainText("Uploading");
  await page
    .getByRole("navigation", { name: "Main" })
    .getByRole("link", {
      name: "Photos",
    })
    .click();
  await expect(page).toHaveURL(`${kura}/`);
  release();
  await expect(thumbnails(page)).toHaveCount(1);
  await expect(panel(page)).toContainText("Uploads finished");
  expect(
    (await ids(page, `${kura}/api/v1/timeline/buckets?album=${album}`)).size,
  ).toBe(1);
});
