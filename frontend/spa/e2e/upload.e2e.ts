import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, logOut, photos, signIn, test } from "./instance";

const PLAIN = join(
  import.meta.dirname,
  "../../../backend/common/tests/fixtures/plain.jpg",
);

/** A photo unlike any other: what follows a JPEG's end is not read. */
async function photo(name: string) {
  const buffer = Buffer.concat([await readFile(PLAIN), Buffer.from(name)]);
  return { name, mimeType: "image/jpeg", buffer };
}

function photoFiles(count: number, prefix = "photo") {
  return Promise.all(
    Array.from({ length: count }, (_, i) => photo(`${prefix}-${i}.jpg`)),
  );
}

async function choose(
  page: Page,
  files: { name: string; mimeType: string; buffer: Buffer }[],
) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(files);
}

async function open(page: Page, url: string) {
  await page.goto(`${url}/login`);
  await signIn(page);
  await expect(photos(page)).toBeAttached();
  await expect(page.getByText("No photos yet")).toBeVisible();
}

/** Answers `GET /api/v1/server` with other limits. */
async function limitUploads(
  page: Page,
  limits: { max_upload_size?: number; uploads_per_user?: number },
) {
  await page.route("**/api/v1/server", async (route) => {
    const response = await route.fetch();
    await route.fulfill({
      response,
      json: { ...(await response.json()), ...limits },
    });
  });
}

/** An error answer of `api` with its code. */
function refusal(status: number, code: string) {
  return { status, json: { errors: [{ code, message: code }] } };
}

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

function thumbnails(page: Page) {
  return page.locator('main img[src*="/thumb?"]');
}

/** Drops files on the page as if dragged from outside it. */
async function drop(page: Page, names: string[], isOwn = false) {
  const bytes = [...(await readFile(PLAIN))];
  await page.evaluate(
    `(() => {
      const transfer = new DataTransfer();
      for (const name of ${JSON.stringify(names)}) {
        const bytes = new Uint8Array(${JSON.stringify(bytes)});
        transfer.items.add(new File([bytes, name], name, { type: "image/jpeg" }));
      }
      const tell = (type) => document.querySelector("main").dispatchEvent(
        new DragEvent(type, { dataTransfer: transfer, bubbles: true, cancelable: true }),
      );
      if (${isOwn}) tell("dragstart");
      tell("dragover");
      tell("drop");
    })()`,
  );
}

test("chosen files upload and show up by themselves", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await choose(page, await photoFiles(6));
  await expect(panel(page)).toContainText("Uploaded: 6");
  await expect(panel(page)).toContainText("Uploads finished");
  // Nothing reloads: the events bring the photos, and then their thumbnails.
  await expect(thumbnails(page)).toHaveCount(6, { timeout: 20_000 });

  await panel(page).getByRole("button", { name: "Close" }).click();
  await expect(panel(page)).toHaveCount(0);
});

test("the picker shows only the supported formats", async ({ page, kura }) => {
  await open(page, kura);
  const accept = await page
    .locator('input[type="file"]')
    .getAttribute("accept");
  expect(accept?.split(",")).toEqual(
    expect.arrayContaining([
      "image/jpeg",
      "image/png",
      "image/webp",
      "video/mp4",
      "video/quicktime",
      ".jpg",
      ".mp4",
      ".mov",
    ]),
  );
});

test("files dropped from outside upload, and nothing of the page does", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await drop(page, ["own.jpg"], true);
  await expect(panel(page)).toHaveCount(0);
  await page.mouse.move(300, 300);
  await drop(page, ["a.jpg", "b.jpg"]);
  await expect(panel(page)).toContainText("Uploaded: 2");
});

test("a file that fails says why and can be retried", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  let failing = true;
  await page.route("**/api/v1/assets?*", (route) =>
    failing && route.request().url().includes("bad")
      ? route.abort()
      : route.continue(),
  );
  await choose(page, [await photo("good.jpg"), await photo("bad.jpg")]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(panel(page)).toContainText("Failed: 1");
  await expect(panel(page)).toContainText("Could not reach the server.");
  failing = false;
  await page.getByRole("button", { name: "Retry bad.jpg" }).click();
  await expect(panel(page)).toContainText("Uploaded: 2");
  await expect(panel(page)).not.toContainText("Failed");
});

test("what is already there or not accepted is counted, not failed", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await choose(page, [await photo("a.jpg")]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await panel(page).getByRole("button", { name: "Close" }).click();
  await choose(page, [
    await photo("a.jpg"),
    { name: "n.jpg", mimeType: "image/jpeg", buffer: Buffer.from("text") },
  ]);
  await expect(panel(page)).toContainText("Uploads finished");
  await expect(panel(page)).toContainText("Already present: 1");
  await expect(panel(page)).toContainText("Unsupported: 1");
  await expect(panel(page)).not.toContainText("Failed");
  await expect(panel(page).getByRole("listitem")).toHaveCount(2);
});

test("the server's limits skip files too large and cap the uploads at once", async ({
  page,
  kura,
}) => {
  const small = await photo("small.jpg");
  await limitUploads(page, {
    max_upload_size: small.buffer.length + 10,
    uploads_per_user: 1,
  });
  const held: (() => Promise<void>)[] = [];
  let isHolding = true;
  await page.route("**/api/v1/assets?*", (route) =>
    isHolding ? held.push(() => route.continue()) : route.continue(),
  );
  await open(page, kura);
  const large = {
    ...(await photo("large.jpg")),
    buffer: Buffer.concat([small.buffer, Buffer.alloc(100)]),
  };
  await choose(page, [large, small, await photo("other.jpg")]);
  await expect(panel(page)).toContainText("Too large: 1");
  await expect(panel(page)).toContainText("Queued: 1");
  await expect.poll(() => held.length).toBe(1);
  isHolding = false;
  await Promise.all(held.map((go) => go()));
  await expect(panel(page)).toContainText("Uploaded: 2");
  await expect(panel(page)).toContainText("Too large: 1");
});

test("too many uploads at once are tried again", async ({ page, kura }) => {
  let refusals = 1;
  await page.route("**/api/v1/assets?*", (route) =>
    refusals-- > 0
      ? route.fulfill(refusal(429, "asset.too_many_uploads"))
      : route.continue(),
  );
  await open(page, kura);
  await choose(page, [await photo("a.jpg")]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(panel(page)).not.toContainText("Failed");
});

test("a resolution too large is counted, not failed", async ({
  page,
  kura,
}) => {
  await page.route("**/api/v1/assets?*", (route) =>
    route.fulfill(refusal(413, "asset.too_many_pixels")),
  );
  await open(page, kura);
  await choose(page, [await photo("huge.jpg")]);
  await expect(panel(page)).toContainText("Resolution too large: 1");
  await expect(panel(page)).not.toContainText("Failed");
});

test("a full server stops the rest of the queue, until it is retried", async ({
  page,
  kura,
}) => {
  await limitUploads(page, { uploads_per_user: 1 });
  let isFull = true;
  await page.route("**/api/v1/assets?*", (route) =>
    isFull
      ? route.fulfill(refusal(507, "server.storage_full"))
      : route.continue(),
  );
  await open(page, kura);
  await choose(page, await photoFiles(3));
  await expect(panel(page)).toContainText("Server storage full");
  await expect(panel(page)).toContainText("Failed: 3");
  await expect(panel(page)).toContainText("The server's storage is full.");
  isFull = false;
  await panel(page).getByRole("button", { name: "Retry all" }).click();
  await expect(panel(page)).toContainText("Uploaded: 3");
  await expect(panel(page)).not.toContainText("Failed");
});

test("a photo with no date of its own takes the file's", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  const file = await photo("old.jpg");
  await page.evaluate(
    `(() => {
      const bytes = new Uint8Array(${JSON.stringify([...file.buffer])});
      const transfer = new DataTransfer();
      transfer.items.add(new File([bytes], "old.jpg", {
        lastModified: new Date(2023, 4, 6, 12).getTime(),
      }));
      for (const type of ["dragover", "drop"]) {
        document.body.dispatchEvent(new DragEvent(type, {
          dataTransfer: transfer, bubbles: true, cancelable: true,
        }));
      }
    })()`,
  );
  await expect(
    page.getByRole("heading", { name: "Sat, May 6, 2023" }),
  ).toBeVisible();
});

test("the rows of many files are counted, not drawn", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  await page.route("**/api/v1/assets?*", (route) => route.abort());
  await choose(page, await photoFiles(300));
  await expect(panel(page)).toContainText("Failed: 300", {
    timeout: 20_000,
  });
  expect(await panel(page).getByRole("listitem").count()).toBeLessThan(30);
});

test("queued files are listed with their size, and any can be left out", async ({
  page,
  kura,
}) => {
  await limitUploads(page, { uploads_per_user: 1 });
  const held: (() => Promise<void>)[] = [];
  let isHolding = true;
  await page.route("**/api/v1/assets?*", (route) =>
    isHolding ? held.push(() => route.continue()) : route.continue(),
  );
  await open(page, kura);
  await choose(page, await photoFiles(3, "keep"));
  await expect.poll(() => held.length).toBe(1);
  const rows = panel(page).getByRole("listitem").filter({ hasText: "keep-" });
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(2)).toContainText("keep-2.jpg");
  await expect(rows.nth(2)).toContainText(/\d kB/);
  await expect(panel(page)).toContainText(/kB\/s|MB\/s/);

  // One waiting, and the one being sent.
  await panel(page).getByRole("button", { name: "Cancel keep-2.jpg" }).click();
  await panel(page).getByRole("button", { name: "Cancel keep-0.jpg" }).click();
  await expect(rows).toHaveCount(1);
  isHolding = false;
  await Promise.all(held.map((go) => go()));
  await expect(panel(page)).toContainText("Uploads finished");
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(panel(page)).not.toContainText("Failed");
  await expect(thumbnails(page)).toHaveCount(1);
});

test("signing out during an upload aborts it without asking", async ({
  page,
  kura,
}) => {
  await open(page, kura);
  let isAborted = false;
  let dialogs = 0;
  page.on("dialog", (dialog) => {
    dialogs += 1;
    dialog.accept();
  });
  page.on("requestfailed", (request) => {
    isAborted ||= request.url().includes("/api/v1/assets?");
  });
  await page.route("**/api/v1/assets?*", () => {});
  await choose(page, await photoFiles(8));
  await expect(panel(page)).toContainText("Queued: 4");
  await logOut(page);
  await expect(page.getByLabel("User name")).toBeVisible();
  expect(isAborted).toBe(true);
  expect(dialogs).toBe(0);
  await signIn(page);
  await expect(page.getByText("No photos yet")).toBeVisible();
  await expect(panel(page)).toHaveCount(0);
});

test("leaving during an upload asks first", async ({ page, kura }) => {
  await open(page, kura);
  await page.route("**/api/v1/assets?*", () => {});
  await choose(page, [await photo("a.jpg")]);
  await expect(panel(page)).toContainText("Uploading…");
  const dialog = page.waitForEvent("dialog");
  await page.close({ runBeforeUnload: true });
  expect((await dialog).type()).toBe("beforeunload");
  await (await dialog).dismiss();
  await expect(panel(page)).toContainText("Uploading…");
});

test("a lost connection is told, and everything returns with it", async ({
  page,
  kura,
}) => {
  let isDown = false;
  await page.route("**/api/v1/**", (route) =>
    isDown ? route.abort() : route.fallback(),
  );
  // Streams that end at once make the page reconnect.
  await page.route("**/api/v1/events", (route) =>
    isDown
      ? route.abort()
      : route.fulfill({ contentType: "text/event-stream", body: ":\n\n" }),
  );
  await open(page, kura);
  isDown = true;
  const notice = page.getByText("No connection, retrying");
  await expect(notice).toBeVisible({ timeout: 10_000 });
  // Another device uploads meanwhile.
  const upload = await page.request.post(`${kura}/api/v1/assets`, {
    params: { filename: "b.jpg", mtime: "1766224800000" },
    headers: { origin: kura, "content-type": "application/octet-stream" },
    data: (await photo("b.jpg")).buffer,
  });
  expect(upload.status()).toBe(201);
  isDown = false;
  await expect(notice).toHaveCount(0, { timeout: 10_000 });
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 15_000 });
});

test("a thumbnail that failed is tried again when the connection returns", async ({
  page,
  kura,
}) => {
  // Streams that end at once make the page reconnect.
  await page.route("**/api/v1/events", (route) =>
    route.fulfill({ contentType: "text/event-stream", body: ":\n\n" }),
  );
  await open(page, kura);
  let isDown = true;
  await page.route("**/api/v1/assets/*/thumb?*", (route) =>
    isDown ? route.abort() : route.continue(),
  );
  await choose(page, [await photo("a.jpg")]);
  const cell = page.getByRole("main").getByRole("img", { name: /^Photo, / });
  await expect(cell).toBeVisible({ timeout: 15_000 });
  await expect(thumbnails(page)).toHaveCount(0);
  isDown = false;
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 10_000 });
  await expect(thumbnails(page).first()).not.toHaveJSProperty(
    "naturalWidth",
    0,
  );
});

test("new photos above do not move what is seen", async ({ page, kura }) => {
  test.slow();
  await open(page, kura);
  const upload = async (name: string, date: string) => {
    const answer = await page.request.post(`${kura}/api/v1/assets`, {
      params: { filename: name, mtime: String(Date.parse(date)), tz: "UTC" },
      headers: { origin: kura, "content-type": "application/octet-stream" },
      data: (await photo(name)).buffer,
    });
    expect(answer.status()).toBe(201);
  };
  for (let i = 0; i < 60; i += 1) {
    await upload(
      `old-${i}.jpg`,
      `2025-03-${String(28 - Math.floor(i / 3)).padStart(2, "0")}T10:00:00Z`,
    );
  }
  await expect(async () => {
    await page.reload();
    await expect(thumbnails(page).first()).toBeVisible({ timeout: 2_000 });
  }).toPass();
  await page.evaluate("scrollTo(0, 900)");
  await page.waitForTimeout(1500);
  const place = async () => {
    const headers: { day: string; y: number }[] = await page.evaluate(`
      [...document.querySelectorAll("main section h2")].map((header) => ({
        day: header.textContent, y: header.getBoundingClientRect().y,
      }))
    `);
    return headers.filter(({ y }) => y > 100 && y < 600);
  };
  const before = await place();
  expect(before.length).toBeGreaterThan(0);
  let height: number = await page.evaluate(
    "document.documentElement.scrollHeight",
  );
  const expectKept = async () => {
    await expect
      .poll(() => page.evaluate("document.documentElement.scrollHeight"))
      .toBeGreaterThan(height);
    height = await page.evaluate("document.documentElement.scrollHeight");
    await page.waitForTimeout(1500);
    const now = new Map((await place()).map(({ day, y }) => [day, y]));
    for (const { day, y } of before) {
      expect(Math.abs((now.get(day) ?? -1000) - y), day).toBeLessThan(3);
    }
  };
  // In the same month, and in a newer one.
  for (let i = 0; i < 8; i += 1) {
    await upload(`same-${i}.jpg`, "2025-03-30T10:00:00Z");
  }
  await expectKept();
  for (let i = 0; i < 8; i += 1) {
    await upload(`new-${i}.jpg`, "2025-06-30T10:00:00Z");
  }
  await expectKept();
});
