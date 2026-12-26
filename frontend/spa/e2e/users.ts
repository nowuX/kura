import type { Page } from "@playwright/test";
import type { User } from "../src/api/types.gen";
import { expect, OWNER, signIn } from "./instance";

export const USERS = "**/api/v1/admin/users";

/** Another user, whom a test creates. */
export const BEA = { name: "Bea", password: "a password for bea" };

export const table = (page: Page) => page.getByRole("table", { name: "Users" });
export const row = (page: Page, name: string) =>
  table(page)
    .getByRole("row")
    .filter({ has: page.getByRole("rowheader", { name }) });

export async function openUsers(page: Page, kura: string) {
  await page.goto(`${kura}/login?next=/admin/users`);
  await signIn(page);
  await expect(row(page, OWNER.name)).toBeVisible();
}

/** Creates `BEA` without the screen, as the owner who signed in on `page`. */
export async function createBea(page: Page, kura: string) {
  const answer = await page.request.post(`${kura}/api/v1/admin/users`, {
    headers: { origin: kura },
    data: { ...BEA, current_password: OWNER.password },
  });
  expect(answer.status()).toBe(201);
}

/** A user as `api` lists them: active, and never signed in. */
export const listed = (name: string, rest: Partial<User> = {}): User => ({
  id: name,
  name,
  is_owner: false,
  state: "active",
  sign_in_locked: false,
  last_used_at: null,
  ...rest,
});
