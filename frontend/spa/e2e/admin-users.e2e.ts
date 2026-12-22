import type { Page } from "@playwright/test";
import { expect, OWNER, photos, signIn, test } from "./instance";

const USERS = "**/api/v1/admin/users";

const table = (page: Page) => page.getByRole("table", { name: "Users" });
const row = (page: Page, name: string) =>
  table(page)
    .getByRole("row")
    .filter({ has: page.getByRole("rowheader", { name }) });
const dialog = (page: Page) => page.getByRole("dialog", { name: "New user" });
const password = (page: Page) =>
  dialog(page).getByLabel("Password", { exact: true });
const button = (page: Page, name: string) =>
  dialog(page).getByRole("button", { name, exact: true });

async function openUsers(page: Page, kura: string) {
  await page.goto(`${kura}/login?next=/admin/users`);
  await signIn(page);
  await expect(row(page, OWNER.name)).toBeVisible();
}

async function openNewUser(page: Page) {
  await page.getByRole("button", { name: "New user" }).click();
}

test("the owner creates a user, who signs in and sees no administration", async ({
  page,
  context,
  browser,
  kura,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.goto(`${kura}/login`);
  await signIn(page);
  await page.getByRole("button", { name: "Account menu" }).click();
  await page.getByRole("menuitem", { name: "Administration" }).click();
  await expect(page).toHaveURL(`${kura}/admin/users`);
  await expect(
    page.getByRole("link", { name: "Users", exact: true }),
  ).toHaveAttribute("aria-current", "page");
  await expect(row(page, OWNER.name)).toContainText("owner");
  await expect(row(page, OWNER.name)).toContainText(
    /Active\w+ \d+, \d{4}, \d+:00/,
  );

  await openNewUser(page);
  await dialog(page).getByLabel("User name").fill("Bea");
  await expect(password(page)).toHaveAttribute("type", "password");
  await expect(button(page, "Copy")).toHaveCount(0);
  await button(page, "Generate").click();
  await expect(password(page)).toHaveAttribute("type", "text");
  await expect(password(page)).toHaveValue(/^[A-Za-z0-9]{20}$/);
  const generated = await password(page).inputValue();
  await button(page, "Copy").click();
  await expect(dialog(page).getByRole("status")).toHaveText("Copied");
  expect(await page.evaluate("navigator.clipboard.readText()")).toBe(generated);
  await dialog(page).getByLabel("Your password").fill(OWNER.password);
  await button(page, "Create").click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "New user" })).toBeFocused();
  await expect(row(page, "Bea")).toContainText("Activenever");

  const theirs = await browser.newPage();
  await theirs.goto(`${kura}/login`);
  await signIn(theirs, generated, "Bea");
  await expect(photos(theirs)).toBeAttached();
  await theirs.getByRole("button", { name: "Account menu" }).click();
  await expect(theirs.getByRole("menuitem", { name: "Account" })).toBeVisible();
  await expect(
    theirs.getByRole("menuitem", { name: "Administration" }),
  ).toHaveCount(0);
  await theirs.goto(`${kura}/admin/users`);
  await expect(
    theirs.getByRole("heading", { name: "Nothing here" }),
  ).toBeVisible();
  await expect(theirs.getByRole("table")).toHaveCount(0);
  await expect(theirs).toHaveURL(`${kura}/admin/users`);

  // Shown again, the list is asked for again.
  await page.getByRole("link", { name: "Photos" }).click();
  await expect(photos(page)).toBeAttached();
  await page.goBack();
  await expect(row(page, "Bea")).not.toContainText("never");
});

test("a user that cannot be created says why", async ({ page, kura }) => {
  await openUsers(page, kura);
  await openNewUser(page);
  const alert = dialog(page).getByRole("alert");
  const create = async (name: string, theirs: string, yours: string) => {
    await dialog(page).getByLabel("User name").fill(name);
    await password(page).fill(theirs);
    await dialog(page).getByLabel("Your password").fill(yours);
    await button(page, "Create").click();
  };
  const good = "a password for bea";

  await create("   ", good, OWNER.password);
  await expect(alert).toHaveText(
    "The user name is empty or has characters that are not allowed.",
  );
  await create("Bea", "short", OWNER.password);
  await expect(alert).toHaveText("The password is too short.");
  await expect(password(page)).toHaveAttribute("aria-invalid", "true");
  await create(OWNER.name.toUpperCase(), good, OWNER.password);
  await expect(alert).toHaveText("That user name is taken.");
  await expect(dialog(page).getByLabel("User name")).toHaveAttribute(
    "aria-invalid",
    "true",
  );
  await create("Bea", good, "a wrong password");
  await expect(alert).toHaveText("Wrong password.");
  await expect(dialog(page).getByLabel("Your password")).toHaveAttribute(
    "aria-invalid",
    "true",
  );
  await create("Bea", good, OWNER.password);
  await expect(alert).toHaveText(
    /^Too many wrong passwords\. Try again in [1-5] seconds?\.$/,
  );
  await expect(password(page)).toHaveValue(good);

  // Nothing of it is left the next time.
  await button(page, "Cancel").click();
  await expect(table(page).getByRole("row")).toHaveCount(2);
  await openNewUser(page);
  await expect(alert).toHaveCount(0);
  await expect(password(page)).toHaveValue("");
});

test("a password to hand over is copied only while it shows", async ({
  page,
  context,
  kura,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await openUsers(page, kura);
  await openNewUser(page);
  const status = dialog(page).getByRole("status");
  await password(page).fill("chosen by the owner");
  await button(page, "Show password").click();
  await button(page, "Copy").click();
  await expect(status).toHaveText("Copied");
  await password(page).press("End");
  await password(page).pressSequentially("!");
  await expect(status).toHaveText("");
  await button(page, "Hide password").click();
  await expect(button(page, "Copy")).toHaveCount(0);
  await expect(password(page)).toHaveAttribute("type", "password");

  await button(page, "Generate").click();
  const first = await password(page).inputValue();
  await button(page, "Copy").click();
  await expect(status).toHaveText("Copied");
  await button(page, "Generate").click();
  await expect(status).toHaveText("");
  await expect(password(page)).not.toHaveValue(first);
});

test("the state of each user shows, in the server's order", async ({
  page,
  kura,
}) => {
  const user = (name: string, rest: object) => ({
    id: name,
    name,
    is_owner: false,
    state: "active",
    sign_in_locked: false,
    last_used_at: null,
    ...rest,
  });
  await page.route(USERS, (route) =>
    route.fulfill({
      json: {
        items: [
          user(OWNER.name, { is_owner: true, sign_in_locked: true }),
          user("zoe", { state: "disabled" }),
          user("Bea", { sign_in_locked: true }),
          user("Carl", { state: "deleting" }),
        ],
      },
    }),
  );
  await openUsers(page, kura);
  await expect(table(page).getByRole("row")).toHaveText([
    "User nameStateLast use",
    "AnaownerActiveSign-in lockednever",
    "zoeDisablednever",
    "BeaActiveSign-in lockednever",
    "CarlDeletingnever",
  ]);
});

test("a list that cannot be loaded says so, and can be tried again", async ({
  page,
  kura,
}) => {
  await page.route(USERS, (route) =>
    route.fulfill({
      status: 429,
      json: { errors: [{ code: "auth.busy", message: "" }] },
    }),
  );
  await page.goto(`${kura}/login?next=/admin/users`);
  await signIn(page);
  await expect(page.getByRole("main").getByRole("alert")).toHaveText(
    "Too many attempts, wait a moment.",
  );
  await expect(page.getByRole("button", { name: "New user" })).toBeVisible();
  await page.unroute(USERS);
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(row(page, OWNER.name)).toBeVisible();
});
