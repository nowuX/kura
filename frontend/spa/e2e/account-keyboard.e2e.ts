import type { Locator, Page } from "@playwright/test";
import { keyStatus } from "./account";
import { catalog } from "./catalog";
import { goTo, IS_TOO_WIDE } from "./focus";
import { expect, OWNER, test } from "./instance";

const NEW_PASSWORD = "another horse battery";
// Each language, the other one, and the keys that choose the other and then come
// back, in a list of Automatic, English and Español.
for (const [locale, other, toOther, back] of [
  ["en", "es", "End", "ArrowUp"],
  ["es", "en", "ArrowDown", "ArrowDown"],
] as const) {
  test.describe(`on a phone, with the keyboard alone, in ${locale}`, () => {
    test.use({ locale, viewport: { width: 360, height: 640 } });
    const text = catalog(locale);
    const button = (page: Page | Locator, name: string) =>
      page.getByRole("button", { name, exact: true });
    const field = (page: Page | Locator, name: string) =>
      page.getByRole("textbox", { name, exact: true });
    const rows = (page: Page) =>
      page.getByRole("list", { name: text("devices") }).getByRole("listitem");

    async function signIn(page: Page, password: string) {
      await goTo(page, field(page, text("user_name")));
      await page.keyboard.type(OWNER.name);
      await page.keyboard.press("Tab");
      await page.keyboard.type(password);
      await page.keyboard.press("Enter");
    }

    async function openMenu(page: Page, key?: string) {
      await goTo(page, button(page, text("account_menu")), key);
      await page.keyboard.press("Enter");
      await expect(
        page.getByRole("menuitem", { name: text("account") }),
      ).toBeFocused();
    }

    async function openAccount(page: Page, kura: string) {
      await openMenu(page);
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(`${kura}/account`);
      expect(await page.evaluate(IS_TOO_WIDE)).toBe(false);
    }

    test("the sessions are ended", async ({ page, request, kura }) => {
      const session = { user: OWNER.name, password: OWNER.password };
      for (let count = 0; count < 2; count += 1) {
        const answer = await request.post(`${kura}/api/v1/auth/login`, {
          headers: { origin: kura },
          data: { ...session, kind: "session" },
        });
        expect(answer.status()).toBe(204);
      }
      await page.goto(`${kura}/login`);
      await signIn(page, OWNER.password);
      await openAccount(page, kura);

      // The setup's too.
      await expect(rows(page)).toHaveCount(4);
      const mine = rows(page).filter({ hasText: text("this_device") });
      const others = rows(page).filter({ hasNotText: text("this_device") });
      await goTo(page, others.first().getByRole("button"));
      await page.keyboard.press("Enter");
      await expect(rows(page)).toHaveCount(3);
      const endOthers = button(page, text("end_other_sessions"));
      await goTo(page, endOthers, "Shift+Tab");
      await page.keyboard.press("Enter");
      await expect(rows(page)).toHaveCount(1);
      await goTo(page, mine.getByRole("button"));
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(`${kura}/login`);
    });

    test("a key is created, copied and revoked", async ({
      page,
      context,
      request,
      kura,
    }) => {
      await context.grantPermissions(["clipboard-read", "clipboard-write"]);
      await page.goto(`${kura}/login`);
      await signIn(page, OWNER.password);
      await openAccount(page, kura);
      const newKey = button(page, text("new_api_key"));
      await goTo(page, newKey);
      await page.keyboard.press("Enter");
      const dialog = page.getByRole("dialog");
      await expect(field(dialog, text("api_key_name"))).toBeFocused();
      await page.keyboard.type("homelab");
      await goTo(page, dialog.getByLabel(text("current_password")));
      await page.keyboard.type(OWNER.password);
      await page.keyboard.press("Enter");
      const secret = await field(dialog, text("api_key")).inputValue();
      expect(await keyStatus(request, kura, secret)).toBe(200);
      await goTo(page, button(dialog, text("copy")));
      await page.keyboard.press("Enter");
      await expect(dialog.getByRole("status")).toHaveText(text("copied"));
      expect(await page.evaluate("navigator.clipboard.readText()")).toBe(
        secret,
      );
      await goTo(page, button(dialog, text("close")));
      await page.keyboard.press("Enter");
      await expect(newKey).toBeFocused();

      const revoke = button(page, text("revoke_named", { name: "homelab" }));
      await goTo(page, revoke);
      await page.keyboard.press("Enter");
      const question = page.getByRole("alertdialog");
      await expect(question).toContainText(
        text("revoke_detail", { name: "homelab" }),
      );
      await page.keyboard.press("Escape");
      await expect(revoke).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(button(question, text("cancel"))).toBeFocused();
      await goTo(page, button(question, text("revoke")));
      await page.keyboard.press("Enter");
      await expect(rows(page)).toHaveCount(2);
      expect(await keyStatus(request, kura, secret)).toBe(401);
    });

    test("the password and the preferences are changed", async ({
      page,
      kura,
    }) => {
      await page.emulateMedia({ colorScheme: "light" });
      await page.goto(`${kura}/login`);
      await signIn(page, OWNER.password);
      await openAccount(page, kura);
      const html = page.locator("html");
      const password = page.getByRole("region", { name: text("password") });
      await goTo(page, password.getByLabel(text("current_password")));
      await page.keyboard.type(OWNER.password);
      const next = password.getByLabel(text("new_password"));
      await goTo(page, next);
      await page.keyboard.type(NEW_PASSWORD);
      await goTo(page, button(password, text("show_password")));
      await page.keyboard.press("Space");
      await expect(next).toHaveAttribute("type", "text");
      const revokeKeys = page.getByLabel(text("revoke_keys"));
      await goTo(page, revokeKeys);
      await page.keyboard.press("Space");
      await expect(revokeKeys).toBeChecked();
      await goTo(page, button(password, text("change_password")));
      await page.keyboard.press("Enter");
      await expect(password.getByRole("status")).toHaveText(
        text("password_changed"),
      );

      // Light, then dark.
      await goTo(page, page.getByLabel(text("theme")));
      await page.keyboard.press("End");
      await expect(html).toHaveClass("dark");
      // The page is drawn again in the other language, and the focus stays.
      const language = page.getByLabel(text("language"));
      await goTo(page, language, "Shift+Tab");
      await page.keyboard.press(toOther);
      await expect(html).toHaveAttribute("lang", other);
      await expect(page.getByLabel(catalog(other)("language"))).toBeFocused();
      await page.keyboard.press(back);
      await expect(html).toHaveAttribute("lang", locale);
      await expect(language).toBeFocused();

      await openMenu(page, "Shift+Tab");
      await page.keyboard.press("End");
      await expect(
        page.getByRole("menuitem", { name: text("log_out") }),
      ).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(`${kura}/login`);
      await signIn(page, NEW_PASSWORD);
      await expect(page).toHaveURL(`${kura}/`);
    });
  });
}
