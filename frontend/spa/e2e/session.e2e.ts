import { expect, logOut, photos, signIn, test } from "./instance";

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
