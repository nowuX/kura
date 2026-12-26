import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { Page } from "@playwright/test";
import { expect, OWNER, test } from "./instance";

const FIXTURES = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures",
);

const section = (page: Page, name: string) =>
  page.getByRole("region", { name, exact: true });
const rows = (page: Page, name: string) =>
  section(page, name).getByRole("listitem");
const count = (page: Page, state: string) =>
  section(page, "Now")
    .locator("dl > div")
    .filter({ has: page.getByText(state, { exact: true }) })
    .getByRole("definition")
    .first();
const show = (page: Page, view: string) =>
  page.getByRole("button", { name: view, exact: true }).click();
const speed = (page: Page) => page.getByRole("main").locator("dl > div");

/** Signs in without the form, on the jobs screen. */
async function openJobs(page: Page, kura: string) {
  const answer = await page.request.post(`${kura}/api/v1/auth/login`, {
    headers: { origin: kura },
    data: { user: OWNER.name, password: OWNER.password, kind: "session" },
  });
  expect(answer.status()).toBe(204);
  await page.goto(`${kura}/admin/jobs`);
}

/** Uploads from this very screen, with the button of the top bar. */
async function upload(page: Page, name: string, buffer: Buffer) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  const mimeType = "application/octet-stream";
  await (await chooser).setFiles({ name, mimeType, buffer });
}

test("an upload that fails shows up, and goes back to the queue, without reloading", async ({
  page,
  folder,
  kura,
}) => {
  test.setTimeout(60_000);
  await openJobs(page, kura);
  await expect(
    page.getByRole("link", { name: "Jobs", exact: true }),
  ).toHaveAttribute("aria-current", "page");
  // It may start after the screen, and shows with the next refresh.
  await expect(rows(page, "Workers")).toHaveText(
    [/^.+-[0-9a-f]{12}1 free slot · 0 jobs in progress$/],
    { timeout: 15_000 },
  );
  await expect(section(page, "Failed")).toContainText("No failed jobs.");
  await page.evaluate("window.isSame = true");

  // A valid header with nothing to decode after it.
  const photo = await readFile(join(FIXTURES, "lossy.webp"));
  await upload(page, "broken.webp", photo.subarray(0, 40));
  const database = new DatabaseSync(join(folder, "data/db/kura.sqlite"), {
    // While `api` writes.
    timeout: 5_000,
  });
  try {
    await expect
      .poll(() => database.prepare("SELECT attempts, state FROM jobs").all())
      .toEqual([{ attempts: 1, state: "queued" }]);
    // The minutes between attempts go by.
    database.exec("UPDATE jobs SET attempts = 2, run_after = 0");
  } finally {
    database.close();
  }
  // Wakes the worker up.
  await upload(page, "fine.jpg", await readFile(join(FIXTURES, "plain.jpg")));

  const row = rows(page, "Failed");
  await expect(row).toHaveCount(1, { timeout: 15_000 });
  await expect(row).toContainText("broken.webpPhoto · 3 attempts");
  await expect(row.locator("p").last()).toHaveText(/\w+/);
  // The other one alone was processed.
  await expect(section(page, "Queue")).toContainText("Nothing to process.");
  await expect(speed(page)).toHaveText([
    /^Speed in the last minute[\d.]+ files\/s$/,
    /^Average of the last 100[\d.]+s per file$/,
  ]);
  await show(page, "7 days");
  await expect(count(page, "Failed")).toHaveText("1");
  // Its earlier attempts do not count.
  const week = section(page, "Last 7 days");
  await expect(week).toContainText("1photos and videos processed", {
    timeout: 15_000,
  });
  await expect(week.locator("tbody tr").last()).toHaveText(/ \d+101$/);
  await expect(count(page, "Queued")).toHaveText("0", { timeout: 15_000 });
  // It covers the end of the list until it is closed.
  const uploads = section(page, "Uploads");
  await uploads.getByRole("button", { name: "Close" }).click();
  await row.getByRole("button", { name: "Retry broken.webp" }).click();
  await expect(row).toHaveCount(0);
  await expect(section(page, "Failed")).toBeFocused();
  await expect(count(page, "Failed")).toHaveText("0");
  // It fails again, and waits for its second attempt.
  await expect(count(page, "Queued")).toHaveText("1", { timeout: 15_000 });
  await show(page, "Live");
  await expect(rows(page, "Queue")).toHaveText([
    /^1broken\.webpPhoto · tries again in (0:\d\d|1:00)$/,
  ]);
  expect(await page.evaluate("window.isSame")).toBe(true);
});

/** What ended in the last week, for a browser in New York on June 11. */
