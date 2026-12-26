import type { Locator, Page } from "@playwright/test";
import type { Texts } from "./catalog";
import { expect } from "./instance";

/** What a request gets instead of `api`'s answer, and what the web says. */
export interface Failure {
  /** `null`: no answer at all. */
  status: number | null;
  entry?: Record<string, string | number>;
  text: string;
  inputs?: Record<string, string | number>;
}

/** An error of `api` whose text is its own. */
export const refused = (
  status: number,
  code: string,
  field?: string,
): Failure => ({
  status,
  entry: { code, message: "", ...(field && { field }) },
  text: `error.${code}`,
});
/** One that says how long to wait. */
export const wait = (
  code: string,
  retry_after: number,
  text: string,
  count: number,
): Failure => ({
  status: 429,
  entry: { code, message: "", retry_after },
  text,
  inputs: { count },
});

/** What any action can get, from `api`, from a proxy or from the network. */
export const COMMON: Failure[] = [
  refused(403, "request.origin_invalid"),
  {
    status: 500,
    entry: { code: "server.internal", message: "", request_id: "0193-ab" },
    text: "error.server.internal",
    inputs: { request_id: "0193-ab" },
  },
  { status: 502, text: "error.unknown" },
  { status: 429, text: "error.auth.busy" },
  { status: null, text: "error.no_connection" },
];
/** What any action with a form can get besides. */
export const FORM: Failure[] = [
  refused(400, "request.invalid"),
  refused(413, "request.body_too_large"),
  refused(429, "auth.busy"),
];
/** What any action that asks for the user's password can get besides. */
export const REAUTHENTICATION: Failure[] = [
  refused(403, "auth.wrong_password", "current_password"),
  wait("auth.too_many_attempts", 5, "error.wrong_passwords.seconds", 5),
  wait("auth.too_many_attempts", 61, "error.wrong_passwords.minutes", 2),
  wait("auth.locked", 900, "error.wrong_passwords.minutes", 15),
];

/**
 * Does `act` with each failure as the answer to its request: `place` shows
 * its text and no other, in the field it is about when it is about one.
 */
export async function failsSaying(
  page: Page,
  { address, method, failures, text, place, fields = {}, act }: Action,
) {
  let failure: Failure | undefined;
  await page.route(address, (route) => {
    if (!failure || route.request().method() !== method) {
      return route.fallback();
    }
    const { status, entry } = failure;
    if (status === null) {
      return route.abort();
    }
    return entry
      ? route.fulfill({ status, json: { errors: [entry] } })
      : route.fulfill({ status, body: "<html>From a proxy</html>" });
  });
  for (failure of failures) {
    await act();
    const message = text(failure.text, failure.inputs);
    await expect(place.getByRole("alert")).toHaveText([message]);
    for (const [name, field] of Object.entries(fields)) {
      const isWrong = failure.entry?.field === name;
      await expect(field).toHaveAttribute("aria-invalid", String(isWrong));
      if (isWrong) {
        await expect(field).toHaveAccessibleDescription(new RegExp(message));
      }
    }
  }
  await page.unroute(address);
}

interface Action {
  address: string;
  method: "POST" | "PATCH" | "DELETE";
  failures: Failure[];
  text: Texts;
  /** Where the error shows. */
  place: Locator;
  /** The form's, by the name `api` gives them. */
  fields?: Record<string, Locator>;
  act: () => Promise<unknown>;
}
