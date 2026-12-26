import { openAccount } from "./account";
import { expect, OWNER, test } from "./instance";

// As on a LAN: only localhost is a secure context over plain HTTP.
const HOST = "kura.local";
test.use({
  host: HOST,
  launchOptions: { args: [`--host-resolver-rules=MAP ${HOST} 127.0.0.1`] },
});

test("over plain HTTP a new key is copied the old way, or by hand", async ({
  page,
  kura,
}) => {
  await openAccount(page, kura);
  expect(await page.evaluate("isSecureContext")).toBe(false);
  expect(await page.evaluate("navigator.clipboard === undefined")).toBe(true);
  await page.getByRole("button", { name: "New API key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("nas");
  await dialog.getByLabel("Current password").fill(OWNER.password);
  await dialog.getByRole("button", { name: "Create" }).click();
  const field = dialog.getByLabel("API key");
  const secret = await field.inputValue();
  const copy = dialog.getByRole("button", { name: "Copy" });
  const status = dialog.getByRole("status");
  await page.evaluate(
    "document.addEventListener('copy', () => { window.copied = String(getSelection()); })",
  );
  await copy.click();
  await expect(status).toHaveText("Copied");
  expect(await page.evaluate("window.copied")).toBe(secret);

  await page.evaluate("document.execCommand = () => false");
  await copy.click();
  await expect(status).toHaveText("Copy it manually");
  await expect(field).toBeFocused();
  expect(await page.evaluate("String(getSelection())")).toBe(secret);
});
