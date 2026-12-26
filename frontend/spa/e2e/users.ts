import type { Page } from "@playwright/test";
import { expect, OWNER } from "./instance";

/** Another user, whom a test creates. */
export const BEA = { name: "Bea", password: "a password for bea" };

const table = (page: Page) => page.getByRole("table", { name: "Users" });
export const row = (page: Page, name: string) =>
  table(page)
    .getByRole("row")
    .filter({ has: page.getByRole("rowheader", { name }) });

/** Creates `BEA` without the screen, as the owner who signed in on `page`. */
export async function createBea(page: Page, kura: string) {
  const answer = await page.request.post(`${kura}/api/v1/admin/users`, {
    headers: { origin: kura },
    data: { ...BEA, current_password: OWNER.password },
  });
  expect(answer.status()).toBe(201);
}
