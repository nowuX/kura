import { expect, logOut, OWNER, photos, signIn, test } from "./instance";

test("signing in and out", async ({ page, kura }) => {
  await page.goto(kura);
  await expect(page).toHaveURL(`${kura}/login?next=%2F`);

  await signIn(page, "a wrong password");
  await expect(page.getByRole("alert")).toHaveText(
    "Wrong user name or password.",
  );
  await expect(page.getByLabel("User name")).toHaveValue(OWNER.name);
  await signIn(page);
  await expect(page.getByRole("alert")).toHaveText(
    /^Too many failed attempts\. Try again in [1-5] seconds?\.$/,
  );

  // A failed sign-in makes the next one from this name and IP wait 5 s.
  await page.waitForTimeout(5_500);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await page.goto(`${kura}/login`);
  await expect(page).toHaveURL(`${kura}/`);

  await logOut(page);
  await expect(page).toHaveURL(`${kura}/login`);
  await expect(page.getByLabel("User name")).toBeVisible();
});

test("password managers know the fields", async ({ page, kura }) => {
  await page.goto(`${kura}/login`);
  await expect(page.getByLabel("User name")).toHaveAttribute(
    "autocomplete",
    "username",
  );
  await expect(page.getByLabel("Password")).toHaveAttribute(
    "autocomplete",
    "current-password",
  );
});

test("the tab has the logo as its icon", async ({ page, kura }) => {
  await page.goto(`${kura}/login`);
  const href = await page.locator('link[rel="icon"]').getAttribute("href");
  const icon = await page.request.get(`${kura}${href}`);
  expect(icon.headers()["content-type"]).toBe("image/svg+xml");
  expect(await icon.text()).toContain("<svg");
});

test("the source code is one click away", async ({ page, kura }) => {
  await page.goto(`${kura}/login`);
  await expect(page.getByRole("link", { name: "Source code" })).toHaveAttribute(
    "href",
    /^https?:\/\//,
  );
});

test("a busy server asks to wait", async ({ page, kura }) => {
  await page.route("**/api/v1/auth/login", (route) =>
    route.fulfill({
      status: 429,
      json: { errors: [{ code: "auth.busy", message: "", retry_after: 1 }] },
    }),
  );
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(page.getByRole("alert")).toHaveText(
    "Too many attempts, wait a moment.",
  );
});

test("a locked sign-in says how to go on", async ({ page, kura }) => {
  await page.route("**/api/v1/auth/login", (route) =>
    route.fulfill({
      status: 429,
      json: {
        errors: [{ code: "auth.locked", message: "", retry_after: 900 }],
      },
    }),
  );
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(page.getByRole("alert")).toHaveText(
    "Sign-in is locked for this account from this network. Try again in 15 minutes, or ask the server's owner to unlock it.",
  );
});

test("signing in goes back to the address it was asked from", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/photos/0193?a=1#b`);
  await expect(page).toHaveURL(/\/login\?next=/);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await expect(page).toHaveURL(`${kura}/photos/0193?a=1#b`);
});

for (const next of ["https://evil.test/", "//evil.test", "/\\evil.test"]) {
  test(`signing in never leads to ${next}`, async ({ page, kura }) => {
    await page.goto(`${kura}/login?next=${encodeURIComponent(next)}`);
    await signIn(page);
    await expect(photos(page)).toBeAttached();
    await expect(page).toHaveURL(`${kura}/`);
  });
}

test("a session ended elsewhere leads to the login and back", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/photos/0193`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  // Ends this session without the page hearing of it.
  const answer = await page.request.post(`${kura}/api/v1/auth/logout`, {
    headers: { origin: kura },
  });
  expect(answer.status()).toBe(204);

  // The end of its event stream tells it.
  await expect(page).toHaveURL(`${kura}/login?next=%2Fphotos%2F0193`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await expect(page).toHaveURL(`${kura}/photos/0193`);
});

test("the other tabs follow signing out and in", async ({
  page,
  context,
  kura,
}) => {
  await page.goto(`${kura}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  const other = await context.newPage();
  await other.goto(`${kura}/photos/0193`);
  await expect(photos(other)).toBeAttached();

  await logOut(page);
  await expect(other).toHaveURL(`${kura}/login?next=%2Fphotos%2F0193`);
  await expect(page).toHaveURL(`${kura}/login`);

  await signIn(other);
  await expect(photos(other)).toBeAttached();
  await expect(photos(page)).toBeAttached();
});

test("going back after signing out shows nothing", async ({ page, kura }) => {
  await page.goto(`${kura}/photos/0193`);
  await signIn(page);
  await page.getByRole("link", { name: "Go to Photos" }).click();
  await expect(page).toHaveURL(`${kura}/`);
  await logOut(page);
  await expect(page).toHaveURL(`${kura}/login`);
  await page.goBack();
  await expect(page).toHaveURL(`${kura}/login?next=%2Fphotos%2F0193`);
  await expect(page.getByLabel("User name")).toBeVisible();
  await expect(photos(page)).not.toBeAttached();
});

test("the language is chosen before signing in and stays", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/login`);
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
  await page.getByLabel("Language").selectOption("Español");
  await expect(page.getByLabel("Usuario")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("lang", "es");
  await page.reload();
  await expect(page.getByLabel("Usuario")).toBeVisible();
  await page.getByLabel("Idioma").selectOption("Automático");
  await expect(page.getByLabel("User name")).toBeVisible();
});

test("the licenses of what the web includes are served with it", async ({
  page,
  kura,
}) => {
  const notices = await page.request.get(`${kura}/THIRD-PARTY-LICENSES`);
  expect(notices.headers()["content-type"]).toBe("text/plain; charset=utf-8");
  const text = await notices.text();
  for (const name of [
    // Bundled, from a package with a license file and from one without.
    "react",
    "photoswipe",
    "thumbhash",
    // Copied into the bundle.
    "@hey-api/openapi-ts",
    "@inlang/paraglide-js",
    "shadcn-ui",
    "tailwindcss",
  ]) {
    expect(text).toMatch(new RegExp(`^${name}( [0-9.]+)? \\(MIT\\)$`, "m"));
  }
});
