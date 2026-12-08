import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import { mockLibrary, openTimeline, thumbnails } from "./library";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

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
  await expect(thumbnails(page)).toHaveCount(names.length, { timeout: 20_000 });
}

/** The checks of the grid, in its order. */
function checks(page: Page) {
  return page.locator("main").getByRole("button", { name: /^Select / });
}

function bar(page: Page) {
  return page.getByRole("region", { name: "Selection" });
}

/** Selects the assets at these places of the grid. */
async function select(page: Page, ...places: number[]) {
  for (const place of places) {
    await thumbnails(page).nth(place).hover();
    await checks(page).nth(place).click();
  }
}

test("each view's actions go through the selection bar", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await upload(page, ["a.jpg", "b.jpg", "c.jpg"]);
  await expect(bar(page)).toHaveCount(0);
  await select(page, 0);
  await expect(bar(page)).toContainText("1 selected");
  // Favoriting keeps the selection, and the button turns.
  await bar(page).getByRole("button", { name: "Favorite" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Unfavorite" }),
  ).toBeVisible();
  // One that is no favorite makes it favorite them all.
  await select(page, 1);
  await expect(bar(page)).toContainText("2 selected");
  await expect(bar(page).getByRole("link", { name: "Download" })).toHaveCount(
    0,
  );
  await bar(page).getByRole("button", { name: "Favorite" }).click();
  await expect(
    bar(page).getByRole("button", { name: "Unfavorite" }),
  ).toBeVisible();
  await expect(bar(page)).toContainText("2 selected");
  // Archiving takes them out of the timeline, and out of the selection.
  await bar(page).getByRole("button", { name: "Archive" }).click();
  await expect(bar(page)).toHaveCount(0);
  await expect(thumbnails(page)).toHaveCount(1);

  await page.getByRole("link", { name: "Archive" }).click();
  await expect(thumbnails(page)).toHaveCount(2);
  await select(page, 0);
  await expect(
    bar(page).getByRole("link", { name: "Download" }),
  ).toHaveAttribute("href", /\/original\?download$/);
  await bar(page).getByRole("button", { name: "Unarchive" }).click();
  await expect(thumbnails(page)).toHaveCount(1);
  await select(page, 0);
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(
    page.getByText(
      "Archived photos stay out of the timeline but remain in their albums",
    ),
  ).toBeVisible();

  await page.getByRole("link", { name: "Favorites" }).click();
  await expect(thumbnails(page)).toHaveCount(1);
  await select(page, 0);
  await bar(page)
    .getByRole("button", { name: "Remove from favorites" })
    .click();
  await expect(
    page.getByText("Mark photos with ♡ to see them here"),
  ).toBeVisible();

  await page.getByRole("link", { name: "Photos" }).click();
  await expect(thumbnails(page)).toHaveCount(2);
  await select(page, 0);
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(thumbnails(page)).toHaveCount(1);

  await page.getByRole("link", { name: "Trash" }).click();
  await expect(thumbnails(page)).toHaveCount(2);
  await select(page, 0, 1);
  await expect(bar(page).getByRole("button")).toHaveText([
    "",
    "Restore",
    "Delete permanently",
  ]);
  await bar(page).getByRole("button", { name: "Delete permanently" }).click();
  await expect(page.getByRole("alertdialog")).toContainText(
    "2 items will be deleted forever.",
  );
  await page.getByRole("button", { name: "Cancel" }).click();
  await checks(page).nth(1).click();
  await bar(page).getByRole("button", { name: "Restore" }).click();
  await expect(thumbnails(page)).toHaveCount(1);

  await select(page, 0);
  await bar(page).getByRole("button", { name: "Delete permanently" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("1 item will be deleted forever.");
  await expect(dialog).toContainText("This cannot be undone.");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(bar(page)).toContainText("1 selected");
  await bar(page).getByRole("button", { name: "Delete permanently" }).click();
  await dialog.getByRole("button", { name: "Delete permanently" }).click();
  await expect(page.getByText("The trash is empty")).toBeVisible();
  await page.getByRole("link", { name: "Photos" }).click();
  await expect(thumbnails(page)).toHaveCount(2);
});

test("a big selection goes in batches, and a failed one stays selected", async ({
  page,
  kura,
}) => {
  await mockLibrary(page, { months: [{ month: "2025-12", count: 1500 }] });
  const sent: number[] = [];
  let failing = true;
  await page.route("**/api/v1/assets/bulk", async (route) => {
    const { ids } = route.request().postDataJSON();
    sent.push(ids.length);
    const fails = failing && sent.length === 2;
    await route.fulfill({ status: fails ? 500 : 204 });
  });
  await openTimeline(page, kura);
  await select(page, 0);
  await expect(async () => {
    await page.evaluate("scrollTo(0, document.documentElement.scrollHeight)");
    await expect(
      page.locator('main a[href$="/photos/2025-12-1499"]'),
    ).toBeVisible({ timeout: 500 });
  }).toPass();
  await page
    .locator('main a[href$="/photos/2025-12-1499"]')
    .click({ modifiers: ["Shift"] });
  await expect(bar(page)).toContainText("1500 selected");

  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "Something went wrong. Try again.",
  );
  expect(sent).toEqual([1000, 500]);
  await expect(bar(page)).toContainText("500 selected");

  failing = false;
  await bar(page).getByRole("button", { name: "Move to trash" }).click();
  await expect(bar(page)).toHaveCount(0);
  await expect(page.getByRole("alert")).toBeEmpty();
  expect(sent).toEqual([1000, 500, 500]);
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 800 } });

  test("the bar shows only the icons, over the top bar", async ({
    page,
    kura,
  }) => {
    await mockLibrary(page, { months: [{ month: "2025-12", count: 6 }] });
    await openTimeline(page, kura);
    await select(page, 0);
    const trash = bar(page).getByRole("button", { name: "Move to trash" });
    await expect(trash).toBeVisible();
    expect((await trash.boundingBox())?.width).toBeLessThan(48);
    // Hidden under it, not only covered.
    await expect(
      page.getByRole("button", { name: "Upload", exact: true }),
    ).toBeHidden();
    await bar(page).getByRole("button", { name: "Clear selection" }).click();
    await expect(bar(page)).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Upload", exact: true }),
    ).toBeVisible();
  });
});
