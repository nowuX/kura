import type { APIRequestContext, Page } from "@playwright/test";
import { keyStatus } from "./account";
import { catalog } from "./catalog";
import {
  COMMON,
  FORM,
  failsSaying,
  REAUTHENTICATION,
  refused,
} from "./failures";
import { goTo, IS_TOO_WIDE } from "./focus";
import { expect, OWNER, photos, signIn, test } from "./instance";
import { BEA, createBea, listed, openUsers, row, table, USERS } from "./users";

const NEW_PASSWORD = "another one for bea";

const menu = (page: Page, name = BEA.name) =>
  page.getByRole("button", { name: `Actions for ${name}`, exact: true });
const dialog = (page: Page) => page.getByRole("dialog");
const yours = (page: Page) => dialog(page).getByLabel("Your password");

async function open(page: Page, action: string) {
  await menu(page).click();
  await page.getByRole("menuitem", { name: action, exact: true }).click();
}

/** What `api` answers to a sign-in of `BEA`, for a session or for a key. */
function signInBea(
  request: APIRequestContext,
  kura: string,
  password = BEA.password,
  key?: string,
) {
  return request.post(`${kura}/api/v1/auth/login`, {
    headers: { origin: kura },
    data: {
      user: BEA.name,
      password,
      kind: key ? "api_key" : "session",
      name: key,
    },
  });
}

test("the menu of a user depends on their state", async ({ page, kura }) => {
  await page.route(USERS, (route) =>
    route.fulfill({
      json: {
        items: [
          listed(OWNER.name, { is_owner: true, sign_in_locked: true }),
          listed("Bea"),
          listed("Carl", { sign_in_locked: true }),
          listed("Dora", { state: "disabled" }),
          listed("Eva", { state: "disabled", sign_in_locked: true }),
          listed("Fran", { state: "deleting", sign_in_locked: true }),
        ],
      },
    }),
  );
  await openUsers(page, kura);
  for (const [name, items] of [
    ["Bea", ["Reset password", "Disable"]],
    ["Carl", ["Unlock sign-in", "Reset password", "Disable"]],
    ["Dora", ["Reset password", "Enable"]],
    ["Eva", ["Unlock sign-in", "Reset password", "Enable"]],
  ] as const) {
    await menu(page, name).click();
    await expect(page.getByRole("menuitem")).toHaveText([...items]);
    await page.keyboard.press("Escape");
    await expect(menu(page, name)).toBeFocused();
  }
  for (const name of [OWNER.name, "Fran"]) {
    await expect(row(page, name).getByRole("button")).toHaveCount(0);
  }
});

test("a user is disabled without a password, and enabled with it", async ({
  page,
  browser,
  request,
  kura,
}) => {
  await openUsers(page, kura);
  await createBea(page, kura);
  const { secret } = await (
    await signInBea(request, kura, BEA.password, "nas")
  ).json();
  const theirs = await browser.newPage();
  await theirs.goto(`${kura}/login`);
  await signIn(theirs, BEA.password, BEA.name);
  await expect(photos(theirs)).toBeAttached();
  await page.reload();

  await open(page, "Disable");
  const question = page.getByRole("alertdialog");
  await expect(question).toContainText("Disable «Bea»?");
  await expect(question).toContainText("their API keys will be deleted");
  await expect(question.getByRole("textbox")).toHaveCount(0);
  await expect(question.locator("input")).toHaveCount(0);
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(menu(page)).toBeFocused();
  await expect(row(page, BEA.name)).toContainText("Active");
  expect(await keyStatus(request, kura, secret)).toBe(200);

  await open(page, "Disable");
  await question.getByRole("button", { name: "Disable" }).click();
  await expect(question).toHaveCount(0);
  await expect(row(page, BEA.name)).toContainText("Disabled");
  await expect(menu(page)).toBeFocused();
  await expect(theirs).toHaveURL(/\/login/);
  expect(await keyStatus(request, kura, secret)).toBe(401);

  await open(page, "Enable");
  await expect(yours(page)).toBeFocused();
  await yours(page).fill(OWNER.password);
  await dialog(page).getByRole("button", { name: "Enable" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(row(page, BEA.name)).toContainText("Active");
  await expect(menu(page)).toBeFocused();
  // They come back, their keys do not.
  await signIn(theirs, BEA.password, BEA.name);
  await expect(photos(theirs)).toBeAttached();
  expect(await keyStatus(request, kura, secret)).toBe(401);
});

test("a password is reset and handed over once", async ({
  page,
  context,
  request,
  kura,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await openUsers(page, kura);
  await createBea(page, kura);
  const { secret } = await (
    await signInBea(request, kura, BEA.password, "nas")
  ).json();
  await page.reload();

  const next = dialog(page).getByLabel("New password");
  const revokeKeys = dialog(page).getByLabel("Also revoke API keys");
  const reset = dialog(page).getByRole("button", { name: "Reset password" });
  await open(page, "Reset password");
  await expect(dialog(page)).toHaveAccessibleDescription(
    "Their sessions will end.",
  );
  await expect(revokeKeys).toBeChecked();
  await revokeKeys.uncheck();
  await next.fill(NEW_PASSWORD);
  await yours(page).fill(OWNER.password);
  await reset.click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(menu(page)).toBeFocused();
  expect(await keyStatus(request, kura, secret)).toBe(200);
  expect((await signInBea(request, kura, NEW_PASSWORD)).status()).toBe(204);

  await open(page, "Reset password");
  // Nothing of the last one is left.
  await expect(next).toHaveValue("");
  await expect(next).toHaveAttribute("type", "password");
  await dialog(page).getByRole("button", { name: "Generate" }).click();
  await expect(next).toHaveValue(/^[A-Za-z0-9]{20}$/);
  const generated = await next.inputValue();
  await dialog(page).getByRole("button", { name: "Copy" }).click();
  expect(await page.evaluate("navigator.clipboard.readText()")).toBe(generated);
  await yours(page).fill(OWNER.password);
  await reset.click();
  await expect(dialog(page)).toHaveCount(0);
  expect(await page.content()).not.toContain(generated);
  expect(await keyStatus(request, kura, secret)).toBe(401);
  expect((await signInBea(request, kura, generated)).status()).toBe(204);
  expect((await signInBea(request, kura, NEW_PASSWORD)).status()).toBe(401);
});

test("a wrong password of the owner changes nothing", async ({
  page,
  request,
  kura,
}) => {
  await openUsers(page, kura);
  await createBea(page, kura);
  await page.reload();
  await open(page, "Reset password");
  await dialog(page).getByLabel("New password").fill(NEW_PASSWORD);
  await yours(page).fill("a wrong password");
  await dialog(page).getByRole("button", { name: "Reset password" }).click();
  await expect(dialog(page).getByRole("alert")).toHaveText("Wrong password.");
  await expect(yours(page)).toHaveAttribute("aria-invalid", "true");
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  expect((await signInBea(request, kura)).status()).toBe(204);
});

test("a sign-in is unlocked", async ({ page, kura }) => {
  // A real lock takes 35 s of waits: the exit test has one.
  let isLocked = true;
  await page.route(USERS, (route) =>
    route.fulfill({
      json: {
        items: [
          listed(OWNER.name, { is_owner: true }),
          listed(BEA.name, { sign_in_locked: isLocked }),
        ],
      },
    }),
  );
  await page.route(`${USERS}/*/unlock`, (route) => {
    expect(route.request().postDataJSON()).toEqual({
      current_password: OWNER.password,
    });
    isLocked = false;
    return route.fulfill({ status: 204 });
  });
  await openUsers(page, kura);
  await expect(row(page, BEA.name)).toContainText("Sign-in locked");
  await open(page, "Unlock sign-in");
  await yours(page).fill(OWNER.password);
  await dialog(page).getByRole("button", { name: "Unlock sign-in" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect(row(page, BEA.name)).not.toContainText("Sign-in locked");
  await expect(menu(page)).toBeFocused();
});

test("a user deleted meanwhile leaves the list, and the focus stays in it", async ({
  page,
  kura,
}) => {
  const owner = listed(OWNER.name, { is_owner: true });
  let items = [owner, listed(BEA.name)];
  await page.route(USERS, (route) => route.fulfill({ json: { items } }));
  let answer: object = {
    status: 409,
    json: { errors: [{ code: "user.deleting", message: "" }] },
  };
  await page.route(`${USERS}/*`, (route) => route.fulfill(answer));
  await openUsers(page, kura);
  const question = page.getByRole("alertdialog");
  const disable = question.getByRole("button", { name: "Disable" });
  await open(page, "Disable");
  items = [owner, listed(BEA.name, { state: "deleting" })];
  await disable.click();
  // Its row has no menu any more, but the reason can still be read.
  await expect(question.getByRole("alert")).toHaveText(
    "The user is being deleted.",
  );
  await expect(table(page).locator("button")).toHaveCount(0);
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(table(page)).toBeFocused();

  items = [owner, listed(BEA.name)];
  await page.reload();
  await open(page, "Disable");
  items = [owner];
  answer = { status: 404 };
  await disable.click();
  await expect(question).toHaveCount(0);
  await expect(row(page, BEA.name)).toHaveCount(0);
  await expect(table(page)).toBeFocused();
});

for (const locale of ["en", "es"] as const) {
  test.describe(`on a phone, in ${locale}`, () => {
    test.use({ locale, viewport: { width: 360, height: 640 } });
    const text = catalog(locale);

    /** Signs in without the form, with `BEA` listed as a user of that kind. */
    async function openListed(page: Page, kura: string, bea = {}) {
      const answer = await page.request.post(`${kura}/api/v1/auth/login`, {
        headers: { origin: kura },
        data: { user: OWNER.name, password: OWNER.password, kind: "session" },
      });
      expect(answer.status()).toBe(204);
      const items = [
        listed(OWNER.name, { is_owner: true }),
        listed(BEA.name, bea),
      ];
      await page.route(USERS, (route) =>
        route.request().method() === "GET"
          ? route.fulfill({ json: { items } })
          : route.fallback(),
      );
      await page.goto(`${kura}/admin/users`);
      await expect(page.getByRole("rowheader")).toHaveCount(2);
    }

    const actions = (page: Page) =>
      page.getByRole("button", { name: text("user_menu", { name: BEA.name }) });

    for (const [action, method, address, bea] of [
      ["enable", "PATCH", `${USERS}/*`, { state: "disabled" }],
      ["unlock_sign_in", "POST", `${USERS}/*/unlock`, { sign_in_locked: true }],
      ["reset_password", "POST", `${USERS}/*/password`, {}],
    ] as const) {
      test(`${action} says why it fails`, async ({ page, kura }) => {
        await openListed(page, kura, bea);
        await actions(page).click();
        await page.getByRole("menuitem", { name: text(action) }).click();
        const current = dialog(page).getByLabel(text("your_password"));
        await current.fill(OWNER.password);
        const next = dialog(page).getByLabel(text("new_password"));
        const isReset = action === "reset_password";
        if (isReset) {
          await next.fill(NEW_PASSWORD);
        }
        await failsSaying(page, {
          address,
          method,
          failures: [
            ...COMMON,
            ...FORM,
            ...REAUTHENTICATION,
            refused(409, "user.deleting"),
            refused(403, "user.owner_only"),
            ...(isReset
              ? [
                  refused(400, "user.password_too_short", "password"),
                  refused(400, "user.password_too_long", "password"),
                ]
              : []),
          ],
          text,
          place: dialog(page),
          fields: {
            current_password: current,
            ...(isReset && { password: next }),
          },
          act: () =>
            dialog(page)
              .getByRole("button", { name: text(action) })
              .click(),
        });
      });
    }

    test("disabling says why it fails", async ({ page, kura }) => {
      await openListed(page, kura);
      await actions(page).click();
      await page.getByRole("menuitem", { name: text("disable") }).click();
      const place = page.getByRole("alertdialog");
      await failsSaying(page, {
        address: `${USERS}/*`,
        method: "PATCH",
        failures: [
          ...COMMON,
          refused(409, "user.deleting"),
          refused(403, "user.owner_only"),
        ],
        text,
        place,
        act: () => place.getByRole("button", { name: text("disable") }).click(),
      });
    });

    test("a user is disabled and enabled with the keyboard alone", async ({
      page,
      kura,
    }) => {
      await page.goto(`${kura}/login?next=/admin/users`);
      await page.getByLabel(text("user_name")).fill(OWNER.name);
      await page.getByLabel(text("password")).fill(OWNER.password);
      await page.keyboard.press("Enter");
      await expect(page.getByRole("rowheader")).toHaveCount(1);
      await createBea(page, kura);
      await page.reload();
      await expect(page.getByRole("rowheader")).toHaveCount(2);
      expect(await page.evaluate(IS_TOO_WIDE)).toBe(false);

      const choose = async (action: string) => {
        await page.keyboard.press("Enter");
        await expect(
          page.getByRole("menuitem", { name: text("reset_password") }),
        ).toBeFocused();
        await page.keyboard.press("End");
        await expect(
          page.getByRole("menuitem", { name: text(action) }),
        ).toBeFocused();
        await page.keyboard.press("Enter");
      };
      await goTo(page, actions(page));
      await choose("disable");
      const question = page.getByRole("alertdialog");
      await expect(
        question.getByRole("button", { name: text("cancel") }),
      ).toBeFocused();
      await goTo(page, question.getByRole("button", { name: text("disable") }));
      await page.keyboard.press("Enter");
      const state = page.getByRole("row").filter({ hasText: BEA.name });
      await expect(state).toContainText(text("user_disabled"));
      await expect(actions(page)).toBeFocused();

      await choose("enable");
      await expect(
        dialog(page).getByLabel(text("your_password")),
      ).toBeFocused();
      await page.keyboard.type(OWNER.password);
      await page.keyboard.press("Enter");
      await expect(state).toContainText(text("user_active"));
      await expect(actions(page)).toBeFocused();
    });
  });
}
