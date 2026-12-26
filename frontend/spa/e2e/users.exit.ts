// The exit tests of 0.5 (design/roadmap.md), against the Compose stack.

import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Locator, Page, Request } from "@playwright/test";
import type { User } from "../src/api/types.gen";
import { setUpOwner, test } from "./compose";
import { expect, OWNER, photos, signIn } from "./instance";
import { thumbnails } from "./library";
import { BEA, createBea, row } from "./users";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);

async function upload(page: Page, file: string) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(join(FIXTURES, file));
  await expect(page.getByRole("region", { name: "Uploads" })).toContainText(
    "Uploaded: 1",
  );
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 20_000 });
}

/** The ids of the photos that user can see. */
async function ids(page: Page, url: string): Promise<string[]> {
  const cells = page.locator("main [data-asset-id]");
  await page.goto(url);
  await expect(cells).toHaveCount(1);
  const id = await cells.first().getAttribute("data-asset-id");
  return id === null ? [] : [id];
}

/** The ids of the users who are not the owner. */
async function others(page: Page, url: string): Promise<string[]> {
  const answer = await page.request.get(`${url}/api/v1/admin/users`);
  const { items }: { items: User[] } = await answer.json();
  return items.filter((user) => !user.is_owner).map(({ id }) => id);
}

async function choose(page: Page, action: string) {
  await page.getByRole("button", { name: `Actions for ${BEA.name}` }).click();
  await page.getByRole("menuitem", { name: action, exact: true }).click();
}

test("the owner creates, unlocks and disables a user, who has a library of their own", async ({
  page,
  playwright,
  stack,
}) => {
  test.setTimeout(120_000);
  await setUpOwner(page, stack);
  await upload(page, "full-exif.jpg");
  await page.goto(`${stack.url}/admin/users`);
  await page.getByRole("button", { name: "New user" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("User name").fill(BEA.name);
  await dialog.getByLabel("Password", { exact: true }).fill(BEA.password);
  await dialog.getByLabel("Your password").fill(OWNER.password);
  await dialog.getByRole("button", { name: "Create" }).click();
  await expect(row(page, BEA.name)).toContainText("Active");

  const browser = await playwright.chromium.launch();
  try {
    const theirs = await browser.newPage({ locale: "en-US" });
    await theirs.goto(`${stack.url}/login`);
    await signIn(theirs, BEA.password, BEA.name);
    await expect(photos(theirs)).toBeAttached();
    await expect(theirs.getByText("No photos yet")).toBeVisible();
    await upload(theirs, "plain.jpg");
    const [mine] = await ids(page, stack.url);
    const [bea] = await ids(theirs, stack.url);
    expect(bea).not.toBe(mine);
    const other = await theirs.request.get(
      `${stack.url}/api/v1/assets/${mine}`,
    );
    expect(other.status()).toBe(404);

    // From another browser: three wrong passwords, with their waits.
    const guesser = await browser.newPage({ locale: "en-US" });
    await guesser.goto(`${stack.url}/login`);
    const alert = guesser.getByRole("alert");
    for (const wait of [5_500, 30_500, 0]) {
      await signIn(guesser, "a wrong password", BEA.name);
      await expect(alert).toHaveText("Wrong user name or password.");
      await guesser.waitForTimeout(wait);
    }
    await signIn(guesser, BEA.password, BEA.name);
    await expect(alert).toContainText("Sign-in is locked");

    await page.goto(`${stack.url}/admin/users`);
    await expect(row(page, BEA.name)).toContainText("Sign-in locked");
    await choose(page, "Unlock sign-in");
    await dialog.getByLabel("Your password").fill(OWNER.password);
    await dialog.getByRole("button", { name: "Unlock sign-in" }).click();
    await expect(row(page, BEA.name)).not.toContainText("Sign-in locked");
    await signIn(guesser, BEA.password, BEA.name);
    await expect(photos(guesser)).toBeAttached();

    await choose(page, "Disable");
    const question = page.getByRole("alertdialog");
    await expect(question.locator("input")).toHaveCount(0);
    await question.getByRole("button", { name: "Disable" }).click();
    await expect(row(page, BEA.name)).toContainText("Disabled");
    await expect(theirs).toHaveURL(/\/login/);
    await expect(guesser).toHaveURL(/\/login/);
  } finally {
    await browser.close();
  }
});

test("deleting a user with a backup shows its path, and the backup is there", async ({
  page,
  playwright,
  folder,
  stack,
}) => {
  test.slow();
  await setUpOwner(page, stack);
  await upload(page, "full-exif.jpg");
  await createBea(page, stack.url);
  const browser = await playwright.chromium.launch();
  try {
    const theirs = await browser.newPage({ locale: "en-US" });
    await theirs.goto(`${stack.url}/login`);
    await signIn(theirs, BEA.password, BEA.name);
    await upload(theirs, "plain.jpg");

    await page.goto(`${stack.url}/admin/users`);
    await choose(page, "Delete");
    const dialog = page.getByRole("dialog");
    await dialog.getByLabel("Type the user name to confirm").fill(BEA.name);
    await dialog.getByLabel("Your password").fill(OWNER.password);
    await dialog.getByRole("button", { name: "Delete" }).click();
    const field = dialog.getByLabel("Backup");
    await expect(field).toHaveValue(
      /^\/data\/exports\/[0-9a-f-]{36}-\d{4}-\d{2}-\d{2}$/,
    );
    const path = await field.inputValue();
    await dialog.getByRole("button", { name: "Close" }).click();
    await expect(theirs).toHaveURL(/\/login/);
    await expect(row(page, BEA.name)).toHaveCount(0, { timeout: 20_000 });

    const copy = join(folder, "copy");
    await stack.compose("cp", `api:${path}`, copy);
    const saved = JSON.parse(await readFile(join(copy, "user.json"), "utf8"));
    expect(saved).toMatchObject({
      user: { name: BEA.name },
      assets: [{ file_name: "plain.jpg" }],
    });
    const original = await readFile(join(copy, saved.assets[0].path));
    expect(original).toEqual(await readFile(join(FIXTURES, "plain.jpg")));
    expect(await readdir(copy)).toHaveLength(2);
    // The owner's library is untouched.
    expect(await ids(page, stack.url)).toHaveLength(1);
  } finally {
    await browser.close();
  }
});

test("each re-authenticated action asks for the password", async ({
  page,
  playwright,
  stack,
}) => {
  test.setTimeout(180_000);
  await setUpOwner(page, stack);
  await upload(page, "full-exif.jpg");
  await createBea(page, stack.url);
  const [bea] = await others(page, stack.url);

  /** What the server answers without a password. */
  const withoutPassword = async (method: string, path: string, data = {}) => {
    const answer = await page.request.fetch(`${stack.url}/api/v1/${path}`, {
      method,
      headers: { origin: stack.url },
      data,
    });
    expect(answer.status(), path).toBe(400);
  };
  /** Submits with no password, which sends nothing, and then with it. */
  const confirm = async (place: Locator, action: string, password: string) => {
    const field = place.locator("input[name=current_password]");
    await expect(field).toHaveValue("");
    const sent: string[] = [];
    const note = (request: Request) => {
      if (request.method() !== "GET") {
        sent.push(request.url());
      }
    };
    page.on("request", note);
    await place.getByRole("button", { name: action, exact: true }).click();
    await expect(field).toBeFocused();
    page.off("request", note);
    expect(sent, action).toEqual([]);
    await field.fill(password);
    await place.getByRole("button", { name: action, exact: true }).click();
  };
  const dialog = page.getByRole("dialog");

  const browser = await playwright.chromium.launch();
  try {
    // Meanwhile, three wrong passwords for Bea, with their waits.
    const guesser = await browser.newPage({ locale: "en-US" });
    const locked = (async () => {
      await guesser.goto(`${stack.url}/login`);
      for (const wait of [5_500, 30_500, 0]) {
        await signIn(guesser, "a wrong password", BEA.name);
        await expect(guesser.getByRole("alert")).toHaveText(
          "Wrong user name or password.",
        );
        await guesser.waitForTimeout(wait);
      }
    })();

    await page.goto(`${stack.url}/account`);
    await withoutPassword("POST", "tokens", { name: "nas" });
    await page.getByRole("button", { name: "New API key" }).click();
    await dialog.getByLabel("Name").fill("nas");
    await confirm(dialog, "Create", OWNER.password);
    await expect(dialog.getByLabel("API key")).toHaveValue(/\w+/);
    await dialog.getByRole("button", { name: "Close" }).click();

    const password = "another horse battery";
    await withoutPassword("POST", "me/password", { new: password });
    const change = page.getByRole("region", { name: "Password" });
    await change.getByLabel("New password").fill(password);
    await confirm(change, "Change password", OWNER.password);
    await expect(change.getByRole("status")).toHaveText("Password changed.");

    const carl = { name: "Carl", password: "a password for carl" };
    await page.goto(`${stack.url}/admin/users`);
    await withoutPassword("POST", "admin/users", carl);
    await page.getByRole("button", { name: "New user" }).click();
    await dialog.getByLabel("User name").fill(carl.name);
    await dialog.getByLabel("Password", { exact: true }).fill(carl.password);
    await confirm(dialog, "Create", password);
    await expect(row(page, carl.name)).toContainText("Active");

    await locked;
    await page.reload();
    await expect(row(page, BEA.name)).toContainText("Sign-in locked");
    await withoutPassword("POST", `admin/users/${bea}/unlock`);
    await choose(page, "Unlock sign-in");
    await confirm(dialog, "Unlock sign-in", password);
    await expect(row(page, BEA.name)).not.toContainText("Sign-in locked");

    // The only one that does not.
    await choose(page, "Disable");
    const question = page.getByRole("alertdialog");
    await question.getByRole("button", { name: "Disable" }).click();
    await expect(row(page, BEA.name)).toContainText("Disabled");
    await withoutPassword("PATCH", `admin/users/${bea}`, { disabled: false });
    await choose(page, "Enable");
    await confirm(dialog, "Enable", password);
    await expect(row(page, BEA.name)).toContainText("Active");

    const next = "a new password for bea";
    await withoutPassword("POST", `admin/users/${bea}/password`, {
      password: next,
    });
    await choose(page, "Reset password");
    await dialog.getByLabel("New password").fill(next);
    await confirm(dialog, "Reset password", password);
    await expect(dialog).toHaveCount(0);

    await withoutPassword("POST", `admin/users/${bea}/delete`);
    await choose(page, "Delete");
    await dialog.getByLabel("Save a backup on the server first").uncheck();
    await dialog.getByLabel("Type the user name to confirm").fill(BEA.name);
    await confirm(dialog, "Delete", password);
    await expect(row(page, BEA.name)).toHaveCount(0, { timeout: 20_000 });
  } finally {
    await browser.close();
  }

  // Stopped, so what is queued stays in the queue.
  await stack.compose("stop", "codec");
  await page.getByRole("link", { name: "Jobs", exact: true }).click();
  await expect(page.getByText("No worker connected")).toBeVisible({
    timeout: 15_000,
  });
  await withoutPassword("POST", "admin/jobs/reprocess-all");
  const queued = page
    .getByRole("region", { name: "Now" })
    .locator("dl > div")
    .first();
  await expect(queued).toContainText("Queued0");
  await page.getByRole("button", { name: "Reprocess everything" }).click();
  await confirm(dialog, "Reprocess everything", "another horse battery");
  await expect(queued).toContainText("Queued1");
  await stack.compose("start", "codec");
  await expect(queued).toContainText("Queued0", { timeout: 30_000 });
  await expect(page.getByText("No failed jobs.")).toBeVisible();
});
