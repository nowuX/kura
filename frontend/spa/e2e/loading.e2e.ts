import type { Page } from "@playwright/test";
import { expect, OWNER, photos, signIn, test } from "./instance";

/** Holds the answer to `path` until the returned function is called. */
async function hold(page: Page, path: string): Promise<() => void> {
  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(`**${path}`, async (route) => {
    await held;
    await route.continue();
  });
  return release;
}

function loading(page: Page) {
  return page.getByRole("main").getByRole("status");
}

/** The frame of the signed-in screens, with nothing of the user. */
async function expectAnonymousFrame(page: Page) {
  await expect(page.getByRole("link", { name: "Photos" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Upload" })).toBeDisabled();
  await expect(page.getByRole("button", { name: "Account menu" })).toHaveCount(
    0,
  );
  await expect(page.getByText(OWNER.name, { exact: true })).toHaveCount(0);
  await expect(page.getByRole("main")).toHaveCount(1);
}

test("the frame waits for the session, and so does every request", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();

  const release = await hold(page, "/api/v1/me");
  const requests: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith("/api/")) {
      requests.push(pathname);
    }
  });
  await page.goto(kura);
  await expect(loading(page)).toBeVisible();
  await expectAnonymousFrame(page);
  await expect(photos(page)).not.toBeAttached();
  expect(requests).toEqual(["/api/v1/me"]);

  release();
  await expect(photos(page)).toBeAttached();
  await expect(
    page.getByRole("button", { name: "Account menu" }),
  ).toBeVisible();
  await expect(loading(page)).toHaveCount(0);
});

test("without a session the frame is not even seen", async ({ page, kura }) => {
  await page.addInitScript({
    content: `
      window.frameSeen = false;
      new MutationObserver(() => {
        window.frameSeen ||= document.querySelector("nav") !== null;
      }).observe(document, { childList: true, subtree: true });
    `,
  });
  await page.goto(kura);
  await expect(page.getByLabel("User name")).toBeVisible();
  expect(await page.evaluate("frameSeen")).toBe(false);
});

test("a session that cannot be known fails inside the frame", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();

  await page.route("**/api/v1/me", (route) =>
    route.fulfill({
      status: 429,
      json: { errors: [{ code: "auth.busy", message: "" }] },
    }),
  );
  await page.goto(`${kura}/photos/0193`);
  await expect(page.getByRole("main").getByRole("alert")).toHaveText(
    "Too many attempts, wait a moment.",
  );
  await expectAnonymousFrame(page);

  await page.unroute("**/api/v1/me");
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(photos(page)).toBeAttached();
  await expect(page).toHaveURL(`${kura}/photos/0193`);
});

test("the login waits inside its card, without the form", async ({
  page,
  kura,
}) => {
  const release = await hold(page, "/api/v1/setup");
  await page.goto(`${kura}/login`);
  await expect(loading(page)).toBeVisible();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Source code" })).toBeVisible();
  await expect(page.getByRole("main")).toHaveCount(1);
  await expect(page.locator("form")).toHaveCount(0);
  release();
  await expect(page.getByLabel("User name")).toBeVisible();
  await expect(loading(page)).toHaveCount(0);
});

test("the setup waits inside its card, without the form", async ({
  page,
  instance,
}) => {
  const release = await hold(page, "/api/v1/setup");
  await page.goto(`${instance.url}/setup`);
  await expect(loading(page)).toBeVisible();
  await expect(
    page.getByRole("heading", { name: "Create the owner's account" }),
  ).toBeVisible();
  await expect(page.getByRole("main")).toHaveCount(1);
  await expect(page.locator("form")).toHaveCount(0);
  release();
  await expect(page.getByLabel("Setup code")).toBeVisible();
});

test("a login that cannot load fails inside its card", async ({
  page,
  kura,
}) => {
  const errors = [{ code: "auth.busy", message: "" }];
  await page.route("**/api/v1/setup", (route) =>
    route.fulfill({ status: 429, json: { errors } }),
  );
  await page.goto(`${kura}/login`);
  await expect(page.getByRole("main").getByRole("alert")).toBeVisible();
  await expect(page.locator("form")).toHaveCount(0);
  await page.unroute("**/api/v1/setup");
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.getByLabel("User name")).toBeVisible();
});
