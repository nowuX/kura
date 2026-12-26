// The exit tests of 0.5 (design/roadmap.md), against the Compose stack.

import { join } from "node:path";
import type { Page } from "@playwright/test";
import { setUpOwner, test } from "./compose";
import { expect, OWNER, photos, signIn } from "./instance";
import { thumbnails } from "./library";
import { BEA, row } from "./users";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);

async function upload(page: Page, file: string) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(join(FIXTURES, file));
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    "Uploaded: 1",
  );
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
}

/** The ids of the photos that user can see. */
async function ids(page: Page, url: string): Promise<string[]> {
  const cells = page.locator("main [data-asset-id]");
  await page.goto(url);
  await expect(cells).toHaveCount(1);
  const id = await cells.first().getAttribute("data-asset-id");
  return id === null ? [] : [id];
}

async function choose(page: Page, action: string) {
  await page.getByRole("button", { name: `Actions for ${BEA.name}` }).click();
  await page.getByRole("menuitem", { name: action, exact: true }).click();
}

test("the owner creates, unlocks and disables a user, who has a library of their own", async ({
  page,
  playwright,
  stack,
}) => {
  test.setTimeout(120_000);
  await setUpOwner(page, stack);
  await upload(page, "full-exif.jpg");
  await page.goto(`${stack.url}/admin/users`);
  await page.getByRole("button", { name: "New user" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("User name").fill(BEA.name);
  await dialog.getByLabel("Password", { exact: true }).fill(BEA.password);
  await dialog.getByLabel("Your password").fill(OWNER.password);
  await dialog.getByRole("button", { name: "Create" }).click();
  await expect(row(page, BEA.name)).toContainText("Active");

  const browser = await playwright.chromium.launch();
  try {
    const theirs = await browser.newPage({ locale: "en-US" });
    await theirs.goto(`${stack.url}/login`);
    await signIn(theirs, BEA.password, BEA.name);
    await expect(photos(theirs)).toBeAttached();
    await expect(theirs.getByText("No photos yet")).toBeVisible();
    await upload(theirs, "plain.jpg");
    const [mine] = await ids(page, stack.url);
    const [bea] = await ids(theirs, stack.url);
    expect(bea).not.toBe(mine);
    const other = await theirs.request.get(
      `${stack.url}/api/v1/assets/${mine}`,
    );
    expect(other.status()).toBe(404);

    // From another browser: three wrong passwords, with their waits.
    const guesser = await browser.newPage({ locale: "en-US" });
    await guesser.goto(`${stack.url}/login`);
    const alert = guesser.getByRole("alert");
    for (const wait of [5_500, 30_500, 0]) {
      await signIn(guesser, "a wrong password", BEA.name);
      await expect(alert).toHaveText("Wrong user name or password.");
      await guesser.waitForTimeout(wait);
    }
    await signIn(guesser, BEA.password, BEA.name);
    await expect(alert).toContainText("Sign-in is locked");

    await page.goto(`${stack.url}/admin/users`);
    await expect(row(page, BEA.name)).toContainText("Sign-in locked");
    await choose(page, "Unlock sign-in");
    await dialog.getByLabel("Your password").fill(OWNER.password);
    await dialog.getByRole("button", { name: "Unlock sign-in" }).click();
    await expect(row(page, BEA.name)).not.toContainText("Sign-in locked");
    await signIn(guesser, BEA.password, BEA.name);
    await expect(photos(guesser)).toBeAttached();

    await choose(page, "Disable");
    const question = page.getByRole("alertdialog");
    await expect(question.locator("input")).toHaveCount(0);
    await question.getByRole("button", { name: "Disable" }).click();
    await expect(row(page, BEA.name)).toContainText("Disabled");
    await expect(theirs).toHaveURL(/\/login/);
    await expect(guesser).toHaveURL(/\/login/);
  } finally {
    await browser.close();
  }
});
