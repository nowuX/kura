import { expect, OWNER, photos, signIn, test } from "./instance";

test("the first visit creates the owner and signs them in", async ({
  page,
  instance,
}) => {
  await page.goto(instance.url);
  await expect(page).toHaveURL(`${instance.url}/setup`);

  const code = page.getByLabel("Setup code");
  const name = page.getByLabel("User name");
  const password = page.getByLabel("Password", { exact: true });
  const create = page.getByRole("button", { name: "Create account" });

  await code.fill("0".repeat(32));
  await name.fill(OWNER.name);
  await password.fill("short");
  await create.click();
  await expect(page.getByText("Wrong setup code.")).toBeVisible();
  await expect(code).toHaveAttribute("aria-invalid", "true");
  await expect(password).toHaveAttribute("aria-invalid", "false");

  await code.fill(` ${instance.setupCode.toUpperCase()} `);
  await create.click();
  await expect(page.getByText("The password is too short.")).toBeVisible();
  await expect(code).toHaveAttribute("aria-invalid", "false");
  await expect(password).toHaveAttribute("aria-invalid", "true");

  await password.fill(OWNER.password);
  await expect(password).toHaveAttribute("type", "password");
  await page.getByRole("button", { name: "Show password" }).click();
  await expect(password).toHaveAttribute("type", "text");
  await expect(password).toHaveValue(OWNER.password);
  await page.getByRole("button", { name: "Hide password" }).click();

  await create.click();
  await expect(photos(page)).toBeAttached();
  await expect(page).toHaveURL(`${instance.url}/`);
});

test("the setup is unreachable once there is an owner", async ({
  page,
  kura,
}) => {
  await page.goto(`${kura}/setup`);
  await expect(page).toHaveURL(/\/login$/);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await page.goto(`${kura}/setup`);
  await expect(page).toHaveURL(`${kura}/`);
});

test("a setup someone else finished leads to the login", async ({
  page,
  request,
  instance,
}) => {
  await page.goto(`${instance.url}/setup`);
  const answer = await request.post(`${instance.url}/api/v1/setup`, {
    headers: { origin: instance.url },
    data: { code: instance.setupCode, ...OWNER },
  });
  expect(answer.status()).toBe(204);
  await page.getByLabel("Setup code").fill(instance.setupCode);
  await page.getByLabel("User name").fill("Eve");
  await page.getByLabel("Password", { exact: true }).fill(OWNER.password);
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(page).toHaveURL(/\/login$/);
});
