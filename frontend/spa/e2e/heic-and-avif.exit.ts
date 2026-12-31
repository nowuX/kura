// The exit tests of 0.7 (design/roadmap.md), against the Compose stack.

import { join } from "node:path";
import type { Page } from "@playwright/test";
import { setUpOwner, test } from "./compose";
import { expect } from "./instance";
import { thumbnails } from "./library";

const CORPUS = join(
  import.meta.dirname,
  "../../../backend/common/tests/corpus",
);

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

async function choose(page: Page, ...paths: string[]) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(paths.map((path) => join(CORPUS, path)));
}

test("an iPhone HEIC and an AVIF show their thumbnails and EXIF dates", async ({
  page,
  stack,
}) => {
  await setUpOwner(page, stack);
  await choose(page, "heif/apple-iphone-15-pro.heic", "heif/full-exif.avif");
  await expect(panel(page)).toContainText("Uploaded: 2");
  await expect(
    page.getByRole("heading", { name: "Sat, Jun 15, 2024" }),
  ).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(2, { timeout: 20_000 });
  for (const thumbnail of await thumbnails(page).all()) {
    await expect(thumbnail).not.toHaveJSProperty("naturalWidth", 0);
  }
  await panel(page).getByRole("button", { name: "Close" }).click();

  // In the viewer: the HEIC, the newer one, upright as the phone showed it, then
  // the AVIF.
  await thumbnails(page).first().click();
  const preview = page
    .getByRole("dialog", { name: "Photo viewer" })
    .locator('[aria-hidden="false"] img[src*="/preview?v="]');
  await expect(preview).toHaveJSProperty("naturalWidth", 1536);
  await expect(preview).toHaveJSProperty("naturalHeight", 2048);
  await page.keyboard.press("ArrowRight");
  await expect(preview).toHaveJSProperty("naturalWidth", 64);
  await expect(preview).toHaveJSProperty("naturalHeight", 48);
});

test("a HEIC whose grid exceeds the pixel cap is rejected, and the web says why", async ({
  page,
  stack,
}) => {
  await setUpOwner(page, stack);
  const answer = page.waitForResponse(
    (response) => new URL(response.url()).pathname === "/api/v1/assets",
  );
  await choose(page, "refused/grid-over-the-pixel-cap.heic");
  expect((await answer).status()).toBe(413);
  await expect(panel(page)).toContainText("Resolution too large: 1");
  await expect(panel(page)).not.toContainText("Uploaded");
  await expect(thumbnails(page)).toHaveCount(0);
});
