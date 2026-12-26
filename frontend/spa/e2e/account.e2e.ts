import type { Page } from "@playwright/test";
import { createKey, openAccount } from "./account";
import { expect, OWNER, photos, signIn, test } from "./instance";

const NEW_PASSWORD = "another horse battery";

const current = (page: Page) => page.getByLabel("Current password");
const next = (page: Page) => page.getByLabel("New password");
const notice = (page: Page) =>
  page.getByRole("region", { name: "Password" }).getByRole("status");

async function change(page: Page, from: string, to: string) {
  await current(page).fill(from);
  await next(page).fill(to);
  await page.getByRole("button", { name: "Change password" }).click();
}

test("changing the password ends the other sessions and keeps the keys", async ({
  page,
  browser,
  request,
  kura,
}) => {
  const keyStatus = await createKey(request, kura);
  const elsewhere = await browser.newPage();
  await elsewhere.goto(`${kura}/login`);
  await signIn(elsewhere);
  await expect(photos(elsewhere)).toBeAttached();

  await openAccount(page, kura);
  await expect(
    page.getByText("You have 1 API key", { exact: true }),
  ).toBeVisible();
  const revokeKeys = page.getByLabel("Also revoke API keys");
  await expect(revokeKeys).not.toBeChecked();
  await expect(next(page)).toHaveAttribute("type", "password");
  await page.getByRole("button", { name: "Show password" }).click();
  await expect(next(page)).toHaveAttribute("type", "text");

  await change(page, OWNER.password, NEW_PASSWORD);
  await expect(notice(page)).toHaveText("Password changed.");
  await expect(current(page)).toHaveValue("");
  await expect(next(page)).toHaveValue("");
  // The other browser hears of it; this one goes on.
  await expect(elsewhere).toHaveURL(`${kura}/login?next=%2F`);
  await signIn(elsewhere, NEW_PASSWORD);
  await expect(photos(elsewhere)).toBeAttached();
  expect(await keyStatus()).toBe(200);
  await page.reload();
  await expect(current(page)).toBeVisible();
});
