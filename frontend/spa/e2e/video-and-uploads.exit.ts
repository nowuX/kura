// The exit tests of 0.2 (design/roadmap.md), against the Compose stack.

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Page } from "@playwright/test";
import { setUpOwner, test } from "./compose";
import { expect } from "./instance";
import { thumbnails } from "./library";

// The corpus video Playwright's Chromium plays.
const VIDEO = join(
  import.meta.dirname,
  "../../../backend/common/tests/corpus/videos/vp9.mp4",
);
const MIB = 1024 * 1024;

test.use({ maxUploadSize: "1MiB" });

function panel(page: Page) {
  return page.getByRole("region", { name: "Uploads" });
}

async function choose(
  page: Page,
  files: { name: string; mimeType: string; buffer: Buffer }[],
) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(files);
}

test("a video plays; a duplicate is already present, and an unsupported or too large file is skipped", async ({
  page,
  stack,
}) => {
  // The video's thumbnail waits for `codec`, which may still be starting.
  test.slow();
  const answers: { name: string; status: number }[] = [];
  page.on("response", (response) => {
    const url = new URL(response.url());
    if (url.pathname === "/api/v1/assets") {
      const name = url.searchParams.get("filename") ?? "";
      answers.push({ name, status: response.status() });
    }
  });
  const ranges: number[] = [];
  page.on("response", (response) => {
    if (response.url().endsWith("/original")) {
      ranges.push(response.status());
    }
  });
  await setUpOwner(page, stack);
  const video = {
    name: "vp9.mp4",
    mimeType: "video/mp4",
    buffer: await readFile(VIDEO),
  };
  await choose(page, [video]);
  await expect(panel(page)).toContainText("Uploaded: 1");
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 30_000 });
  await expect(thumbnails(page)).not.toHaveJSProperty("naturalWidth", 0);
  await expect(page.locator("main a")).toContainText("0:02");
  await panel(page).getByRole("button", { name: "Close" }).click();

  await thumbnails(page).click();
  const viewer = page.getByRole("dialog", { name: "Photo viewer" });
  const player = viewer.locator('[aria-hidden="false"] video');
  await expect(player).toBeVisible();
  await expect(player).toHaveAttribute("poster", /\/preview\?v=/);
  await expect
    .poll(() =>
      player.evaluate(
        (element) =>
          Reflect.get(element, "videoWidth") > 0 &&
          Reflect.get(element, "currentTime") > 0,
        undefined,
        { timeout: 1000 },
      ),
    )
    .toBe(true);
  // The original is served in ranges.
  expect(ranges).toContain(206);
  await page.keyboard.press("Escape");
  await expect(viewer).toHaveCount(0);

  await choose(page, [
    video,
    // A GIF named as a JPEG: `api` reads what it is.
    {
      name: "animation.jpg",
      mimeType: "image/jpeg",
      buffer: Buffer.from("GIF89a\x01\x00\x01\x00\x00\x00\x00;", "latin1"),
    },
    {
      name: "large.jpg",
      mimeType: "image/jpeg",
      buffer: Buffer.alloc(MIB + 1),
    },
  ]);
  await expect(panel(page)).toContainText("Uploads finished");
  await expect(panel(page)).toContainText("Already present: 1");
  await expect(panel(page)).toContainText("Unsupported: 1");
  await expect(panel(page)).toContainText("Too large: 1");
  await expect(panel(page)).not.toContainText("Uploaded");
  await expect(panel(page)).not.toContainText("Failed");
  await expect(thumbnails(page)).toHaveCount(1);
  // The too large one was never sent; the other two in any order.
  expect(answers[0]).toEqual({ name: "vp9.mp4", status: 201 });
  expect(answers.slice(1)).toHaveLength(2);
  expect(answers.slice(1)).toEqual(
    expect.arrayContaining([
      { name: "vp9.mp4", status: 409 },
      { name: "animation.jpg", status: 415 },
    ]),
  );

  // Sent anyway, `api` refuses it too.
  const refused = await page.request.post(
    `${stack.url}/api/v1/assets?filename=large.jpg&mtime=0`,
    {
      headers: {
        origin: stack.url,
        "content-type": "application/octet-stream",
      },
      data: Buffer.alloc(MIB + 1),
    },
  );
  expect(refused.status()).toBe(413);
  expect(await refused.json()).toMatchObject({
    errors: [{ code: "asset.too_large" }],
  });
});
