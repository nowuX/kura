import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, photos, signIn, test } from "./instance";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

/** Photos unlike any other: what follows a JPEG's end is not read. */
async function photoFiles(names: string[]) {
  const plain = await readFile(PLAIN);
  return names.map((name) => ({
    name,
    mimeType: "image/jpeg",
    buffer: Buffer.concat([plain, Buffer.from(name)]),
  }));
}

async function open(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
}

async function upload(page: Page, names: string[]) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(await photoFiles(names));
  await expect(panel(page)).toContainText(`Uploaded: ${names.length}`);
}

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}

function sidebar(page: Page) {
  return page.getByRole("navigation", { name: "Main" });
}

/** The ids of a grid, the timeline without `view`, in its order. */
async function timelineIds(
  page: Page,
  url: string,
  view?: string,
): Promise<string[]> {
  const query = view ? `?view=${view}` : "";
  const months = await page.request.get(
    `${url}/api/v1/timeline/buckets${query}`,
  );
  const ids: string[] = [];
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${url}/api/v1/timeline/buckets/${month}${query}`,
    );
    for (const { id } of (await answer.json()).items) {
      ids.push(id);
    }
  }
  return ids;
}

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

async function bulk(page: Page, url: string, action: string, ids: string[]) {
  const answer = await page.request.post(`${url}/api/v1/assets/bulk`, {
    headers: { origin: url },
    data: { action, ids },
  });
  expect(answer.status()).toBe(204);
}

/** Drops files on the page as if dragged from outside it. */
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

test("each library view starts empty and says what it is for", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const views = [
    ["Favorites", "/favorites", "Mark photos with ♡ to see them here"],
    ["Recently added", "/recent", "No photos yet"],
    [
      "Archive",
      "/archive",
      "Archived photos stay out of the timeline but remain in their albums",
    ],
    ["Trash", "/trash", "The trash is empty"],
  ] as const;
  for (const [name, path, empty] of views) {
    const link = sidebar(page).getByRole("link", { name, exact: true });
    await link.click();
    await expect(page).toHaveURL(`${kura}${path}`);
    await expect(link).toHaveAttribute("aria-current", "page");
    await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
    await expect(page.getByText(empty)).toBeVisible();
  }
  await expect(
    page.getByText("Items are deleted forever after 30 days"),
  ).toBeVisible();
});

test("each view shows its own assets, and they leave it as they change", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await upload(page, ["a.jpg", "b.jpg", "c.jpg"]);
  await expect(thumbnails(page)).toHaveCount(3, { timeout: 20_000 });
  const [newest, middle, oldest] = await timelineIds(page, kura);
  await bulk(page, kura, "favorite", [newest ?? ""]);
  await bulk(page, kura, "archive", [middle ?? ""]);

  await page.goto(`${kura}/favorites`);
  await expect(thumbnails(page)).toHaveCount(1);
  await page.goto(`${kura}/archive`);
  await expect(thumbnails(page)).toHaveCount(1);
  await page.goto(`${kura}/recent`);
  await expect(
    page.getByRole("heading", { name: "Uploaded today" }),
  ).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(2);

  // Trashed elsewhere: the event takes it out of this view at once.
  await bulk(page, kura, "trash", [oldest ?? ""]);
  await expect(thumbnails(page)).toHaveCount(1);
  await page.goto(`${kura}/trash`);
  await expect(
    page.getByRole("heading", { name: "Deleted today" }),
  ).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(1);
  await expect(
    page.locator("main").getByText("30 days", { exact: true }),
  ).toBeVisible();

  await bulk(page, kura, "restore", [oldest ?? ""]);
  await expect(page.getByText("The trash is empty")).toBeVisible();
});

test("files dropped on a library view upload, but not on the trash", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.goto(`${kura}/trash`);
  await expect(page.getByText("The trash is empty")).toBeVisible();
  await drop(page, ["ignored.jpg"]);
  await expect(page.getByText("Drop the files to upload them")).toHaveCount(0);
  await expect(panel(page)).toHaveCount(0);

  await page.goto(`${kura}/favorites`);
  await expect(
    page.getByText("Mark photos with ♡ to see them here"),
  ).toBeVisible();
  await drop(page, ["dropped.jpg"]);
  await expect(panel(page)).toContainText("Uploaded: 1");
});

test("a view's viewer goes through that view only and closes to it", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await upload(page, ["a.jpg", "b.jpg", "c.jpg"]);
  await expect(thumbnails(page)).toHaveCount(3, { timeout: 20_000 });
  const [newest, , oldest] = await timelineIds(page, kura);
  await bulk(page, kura, "favorite", [newest ?? "", oldest ?? ""]);
  const [first, second] = await timelineIds(page, kura, "favorites");
  expect([first, second].sort()).toEqual([newest, oldest].sort());

  await page.goto(`${kura}/favorites`);
  await thumbnails(page).first().click();
  await expect(page).toHaveURL(`${kura}/favorites/photos/${first}`);
  await expect(page.getByRole("heading", { name: "Favorites" })).toBeAttached();
  const next = viewer(page).getByRole("button", { name: "Next photo" });
  await viewer(page).hover();
  await next.click();
  // Past the photo between them in the timeline, which is no favorite.
  await expect(page).toHaveURL(`${kura}/favorites/photos/${second}`);
  await expect(next).toHaveCount(0);
  // One "back" returns to the grid, however far the arrows went.
  await page.goBack();
  await expect(viewer(page)).toHaveCount(0);
  await expect(page).toHaveURL(`${kura}/favorites`);
  await expect(thumbnails(page)).toHaveCount(2);
});

test("a link opens a view's viewer, and the trash's has no download", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await upload(page, ["a.jpg", "b.jpg"]);
  await expect(thumbnails(page)).toHaveCount(2, { timeout: 20_000 });
  const [kept, trashed] = await timelineIds(page, kura);
  await bulk(page, kura, "trash", [trashed ?? ""]);

  await page.goto(`${kura}/trash/photos/${trashed}`);
  const image = viewer(page).locator('img[src*="/preview?v="]');
  await expect(image).toBeVisible();
  await expect(
    viewer(page).getByRole("button", { name: "Close" }),
  ).toBeVisible();
  await expect(
    viewer(page).getByRole("link", { name: "Download" }),
  ).toHaveCount(0);
  await viewer(page).getByRole("button", { name: "Close" }).click();
  await expect(page).toHaveURL(`${kura}/trash`);
  await expect(thumbnails(page)).toHaveCount(1);

  // Recently added finds its month from the upload, and has the download.
  await page.goto(`${kura}/recent/photos/${kept}`);
  await expect(image).toBeVisible();
  await expect(
    viewer(page).getByRole("link", { name: "Download" }),
  ).toBeAttached();

  // What is not in a view is not found there.
  for (const path of [
    `/trash/photos/${kept}`,
    `/archive/photos/${kept}`,
    `/favorites/photos/${kept}`,
    `/recent/photos/${trashed}`,
  ]) {
    await page.goto(`${kura}${path}`);
    await expect(page.getByText("Nothing here"), path).toBeVisible();
  }
  await viewer(page).getByRole("button", { name: "Close" }).click();
  await expect(page).toHaveURL(`${kura}/recent`);
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 800 } });

  test("the Library item lists its screens", async ({ page, kura }) => {
    await open(page, kura);
    const library = sidebar(page).getByRole("link", { name: "Library" });
    await library.click();
    await expect(page).toHaveURL(`${kura}/library`);
    await expect(
      sidebar(page).getByRole("link", { name: "Trash" }),
    ).toBeHidden();
    await page.locator("main").getByRole("link", { name: "Trash" }).click();
    await expect(page).toHaveURL(`${kura}/trash`);
    await expect(library).toHaveAttribute("aria-current", "page");
    await expect(page.getByText("The trash is empty")).toBeVisible();
  });
});
