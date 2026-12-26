import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import type { Page } from "@playwright/test";
import type { FailedJob, Jobs } from "../src/api/types.gen";
import { catalog } from "./catalog";
import {
  COMMON,
  FORM,
  failsSaying,
  REAUTHENTICATION,
  refused,
} from "./failures";
import { goTo, IS_TOO_WIDE } from "./focus";
import { expect, OWNER, signIn, test } from "./instance";
import { BEA, createBea } from "./users";

const JOBS = "**/api/v1/admin/jobs";
const RETRY = "**/api/v1/admin/jobs/retry";
const REPROCESS = "**/api/v1/admin/jobs/reprocess-all";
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
const dialog = (page: Page) => page.getByRole("dialog");

/** Signs in without the form, on the jobs screen. */
async function openJobs(page: Page, kura: string) {
  const answer = await page.request.post(`${kura}/api/v1/auth/login`, {
    headers: { origin: kura },
    data: { user: OWNER.name, password: OWNER.password, kind: "session" },
  });
  expect(answer.status()).toBe(204);
  await page.goto(`${kura}/admin/jobs`);
}

const failed = (id: string, rest: Partial<FailedJob> = {}): FailedJob => ({
  id,
  file_name: `${id}.jpg`,
  type: "photo",
  attempts: 3,
  error: "could not be decoded",
  ...rest,
});

/** An answer of `api`, with nothing going on unless told. */
const answered = ({ counts, ...rest }: Answer = {}): Jobs => ({
  counts: {
    queued: 0,
    queued_interactive: 0,
    leased: 0,
    failed: rest.failed?.length ?? 0,
    ...counts,
  },
  workers: [{ id: "nas-1", free_slots: 4, leased: 0 }],
  leased: [],
  failed: [],
  history: [],
  ...rest,
});
type Answer = Partial<Omit<Jobs, "counts">> & {
  counts?: Partial<Jobs["counts"]>;
};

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
  await expect(section(page, "In progress")).toContainText(
    "No jobs in progress.",
  );
  expect(await page.evaluate("window.isSame")).toBe(true);
});

test("the counts, the workers and each list show, and no photo", async ({
  page,
  kura,
}) => {
  const jobs = answered({
    counts: { queued: 98_765, queued_interactive: 1_234, leased: 2, failed: 3 },
    workers: [
      { id: "attic-2", free_slots: 0, leased: 1 },
      { id: "nas-1", free_slots: 1, leased: 1 },
    ],
    leased: [
      { id: "a", worker_id: "attic-2", running_ms: 3_723_000 },
      { id: "b", worker_id: "nas-1", running_ms: 7_400 },
    ],
    failed: [
      failed("x", { file_name: "<b>beach</b>.jpg" }),
      failed("y", { type: "video", attempts: 1, error: "timed out" }),
    ],
  });
  await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
  await openJobs(page, kura);
  await expect(section(page, "Now").locator("dl > div")).toHaveText([
    "Queued98,7651,234 from the web, done first",
    "In progress2",
    "Failed3",
  ]);
  await expect(rows(page, "Workers")).toHaveText([
    "attic-20 free slots · 1 job in progress",
    "nas-11 free slot · 1 job in progress",
  ]);
  await expect(rows(page, "In progress")).toHaveText([
    "attic-2Running for 1:02:03",
    "nas-1Running for 0:07",
  ]);
  await expect(section(page, "Failed")).toContainText("The latest 2 of 3.");
  await expect(rows(page, "Failed")).toHaveText([
    "<b>beach</b>.jpgPhoto · 3 attemptscould not be decodedTry again",
    "y.jpgVideo · 1 attempttimed outTry again",
  ]);
  await expect(
    page.getByRole("main").locator("img, picture, video, canvas"),
  ).toHaveCount(0);
  // Only those of the tabs.
  await expect(page.getByRole("main").getByRole("link")).toHaveText([
    "Users",
    "Jobs",
  ]);
});

test("it is asked for again every 5 s while it is open, and says what is empty", async ({
  page,
  kura,
}) => {
  await page.clock.install();
  let jobs = answered({ workers: [] });
  let requests = 0;
  await page.route(JOBS, (route) => {
    requests += 1;
    return route.fulfill({ json: jobs });
  });
  await openJobs(page, kura);
  await expect(section(page, "Workers")).toContainText(
    "No worker connected: nothing is processed until codec runs.",
  );
  await expect(section(page, "In progress")).toContainText(
    "No jobs in progress.",
  );
  await expect(section(page, "Failed")).toContainText("No failed jobs.");
  await expect(section(page, "Last 7 days")).toContainText(
    "Nothing processed in the last 7 days.",
  );
  await expect(page.getByRole("slider")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Retry all" })).toHaveCount(0);
  await expect(page.getByRole("main").getByRole("listitem")).toHaveCount(0);

  jobs = answered({ failed: [failed("x")] });
  const before = requests;
  await page.clock.runFor(4_000);
  expect(requests).toBe(before);
  await page.clock.runFor(1_100);
  await expect(rows(page, "Failed")).toHaveCount(1);
  await expect(rows(page, "Workers")).toHaveCount(1);
  await expect(section(page, "Workers")).not.toContainText("No worker");
  expect(requests).toBe(before + 1);

  await page.getByRole("link", { name: "Users", exact: true }).click();
  await expect(page.getByRole("table", { name: "Users" })).toBeVisible();
  const after = requests;
  await page.clock.runFor(20_000);
  expect(requests).toBe(after);
});

test("a job is retried alone, or every one, listed or not", async ({
  page,
  kura,
}) => {
  let jobs = answered({
    counts: { failed: 250 },
    failed: [failed("x"), failed("y"), failed("z")],
  });
  await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
  const sent: unknown[] = [];
  let answer = () => {};
  await page.route(RETRY, async (route) => {
    sent.push(route.request().postDataJSON());
    await new Promise<void>((resolve) => {
      answer = resolve;
    });
    await route.fulfill({ status: 204 });
  });
  await openJobs(page, kura);
  const retry = (name: string) =>
    page.getByRole("button", { name: `Retry ${name}`, exact: true });
  await goTo(page, retry("y.jpg"));
  await page.keyboard.press("Enter");
  await expect(retry("y.jpg")).toBeDisabled();
  await expect(retry("x.jpg")).toBeEnabled();
  jobs = answered({
    counts: { failed: 249, queued: 1 },
    failed: [failed("x"), failed("z")],
  });
  answer();
  await expect(rows(page, "Failed")).toHaveCount(2);
  await expect(count(page, "Queued")).toHaveText("1");
  await expect(section(page, "Failed")).toBeFocused();

  // From there, it is the next stop.
  await page.keyboard.press("Tab");
  await expect(retry("all")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(retry("all")).toBeDisabled();
  jobs = answered({ counts: { queued: 250 } });
  answer();
  await expect(section(page, "Failed")).toContainText("No failed jobs.");
  await expect(count(page, "Queued")).toHaveText("250");
  await expect(section(page, "Failed")).toBeFocused();
  expect(sent).toEqual([{ ids: ["y"] }, { all_failed: true }]);
});

test("everything is queued again, with the password", async ({
  page,
  kura,
}) => {
  let jobs = answered();
  await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
  await openJobs(page, kura);
  const button = page.getByRole("button", { name: "Reprocess everything" });
  const submit = dialog(page).getByRole("button", {
    name: "Reprocess everything",
  });
  const password = dialog(page).getByLabel("Your password");
  await button.click();
  await expect(dialog(page)).toHaveAccessibleName(
    "Reprocess every photo and video?",
  );
  await expect(dialog(page)).toHaveAccessibleDescription(/^The thumbnails/);
  await expect(password).toBeFocused();
  await password.fill("a wrong password");
  await submit.click();
  await expect(dialog(page).getByRole("alert")).toHaveText("Wrong password.");
  await dialog(page).getByRole("button", { name: "Cancel" }).click();
  await expect(button).toBeFocused();

  // Nothing of it is left the next time. A wrong one makes the next wait 5 s.
  await page.waitForTimeout(5_500);
  await button.click();
  await expect(dialog(page).getByRole("alert")).toHaveCount(0);
  await expect(password).toHaveValue("");
  await password.fill(OWNER.password);
  jobs = answered({ counts: { queued: 9 } });
  const answer = page.waitForResponse(REPROCESS);
  await submit.click();
  expect((await answer).status()).toBe(204);
  await expect(dialog(page)).toHaveCount(0);
  await expect(button).toBeFocused();
  // At once, not with the next refresh.
  await expect(count(page, "Queued")).toHaveText("9", { timeout: 2_000 });
});

/** What ended in the last week, for a browser in New York on June 11. */
const WEEK = [
  // Before the first of its days there.
  { hour: "2026-06-05T03:00:00.000Z", photos: 900, videos: 0, failed: 0 },
  { hour: "2026-06-05T04:00:00.000Z", photos: 120, videos: 8, failed: 0 },
  { hour: "2026-06-08T15:00:00.000Z", photos: 5300, videos: 700, failed: 57 },
  // Still the 10th there.
  { hour: "2026-06-11T03:00:00.000Z", photos: 1450, videos: 160, failed: 4 },
  { hour: "2026-06-11T04:00:00.000Z", photos: 2100, videos: 410, failed: 9 },
];
const NOON = new Date("2026-06-11T16:00:00Z");
const chart = (page: Page) => page.getByRole("slider");

test.describe("the last 7 days", () => {
  test.use({ timezoneId: "America/New_York" });

  test("show by local day, with the numbers of each", async ({
    page,
    kura,
  }) => {
    await page.clock.setFixedTime(NOON);
    const jobs = answered({ history: WEEK });
    await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
    await openJobs(page, kura);
    const week = section(page, "Last 7 days");
    await expect(week).toContainText("10,248photos and videos processed");
    await expect(week.locator("dl > div")).toHaveText([
      "Photos8,97087.5% of what was processed",
      "Videos1,27812.5% of what was processed",
      "Failed70",
    ]);
    await expect(
      week.getByRole("table", { name: "Processed by day" }).getByRole("row"),
    ).toHaveText([
      "DayPhotosVideosFailed",
      "Jun 512080",
      "Jun 6000",
      "Jun 7000",
      "Jun 85,30070057",
      "Jun 9000",
      "Jun 101,4501604",
      "Jun 112,1004109",
    ]);

    // With the mouse, the closest day.
    const tip = chart(page).getByText("Jun 8", { exact: true });
    const box = await chart(page).boundingBox();
    if (!box) {
      throw new Error("no chart");
    }
    await page.mouse.move(box.x + box.width * 0.46, box.y + 20);
    await expect(tip).toBeVisible();
    await expect(chart(page)).toHaveText("Jun 8Photos5,300Videos700Failed57");
    await page.mouse.move(box.x + 1, box.y + 20);
    await expect(chart(page)).toHaveText("Jun 5Photos120Videos8Failed0");
    await page.mouse.move(box.x, box.y - 40);
    await expect(chart(page)).toHaveText("");

    // With the keyboard, from today.
    await goTo(page, chart(page));
    await expect(chart(page)).toHaveAttribute(
      "aria-valuetext",
      "Jun 11. Photos: 2,100. Videos: 410. Failed: 9.",
    );
    await page.keyboard.press("ArrowRight");
    await expect(chart(page)).toHaveText("Jun 11Photos2,100Videos410Failed9");
    await page.keyboard.press("ArrowLeft");
    await expect(chart(page)).toHaveText("Jun 10Photos1,450Videos160Failed4");
    await page.keyboard.press("Home");
    await page.keyboard.press("ArrowLeft");
    await expect(chart(page)).toHaveAttribute(
      "aria-valuetext",
      "Jun 5. Photos: 120. Videos: 8. Failed: 0.",
    );
    await page.keyboard.press("End");
    await expect(chart(page)).toHaveAttribute("aria-valuenow", "6");
    await page.keyboard.press("Tab");
    await expect(chart(page)).toHaveText("");
  });

  test("move on to a new day by themselves", async ({ page, kura }) => {
    await page.clock.install({ time: NOON });
    const jobs = answered({ history: WEEK });
    await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
    await openJobs(page, kura);
    const days = section(page, "Last 7 days").locator("tbody th");
    await expect(days.last()).toHaveText("Jun 11");
    await page.clock.fastForward("12:00:00");
    await page.clock.runFor(6_000);
    await expect(days.last()).toHaveText("Jun 12");
    await expect(days.first()).toHaveText("Jun 6");
  });
});

test("it is not there for anyone but the owner", async ({ page, kura }) => {
  await openJobs(page, kura);
  await expect(section(page, "Workers")).toBeVisible();
  await createBea(page, kura);
  await page.context().clearCookies();
  const requests: string[] = [];
  page.on("request", (request) => requests.push(request.url()));
  await page.goto(`${kura}/login?next=/admin/jobs`);
  await signIn(page, BEA.password, BEA.name);
  await expect(
    page.getByRole("heading", { name: "Nothing here" }),
  ).toBeVisible();
  await expect(page).toHaveURL(`${kura}/admin/jobs`);
  await expect(section(page, "Workers")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Jobs" })).toHaveCount(0);
  expect(requests.filter((url) => url.includes("/api/v1/admin"))).toEqual([]);
});

test("jobs that cannot be loaded say so, and can be tried again", async ({
  page,
  kura,
}) => {
  await page.clock.install();
  await page.route(JOBS, (route) =>
    route.fulfill({
      status: 429,
      json: { errors: [{ code: "auth.busy", message: "" }] },
    }),
  );
  await openJobs(page, kura);
  const alert = page.getByRole("main").getByRole("alert");
  await expect(alert).toHaveText("Too many attempts, wait a moment.");
  await expect(
    page.getByRole("button", { name: "Reprocess everything" }),
  ).toBeVisible();
  // The button keeps its place until it is used.
  const again = page.getByRole("button", { name: "Try again" });
  await again.focus();
  await page.clock.runFor(12_000);
  await expect(again).toBeFocused();
  await page.unroute(JOBS);
  await again.click();
  await expect(section(page, "Workers")).toBeVisible();
});

for (const locale of ["en", "es"] as const) {
  test.describe(`in ${locale}, on a phone`, () => {
    test.use({
      locale,
      viewport: { width: 320, height: 640 },
      hasTouch: true,
      timezoneId: "America/New_York",
    });
    const text = catalog(locale);

    test("a day of the chart shows with a finger, and fits", async ({
      page,
      kura,
    }) => {
      await page.clock.setFixedTime(NOON);
      const jobs = answered({
        history: WEEK.map((hour) => ({ ...hour, photos: hour.photos * 1000 })),
      });
      await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
      await openJobs(page, kura);
      const box = await chart(page).boundingBox();
      if (!box) {
        throw new Error("no chart");
      }
      for (let day = 0; day < 7; day += 1) {
        const x = Math.min((day / 6) * box.width, box.width - 1);
        await chart(page).tap({ position: { x, y: 100 } });
        const counts = chart(page).locator("div > div");
        await expect(counts).toContainText(text("photos"));
        // Whole, and without a scroll sideways.
        await expect(counts).toBeInViewport({ ratio: 1 });
        expect(await page.evaluate(IS_TOO_WIDE)).toBe(false);
      }
      await expect(chart(page)).toHaveAttribute("aria-valuenow", "6");
      await page.getByRole("heading", { name: text("workers") }).tap();
      await expect(chart(page)).toHaveText("");
    });

    test("what fails says why, and everything fits", async ({ page, kura }) => {
      const name = `${"a_very_long_name_".repeat(12)}.jpg`;
      const worker = `${"w".repeat(50)}-0123456789ab`;
      const jobs = answered({
        counts: { queued: 1_000_000, queued_interactive: 99_999, failed: 900 },
        workers: [{ id: worker, free_slots: 1, leased: 1 }],
        leased: [{ id: "a", worker_id: worker, running_ms: 36_000_000 }],
        failed: [
          failed("x", { file_name: name, error: "e".repeat(1024) }),
          failed("y"),
        ],
      });
      await page.route(JOBS, (route) => route.fulfill({ json: jobs }));
      await openJobs(page, kura);
      const place = section(page, text("jobs_failed"));
      const retry = place.getByRole("button", {
        name: text("retry_upload", { name }),
      });
      await expect(retry).toBeVisible();
      expect(await page.evaluate(IS_TOO_WIDE)).toBe(false);
      for (const box of await page.locator("main dl > div").all()) {
        expect(
          await box.evaluate((node) => node.scrollWidth <= node.clientWidth),
        ).toBe(true);
      }
      const action = { method: "POST", text } as const;
      await failsSaying(page, {
        ...action,
        address: RETRY,
        failures: [...COMMON, refused(400, "request.invalid")],
        place,
        act: () => retry.click(),
      });
      await failsSaying(page, {
        ...action,
        address: RETRY,
        failures: COMMON,
        // Its own, and not that of the row.
        place: place.locator("div").first(),
        act: () =>
          place.getByRole("button", { name: text("retry_all") }).click(),
      });
      expect(await page.evaluate(IS_TOO_WIDE)).toBe(false);

      await page.getByRole("button", { name: text("reprocess_all") }).click();
      const field = dialog(page).getByLabel(text("your_password"));
      await field.fill(OWNER.password);
      await failsSaying(page, {
        ...action,
        address: REPROCESS,
        failures: [
          ...COMMON,
          ...FORM,
          ...REAUTHENTICATION,
          refused(507, "server.storage_full"),
        ],
        place: dialog(page),
        fields: { current_password: field },
        act: () =>
          dialog(page)
            .getByRole("button", { name: text("reprocess_all") })
            .click(),
      });
      await expect(field).toHaveValue(OWNER.password);
    });
  });
}
