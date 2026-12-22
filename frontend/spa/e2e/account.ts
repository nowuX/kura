import type { APIRequestContext, Page } from "@playwright/test";
import { expect, OWNER, signIn } from "./instance";

/** Opens the account page of `OWNER`. */
export async function openAccount(page: Page, kura: string) {
  await page.goto(`${kura}/login?next=/account`);
  await signIn(page);
  await expect(page.getByRole("heading", { name: OWNER.name })).toBeVisible();
}

/**
 * Signs in for an API key, as `kura-cli login` does: what `api` answers to a
 * request with it.
 */
export async function createKey(
  request: APIRequestContext,
  kura: string,
  key = "nas",
) {
  const { name: user, password } = OWNER;
  const answer = await request.post(`${kura}/api/v1/auth/login`, {
    data: { user, password, kind: "api_key", name: key },
  });
  expect(answer.status()).toBe(201);
  const { secret } = await answer.json();
  return () => keyStatus(request, kura, secret);
}

/** The status of a request with that API key. */
export async function keyStatus(
  request: APIRequestContext,
  kura: string,
  secret: string,
) {
  const headers = { authorization: `Bearer ${secret}` };
  return (await request.get(`${kura}/api/v1/me`, { headers })).status();
}
