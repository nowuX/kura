// The Profile C exit test of 0.6 (design/roadmap.md), against the Compose stack.

import { join } from "node:path";
import { setUpOwner, test } from "./compose";
import { expect, logOut, photos, signIn } from "./instance";
import { thumbnails, upload } from "./library";

const PHOTO = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/full-exif.jpg",
);

test.use({ isProfileC: true });

test("over plain HTTP, two addresses of the network with a session each", async ({
  page,
  context,
  stack,
}) => {
  const { url, lanUrl } = stack;
  await setUpOwner(page, stack);
  expect(await page.evaluate("isSecureContext")).toBe(false);
  await logOut(page);
  await expect(page).toHaveURL(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();

  // The same browser is nobody at the other address until it signs in there.
  const home = await context.newPage();
  await home.goto(`${lanUrl}`);
  await expect(home).toHaveURL(`${lanUrl}/login?next=%2F`);
  await signIn(home);
  await expect(photos(home)).toBeAttached();

  await upload(home, PHOTO);
  await expect(thumbnails(home)).toHaveCount(1, { timeout: 20_000 });
  // Live events bring it to the page that uploaded nothing.
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
  await expect(thumbnails(page)).not.toHaveJSProperty("naturalWidth", 0);

  await thumbnails(page).click();
  const viewer = page.getByRole("dialog", { name: "Photo viewer" });
  const preview = viewer.locator('img[src*="/preview?v="]');
  await expect(preview).toBeVisible();
  await expect(preview).not.toHaveJSProperty("naturalWidth", 0);
  await page.keyboard.press("Escape");
  await expect(viewer).toHaveCount(0);

  await logOut(page);
  await expect(page).toHaveURL(`${url}/login`);
  const statuses = [url, lanUrl].map(async (address) =>
    (await page.request.get(`${address}/api/v1/me`)).status(),
  );
  expect(await Promise.all(statuses)).toEqual([401, 200]);
});
