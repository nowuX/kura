// The exit tests of 0.1 (design/roadmap.md), against the Compose stack.

import { copyFile, mkdtemp, rm, utimes } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { type Stack, test } from "./compose";
import { expect, logOut, OWNER, photos, signIn } from "./instance";
import { thumbnails } from "./library";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);

async function setUp(page: Page, { url, setupCode }: Stack) {
  await page.goto(url);
  await expect(page).toHaveURL(`${url}/setup`);
  await page.getByLabel("Setup code").fill(setupCode);
  await page.getByLabel("User name").fill(OWNER.name);
  await page.getByLabel("Password", { exact: true }).fill(OWNER.password);
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(photos(page)).toBeAttached();
}

async function upload(page: Page, path: string) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(path);
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    "Uploaded: 1",
  );
}

test("from the setup to a photo in the viewer", async ({ page, stack }) => {
  await setUp(page, stack);
  await logOut(page);
  await expect(page).toHaveURL(`${stack.url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();

  // Held, so the placeholder is there to see.
  await stack.compose("pause", "codec");
  await upload(page, join(FIXTURES, "full-exif.jpg"));
  await expect(page.getByRole("img", { name: "Processing" })).toBeVisible();
  await expect(thumbnails(page)).toHaveCount(0);
  await stack.compose("unpause", "codec");
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
  await expect(thumbnails(page)).not.toHaveJSProperty("naturalWidth", 0);
  await expect(page.getByRole("img", { name: "Processing" })).toHaveCount(0);

  await page.getByRole("button", { name: "Close" }).click();
  await thumbnails(page).click();
  await expect(page).toHaveURL(/\/photos\/[0-9a-f-]{36}$/);
  const viewer = page.getByRole("dialog", { name: "Photo viewer" });
  const preview = viewer.locator('img[src*="/preview?v="]');
  await expect(preview).toBeVisible();
  await expect(preview).not.toHaveJSProperty("naturalWidth", 0);
  await page.keyboard.press("Escape");
  await expect(viewer).toHaveCount(0);

  await logOut(page);
  await expect(page).toHaveURL(`${stack.url}/login`);
  await expect(page.getByLabel("User name")).toBeVisible();
  const answer = await page.request.get(`${stack.url}/api/v1/me`);
  expect(answer.status()).toBe(401);
});

test("a photo without EXIF takes its date from its mtime", async ({
  page,
  stack,
}) => {
  await setUp(page, stack);
  const folder = await mkdtemp(join(tmpdir(), "kura-photo-"));
  try {
    const path = join(folder, "old.jpg");
    await copyFile(join(FIXTURES, "plain.jpg"), path);
    const date = new Date(2023, 4, 6, 12);
    await utimes(path, date, date);
    await upload(page, path);
    await expect(
      page.getByRole("heading", { name: "Sat, May 6, 2023" }),
    ).toBeVisible();
    await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
  } finally {
    await rm(folder, { recursive: true, force: true });
  }
});
