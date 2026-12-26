import type { Page } from "@playwright/test";
import { createKey, keyStatus, openAccount } from "./account";
import { expect, OWNER, photos, signIn, test } from "./instance";

const list = (page: Page) =>
  page.getByRole("list", { name: "Devices and keys" });
/** One more than those a test makes: the setup opens a session too. */
const rows = (page: Page) => list(page).getByRole("listitem");
const mine = (page: Page) => rows(page).filter({ hasText: "this device" });
const dialog = (page: Page) => page.getByRole("dialog");

async function openNewKey(page: Page) {
  await page.getByRole("button", { name: "New API key" }).click();
}

async function fillNewKey(page: Page, name: string, password: string) {
  await dialog(page).getByLabel("Name").fill(name);
  await dialog(page).getByLabel("Current password").fill(password);
  await dialog(page).getByRole("button", { name: "Create" }).click();
}

test("the sessions and the keys are listed, and one session can be ended", async ({
  page,
  browser,
  request,
  kura,
}) => {
  const status = await createKey(request, kura);
  const elsewhere = await browser.newPage();
  await elsewhere.goto(`${kura}/login`);
  await signIn(elsewhere);
  await expect(photos(elsewhere)).toBeAttached();
  await openAccount(page, kura);

  await expect(rows(page)).toHaveCount(4);
  await expect(mine(page)).toHaveCount(1);
  await expect(mine(page)).toContainText(/ on /);
  await expect(mine(page)).toContainText(
    /Session · Last used \w+ \d+, \d{4}, \d+:00/,
  );
  const key = rows(page).filter({ hasText: "nas" });
  await expect(key).toContainText("API key · Last used");

  const other = rows(page)
    .filter({ hasText: "Session" })
    .filter({ hasNotText: "this device" })
    // Last used first: not the setup's.
    .first();
  await other.getByRole("button", { name: "End session" }).press("Enter");
  await expect(rows(page)).toHaveCount(3);
  // The button went with its session.
  await expect(list(page)).toBeFocused();
  await expect(elsewhere).toHaveURL(`${kura}/login?next=%2F`);
  await expect(mine(page)).toBeVisible();
  expect(await status()).toBe(200);
});

test("ending the other sessions leaves this one and the keys", async ({
  page,
  browser,
  request,
  kura,
}) => {
  const status = await createKey(request, kura);
  const others = [await browser.newPage(), await browser.newPage()];
  for (const other of others) {
    await other.goto(`${kura}/login`);
    await signIn(other);
    await expect(photos(other)).toBeAttached();
  }
  await openAccount(page, kura);
  await expect(rows(page)).toHaveCount(5);
  await page.getByRole("button", { name: "End other sessions" }).click();
  await expect(rows(page)).toHaveCount(2);
  for (const other of others) {
    await expect(other).toHaveURL(`${kura}/login?next=%2F`);
  }
  expect(await status()).toBe(200);
  await page.reload();
  await expect(rows(page)).toHaveCount(2);
});

test("ending this session logs out", async ({ page, context, kura }) => {
  await openAccount(page, kura);
  const tab = await context.newPage();
  await tab.goto(kura);
  await expect(photos(tab)).toBeAttached();
  await mine(page).getByRole("button", { name: "End session" }).click();
  await expect(page).toHaveURL(`${kura}/login`);
  await expect(tab).toHaveURL(/\/login/);
  expect(await context.cookies()).toEqual([]);
});

test("revoking a key asks first", async ({ page, request, kura }) => {
  const nas = await createKey(request, kura, "nas");
  const laptop = await createKey(request, kura, "laptop");
  await openAccount(page, kura);
  const revoke = page.getByRole("button", { name: "Revoke nas" });
  const question = page.getByRole("alertdialog");
  await revoke.click();
  await expect(question).toContainText("kura-cli on nas will stop working.");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(revoke).toBeFocused();
  expect(await nas()).toBe(200);

  await revoke.click();
  await question.getByRole("button", { name: "Revoke" }).click();
  await expect(question).toHaveCount(0);
  await expect(rows(page)).toHaveCount(3);
  await expect(list(page)).toBeFocused();
  expect(await nas()).toBe(401);
  expect(await laptop()).toBe(200);
  await expect(
    page.getByText("You have 1 API key", { exact: true }),
  ).toBeVisible();
});

test("the question about a key with a long name fits a small screen", async ({
  page,
  request,
  kura,
}) => {
  await page.setViewportSize({ width: 320, height: 568 });
  // The longest there can be, with nowhere to break.
  const name = "W".repeat(255);
  await createKey(request, kura, name);
  await openAccount(page, kura);
  await page.getByRole("button", { name: `Revoke ${name}` }).click();
  const question = page.getByRole("alertdialog");
  await expect(question).toBeInViewport({ ratio: 1 });
  expect(
    await question.evaluate((node) => node.scrollWidth <= node.clientWidth),
  ).toBe(true);
  const revoke = question.getByRole("button", { name: "Revoke" });
  await revoke.scrollIntoViewIfNeeded();
  await expect(revoke).toBeInViewport({ ratio: 1 });
  await revoke.click();
  await expect(rows(page)).toHaveCount(2);
});

test("a key already revoked elsewhere just goes; a failure says so", async ({
  page,
  request,
  kura,
}) => {
  await createKey(request, kura);
  await openAccount(page, kura);
  await expect(rows(page)).toHaveCount(3);
  const address = "**/api/v1/tokens/*";
  await page.route(address, (route) =>
    route.fulfill({
      status: 500,
      json: {
        errors: [{ code: "server.internal", message: "", request_id: "r1" }],
      },
    }),
  );
  await page.getByRole("button", { name: "Revoke nas" }).click();
  const question = page.getByRole("alertdialog");
  await question.getByRole("button", { name: "Revoke" }).click();
  await expect(question.getByRole("alert")).toContainText(
    "The server had an error.",
  );
  await question.getByRole("button", { name: "Cancel" }).click();
  await mine(page).getByRole("button", { name: "End session" }).click();
  await expect(rows(page).getByRole("alert")).toContainText(
    "The server had an error.",
  );
  await expect(page).toHaveURL(`${kura}/account`);
  await page.unroute(address);

  // Revoked from another device meanwhile.
  const { items } = await (
    await page.request.get(`${kura}/api/v1/tokens`)
  ).json();
  const { id } = items.find(({ name }: { name: string }) => name === "nas");
  const gone = await page.request.delete(`${kura}/api/v1/tokens/${id}`, {
    headers: { origin: kura },
  });
  expect(gone.status()).toBe(204);
  await page.getByRole("button", { name: "Revoke nas" }).click();
  await question.getByRole("button", { name: "Revoke" }).click();
  await expect(question).toHaveCount(0);
  await expect(rows(page)).toHaveCount(2);
});

test("a new API key is shown once", async ({
  page,
  context,
  request,
  kura,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await openAccount(page, kura);
  await openNewKey(page);
  await fillNewKey(page, "   ", OWNER.password);
  await expect(dialog(page).getByRole("alert")).toHaveText(
    "The name is empty or has characters that are not allowed.",
  );
  await expect(dialog(page).getByLabel("Name")).toHaveAttribute(
    "aria-invalid",
    "true",
  );
  await fillNewKey(page, "backup", OWNER.password);

  const field = dialog(page).getByLabel("API key");
  await expect(field).toHaveAttribute("readonly");
  await expect(dialog(page)).toContainText("it will not be shown again");
  const secret = await field.inputValue();
  expect(await keyStatus(request, kura, secret)).toBe(200);
  await dialog(page).getByRole("button", { name: "Copy" }).click();
  await expect(dialog(page).getByRole("status")).toHaveText("Copied");
  expect(await page.evaluate("navigator.clipboard.readText()")).toBe(secret);
  // A click outside does not lose it.
  await page.mouse.click(5, 5);
  await expect(field).toBeVisible();
  await dialog(page).getByRole("button", { name: "Close" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(rows(page).filter({ hasText: "backup" })).toBeVisible();

  await openNewKey(page);
  await expect(dialog(page).getByLabel("Name")).toHaveValue("");
  await expect(field).toHaveCount(0);
});

test("a key on its way cannot be closed, or its secret would never show", async ({
  page,
  kura,
}) => {
  await openAccount(page, kura);
  let answer = () => {};
  const answered = new Promise<void>((resolve) => {
    answer = resolve;
  });
  await page.route("**/api/v1/tokens", async (route) => {
    if (route.request().method() === "POST") {
      await answered;
    }
    await route.continue();
  });
  await openNewKey(page);
  await fillNewKey(page, "nas", OWNER.password);
  const create = dialog(page).getByRole("button", { name: "Create" });
  await expect(create).toBeDisabled();
  await page.keyboard.press("Escape");
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  await page.mouse.click(5, 5);
  await expect(create).toBeVisible();
  answer();
  await expect(dialog(page).getByLabel("API key")).toHaveValue(/\w+/);
  await page.keyboard.press("Escape");
  await expect(dialog(page)).toHaveCount(0);
});

test("a key that cannot be created says why", async ({ page, kura }) => {
  await openAccount(page, kura);
  await openNewKey(page);
  await fillNewKey(page, "nas", "a wrong password");
  const alert = dialog(page).getByRole("alert");
  await expect(alert).toHaveText("Wrong password.");
  await expect(dialog(page).getByLabel("Current password")).toHaveAttribute(
    "aria-invalid",
    "true",
  );
  await fillNewKey(page, "nas", OWNER.password);
  await expect(alert).toHaveText(
    /^Too many wrong passwords\. Try again in [1-5] seconds?\.$/,
  );
  await page.route("**/api/v1/tokens", (route) =>
    route.fulfill({
      status: 409,
      json: { errors: [{ code: "token.limit_reached", message: "" }] },
    }),
  );
  await fillNewKey(page, "nas", OWNER.password);
  await expect(alert).toHaveText(
    "You have reached the most API keys you can have.",
  );
  await expect(dialog(page).getByLabel("Name")).toHaveValue("nas");
});
