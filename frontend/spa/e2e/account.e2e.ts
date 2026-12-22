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

test("the account is one click away from any screen", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await page.getByRole("button", { name: "Account menu" }).click();
  await page.getByRole("menuitem", { name: "Account" }).click();
  await expect(page).toHaveURL(`${kura}/account`);
  await expect(page.getByRole("heading", { name: OWNER.name })).toBeVisible();
  await expect(page.getByRole("main").getByText("owner")).toBeVisible();
  await expect(page.getByRole("link", { name: "Source code" })).toHaveAttribute(
    "href",
    /^https?:\/\//,
  );
});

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

test("changing the password can revoke the keys too", async ({
  page,
  request,
  kura,
}) => {
  const keyStatus = await createKey(request, kura);
  await openAccount(page, kura);
  await expect(
    page.getByText("You have 1 API key", { exact: true }),
  ).toBeVisible();
  // Made elsewhere meanwhile: counted when the page is opened again.
  await createKey(request, kura);
  await page.getByRole("link", { name: "Albums" }).click();
  await page.goBack();
  await expect(page.getByText("You have 2 API keys")).toBeVisible();

  await page.getByLabel("Also revoke API keys").check();
  await change(page, OWNER.password, NEW_PASSWORD);
  await expect(notice(page)).toHaveText("Password changed.");
  await expect(page.getByText("You have 0 API keys")).toBeVisible();
  await expect(page.getByLabel("Also revoke API keys")).not.toBeChecked();
  expect(await keyStatus()).toBe(401);
});

test("a password that cannot be changed says why", async ({ page, kura }) => {
  await openAccount(page, kura);
  await change(page, OWNER.password, "short");
  await expect(page.getByRole("alert")).toHaveText(
    "The password is too short.",
  );
  await expect(next(page)).toHaveAttribute("aria-invalid", "true");
  await expect(current(page)).toHaveAttribute("aria-invalid", "false");

  await change(page, OWNER.password, OWNER.password);
  await expect(page.getByRole("alert")).toHaveText(
    "The new password is the same as the current one.",
  );
  await expect(next(page)).toHaveAttribute("aria-invalid", "true");

  await change(page, "a wrong password", NEW_PASSWORD);
  await expect(page.getByRole("alert")).toHaveText("Wrong password.");
  await expect(current(page)).toHaveAttribute("aria-invalid", "true");
  await expect(next(page)).toHaveAttribute("aria-invalid", "false");

  // A wrong one makes the next wait 5 s, told apart from the sign-in's.
  await change(page, OWNER.password, NEW_PASSWORD);
  await expect(page.getByRole("alert")).toHaveText(
    /^Too many wrong passwords\. Try again in [1-5] seconds?\.$/,
  );
  await expect(current(page)).toHaveAttribute("aria-invalid", "false");
  await expect(current(page)).toHaveValue(OWNER.password);
});

test("devices and keys that cannot be read say so in their place", async ({
  page,
  kura,
}) => {
  let isBroken = true;
  await page.route("**/api/v1/tokens", (route) =>
    isBroken
      ? route.fulfill({
          status: 429,
          json: { errors: [{ code: "auth.busy", message: "" }] },
        })
      : route.fallback(),
  );
  await openAccount(page, kura);
  await expect(page.getByRole("alert")).toHaveText(
    "Too many attempts, wait a moment.",
  );
  await expect(current(page)).toBeVisible();
  await expect(page.getByRole("button", { name: "New API key" })).toBeVisible();
  isBroken = false;
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByText("You have 0 API keys")).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("the theme and the language are chosen on this device", async ({
  page,
  context,
  kura,
}) => {
  await page.emulateMedia({ colorScheme: "light" });
  await openAccount(page, kura);
  const html = page.locator("html");
  await expect(html).toHaveClass("light");
  await page.getByLabel("Theme").selectOption("Dark");
  await expect(html).toHaveClass("dark");

  // The other tabs follow.
  const other = await context.newPage();
  await other.goto(`${kura}/account`);
  await expect(other.locator("html")).toHaveClass("dark");
  await page.getByLabel("Language").selectOption("Español");
  await expect(page.getByLabel("Contraseña actual")).toBeVisible();
  await expect(other.getByLabel("Contraseña actual")).toBeVisible();
  await expect(page).toHaveURL(`${kura}/account`);

  await page.reload();
  await expect(html).toHaveClass("dark");
  await expect(html).toHaveAttribute("lang", "es");
  await page.getByLabel("Tema").selectOption("Automático");
  await expect(html).toHaveClass("light");
  await page.emulateMedia({ colorScheme: "dark" });
  await expect(html).toHaveClass("dark");
});
