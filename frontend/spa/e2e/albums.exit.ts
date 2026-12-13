// The exit tests of 0.4 (design/roadmap.md), against the Compose stack.

import { readFile } from "node:fs/promises";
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

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

async function closePanel(page: Page) {
  await expect(panel(page)).toContainText("Uploads finished");
  await panel(page).getByRole("button", { name: "Close" }).click();
}

/** The ids of a grid, the timeline without `query`, from its endpoints. */
async function ids(page: Page, { url }: Stack, query = "") {
  const months = await page.request.get(
    `${url}/api/v1/timeline/buckets${query}`,
  );
  const found = new Set<string>();
  for (const { month } of (await months.json()).items) {
    const answer = await page.request.get(
      `${url}/api/v1/timeline/buckets/${month}${query}`,
    );
    for (const { id } of (await answer.json()).items) {
      found.add(id);
    }
  }
  return found;
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

function header(page: Page) {
  return page.locator("main p").filter({ hasText: /\d items?\b/ });
}

test("an album made from the timeline takes dropped files, a duplicate too, and its assets outlive it", async ({
  page,
  stack,
}) => {
  test.slow();
  await setUpOwner(page, stack);
  await expect(page.getByText("No photos yet")).toBeVisible();
  await drop(page, ["a.jpg", "b.jpg"]);
  await expect(thumbnails(page)).toHaveCount(2, { timeout: 30_000 });
  await closePanel(page);

  // Created from the timeline, with the first photo in it.
  await thumbnails(page).first().hover();
  await page
    .locator("main")
    .getByRole("button", { name: /^Select / })
    .first()
    .click();
  await bar(page).getByRole("button", { name: "Add to album" }).click();
  const dialog = page.getByRole("dialog", { name: "Add to album" });
  await dialog
    .getByRole("textbox", { name: "Find or create an album" })
    .fill("Trip");
  await dialog.getByRole("button", { name: "Create «Trip»" }).click();
  await page.getByRole("link", { name: "Added to «Trip»" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Trip");
  await expect(header(page)).toContainText("1 item");
  await expect(thumbnails(page)).toHaveCount(1);
  const album = page.url().split("/").at(-1);

  // A new file and both already present: the one outside the album joins it.
  await drop(page, ["a.jpg", "b.jpg", "c.jpg"]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(panel(page)).toContainText(
    "Already present (added to album): 2",
  );
  await expect(header(page)).toContainText("3 items");
  await expect(thumbnails(page)).toHaveCount(3, { timeout: 30_000 });
  await closePanel(page);
  const library = await ids(page, stack);
  expect(library.size).toBe(3);
  expect(await ids(page, stack, `?album=${album}`)).toEqual(library);

  await page.getByRole("button", { name: "Album options" }).click();
  await page.getByRole("menuitem", { name: "Delete album" }).click();
  await page
    .getByRole("alertdialog")
    .getByRole("button", { name: "Delete album" })
    .click();
  await expect(page).toHaveURL(`${stack.url}/albums`);
  await expect(page.getByText("No albums yet")).toBeVisible();
  expect(await ids(page, stack)).toEqual(library);
  await page
    .getByRole("navigation", { name: "Main" })
    .getByRole("link", { name: "Photos" })
    .click();
  await expect(thumbnails(page)).toHaveCount(3);
});
