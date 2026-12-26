import type { Page } from "@playwright/test";
import { catalog } from "./catalog";
import {
  COMMON,
  FORM,
  failsSaying,
  REAUTHENTICATION,
  refused,
  wait,
} from "./failures";
import { expect, OWNER, test } from "./instance";

for (const locale of ["en", "es"] as const) {
  test.describe(`in ${locale}`, () => {
    test.use({ locale, viewport: { width: 360, height: 640 } });
    const text = catalog(locale);

    /** Signs in without the form. */
    async function openAccount(page: Page, kura: string) {
      const answer = await page.request.post(`${kura}/api/v1/auth/login`, {
        headers: { origin: kura },
        data: { user: OWNER.name, password: OWNER.password, kind: "session" },
      });
      expect(answer.status()).toBe(204);
      await page.goto(`${kura}/account`);
      await expect(
        page.getByRole("list", { name: text("devices") }),
      ).toHaveText(new RegExp(text("this_device")));
    }

    test("a sign-in that fails says why", async ({ page, kura }) => {
      await page.goto(`${kura}/login`);
      await page.getByLabel(text("user_name")).fill(OWNER.name);
      await page.getByLabel(text("password")).fill(OWNER.password);
      const seconds = "error.auth.too_many_attempts.seconds";
      const minutes = "error.auth.too_many_attempts.minutes";
      await failsSaying(page, {
        address: "**/api/v1/auth/login",
        method: "POST",
        failures: [
          ...COMMON,
          ...FORM,
          refused(401, "auth.invalid_credentials"),
          wait("auth.too_many_attempts", 1, seconds, 1),
          wait("auth.too_many_attempts", 59, seconds, 59),
          wait("auth.too_many_attempts", 60, minutes, 1),
          wait("auth.locked", 900, "error.auth.locked", 15),
        ],
        text,
        place: page.getByRole("main"),
        act: () => page.getByRole("button", { name: text("sign_in") }).click(),
      });
      await expect(page).toHaveURL(/\/login/);
    });

    test("a password that is not changed says why", async ({ page, kura }) => {
      await openAccount(page, kura);
      const place = page.getByRole("region", { name: text("password") });
      const current = place.getByLabel(text("current_password"));
      const next = place.getByLabel(text("new_password"));
      await current.fill(OWNER.password);
      await next.fill("another horse battery");
      await failsSaying(page, {
        address: "**/api/v1/me/password",
        method: "POST",
        failures: [
          ...COMMON,
          ...FORM,
          ...REAUTHENTICATION,
          refused(400, "user.password_too_short", "new"),
          refused(400, "user.password_too_long", "new"),
          refused(400, "user.password_unchanged", "new"),
        ],
        text,
        place,
        fields: { current_password: current, new: next },
        act: () =>
          place.getByRole("button", { name: text("change_password") }).click(),
      });
      await expect(place.getByRole("status")).toBeEmpty();
      await expect(next).toHaveValue("another horse battery");
    });

    test("a key that is not created says why", async ({ page, kura }) => {
      await openAccount(page, kura);
      await page.getByRole("button", { name: text("new_api_key") }).click();
      const place = page.getByRole("dialog");
      const name = place.getByLabel(text("api_key_name"));
      const current = place.getByLabel(text("current_password"));
      await name.fill("homelab");
      await current.fill(OWNER.password);
      await failsSaying(page, {
        address: "**/api/v1/tokens",
        method: "POST",
        failures: [
          ...COMMON,
          ...FORM,
          ...REAUTHENTICATION,
          refused(400, "token.name_invalid", "name"),
          refused(400, "token.name_too_long", "name"),
          refused(409, "token.limit_reached"),
          refused(507, "server.storage_full"),
        ],
        text,
        place,
        fields: { name, current_password: current },
        act: () =>
          place
            .getByRole("button", { name: text("create"), exact: true })
            .click(),
      });
      await expect(name).toHaveValue("homelab");
    });

    test("a session or a key that does not end says why", async ({
      page,
      request,
      kura,
    }) => {
      const answer = await request.post(`${kura}/api/v1/auth/login`, {
        data: {
          user: OWNER.name,
          password: OWNER.password,
          kind: "api_key",
          name: "homelab",
        },
      });
      expect(answer.status()).toBe(201);
      await openAccount(page, kura);
      const place = page.getByRole("region", { name: text("devices") });
      const mine = place
        .getByRole("listitem")
        .filter({ hasText: text("this_device") });
      const ending = { failures: COMMON, text };
      await failsSaying(page, {
        ...ending,
        address: "**/api/v1/tokens/*",
        method: "DELETE",
        place: mine,
        act: () => mine.getByRole("button").click(),
      });
      await page.reload();
      await failsSaying(page, {
        ...ending,
        address: "**/api/v1/tokens/revoke-sessions",
        method: "POST",
        place,
        act: () =>
          place
            .getByRole("button", { name: text("end_other_sessions") })
            .click(),
      });
      const name = text("revoke_named", { name: "homelab" });
      await place.getByRole("button", { name }).click();
      const question = page.getByRole("alertdialog");
      await failsSaying(page, {
        ...ending,
        address: "**/api/v1/tokens/*",
        method: "DELETE",
        place: question,
        act: () =>
          question.getByRole("button", { name: text("revoke") }).click(),
      });
      await question.getByRole("button", { name: text("cancel") }).click();
      await expect(place.getByRole("listitem")).toHaveCount(3);
    });

    test("a log out that fails says why", async ({ page, kura }) => {
      await openAccount(page, kura);
      await page.getByRole("button", { name: text("account_menu") }).click();
      const place = page.getByRole("menu");
      await failsSaying(page, {
        address: "**/api/v1/auth/logout",
        method: "POST",
        failures: COMMON,
        text,
        place,
        act: () =>
          place.getByRole("menuitem", { name: text("log_out") }).click(),
      });
      await expect(page).toHaveURL(`${kura}/account`);
    });
  });
}
