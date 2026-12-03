import { join } from "node:path";
import type { Page } from "@playwright/test";
import { expect, test } from "./instance";
import {
  generate,
  mockEvents,
  mockLibrary,
  openTimeline,
  thumbnails,
} from "./library";

const VIDEOS = join(
  import.meta.dirname,
  "../../../backend/common/tests/corpus/videos",
);

function viewer(page: Page) {
  return page.getByRole("dialog", { name: "Photo viewer" });
}

/** What is on screen in the viewer. */
function slide(page: Page) {
  return viewer(page).locator('[aria-hidden="false"]');
}

function cell(page: Page, id: string) {
  return page.locator(`main a[href="/photos/${id}"]`);
}

async function upload(page: Page, file: string) {
  const chooser = page.waitForEvent("filechooser");
  await page.getByRole("button", { name: "Upload", exact: true }).click();
  await (await chooser).setFiles(join(VIDEOS, file));
  await expect(thumbnails(page)).toHaveCount(1, { timeout: 30_000 });
}

/** A library of videos, each playing the corpus VP9 one. */
async function mockVideos(page: Page, count: number) {
  const months = [{ month: "2025-12", count }];
  await mockLibrary(page, {
    months,
    list: (month) =>
      generate(months, month).map((item) => ({
        ...item,
        type: "video",
        width: 64,
        height: 48,
        duration: 2000,
      })),
  });
  await page.route("**/api/v1/assets/*/original", (route) =>
    route.fulfill({ path: join(VIDEOS, "vp9.mp4"), contentType: "video/mp4" }),
  );
}

test("an uploaded video plays its original, and downloads", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await upload(page, "vp9.mp4");
  await expect(page.locator("main a")).toContainText("0:02");

  await thumbnails(page).click();
  const video = slide(page).locator("video");
  await expect(video).toHaveAttribute(
    "src",
    /^\/api\/v1\/assets\/[0-9a-f-]{36}\/original$/,
  );
  await expect(video).toHaveAttribute("poster", /\/preview\?v=/);
  await expect(video).toHaveAccessibleName(/^Video, /);
  await expect
    .poll(() =>
      video.evaluate((element) => Reflect.get(element, "currentTime")),
    )
    .toBeGreaterThan(0);

  const download = page.waitForEvent("download");
  const button = viewer(page).getByRole("link", { name: "Download" });
  await expect(button).toHaveAttribute("href", /\/original\?download$/);
  await button.click();
  expect((await download).suggestedFilename()).toBe("vp9.mp4");

  await page.keyboard.press("Escape");
  await expect(viewer(page)).toHaveCount(0);
  await expect(page.locator("video")).toHaveCount(0);
});

test("a video the browser cannot play says so, and offers its download", async ({
  page,
  kura,
}) => {
  await openTimeline(page, kura);
  await upload(page, "hevc-quicktime.mov");
  await thumbnails(page).click();
  await expect(
    slide(page).getByText("This browser cannot play this video."),
  ).toBeVisible();
  await expect(slide(page).locator("video")).toHaveCount(0);
  const download = page.waitForEvent("download");
  await slide(page).getByRole("link", { name: "Download" }).click();
  expect((await download).suggestedFilename()).toBe("hevc-quicktime.mov");
});

test("a refused autoplay leaves the play button, with no error", async ({
  page,
  kura,
}) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
  await page.addInitScript({
    content: `
      window.refused = 0;
      HTMLMediaElement.prototype.play = () => {
        window.refused += 1;
        return Promise.reject(new DOMException("refused", "NotAllowedError"));
      };
    `,
  });
  await mockVideos(page, 2);
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const video = slide(page).locator("video");
  await expect.poll(() => page.evaluate("refused")).toBe(1);
  await expect(video).toHaveJSProperty("readyState", 4);
  await expect(video).toHaveJSProperty("paused", true);
  await expect(video).toHaveJSProperty("controls", true);
  await expect(viewer(page).getByText("cannot play")).toHaveCount(0);
  expect(errors).toEqual([]);
});

test("the volume and the mute carry over, and stay on the device", async ({
  page,
  kura,
}) => {
  await mockVideos(page, 3);
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const video = slide(page).locator("video");
  await expect(video).toHaveJSProperty("volume", 1);
  await expect(video).toHaveJSProperty("muted", false);
  await video.evaluate((element) => {
    Object.assign(element, { volume: 0.4, muted: true });
  });

  // The next one was loaded before.
  await page.keyboard.press("ArrowRight");
  await expect(page).toHaveURL(`${kura}/photos/2025-12-1`);
  await expect(
    viewer(page).locator('video[src$="/2025-12-0/original"]'),
  ).toHaveJSProperty("paused", true);
  await expect(video).toHaveJSProperty("volume", 0.4);
  await expect(video).toHaveJSProperty("muted", true);
  await video.evaluate((element) => {
    Object.assign(element, { muted: false });
  });

  await page.reload();
  await expect(video).toHaveJSProperty("volume", 0.4);
  await expect(video).toHaveJSProperty("muted", false);
});

test("a video fills the window, and plays and pauses with Space when focused", async ({
  page,
  kura,
}) => {
  await mockVideos(page, 2);
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const video = slide(page).locator("video");
  await expect(video).toHaveJSProperty("paused", false);
  // 64 by 48, enlarged to the window's height, under the buttons.
  const { width, height } = page.viewportSize() ?? { width: 0, height: 0 };
  expect(await video.boundingBox()).toEqual({
    x: (width - (height * 4) / 3) / 2,
    y: 0,
    width: (height * 4) / 3,
    height,
  });
  await video.click({ position: { x: 32, y: 4 } });
  await expect(video).toBeFocused();
  // It lasts two seconds.
  await video.evaluate((element) => {
    Reflect.apply(Reflect.get(element, "pause"), element, []);
    Object.assign(element, { currentTime: 0 });
  });
  await page.keyboard.press(" ");
  await expect(video).toHaveJSProperty("paused", false);
});

test("a video whose picture cannot be decoded is not a black player", async ({
  page,
  kura,
}) => {
  // As HEVC with AAC is, where the browser decodes only the sound.
  await page.addInitScript({
    content: `
      Object.defineProperty(HTMLVideoElement.prototype, "videoWidth", {
        get: () => 0,
      });
    `,
  });
  await mockVideos(page, 1);
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  await expect(
    slide(page).getByText("This browser cannot play this video."),
  ).toBeVisible();
  await expect(page.locator("video")).toHaveCount(0);
});

test("a video that failed is tried again when the connection returns", async ({
  page,
  kura,
}) => {
  await mockEvents(page);
  await mockVideos(page, 2);
  let isDown = true;
  await page.route("**/api/v1/assets/*/original", (route) =>
    isDown ? route.abort() : route.fallback(),
  );
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const message = "This browser cannot play this video.";
  await expect(slide(page).getByText(message)).toBeVisible();
  isDown = false;
  await page.evaluate('events.dispatchEvent(new Event("error"))');
  const video = slide(page).locator("video");
  await expect(video).toHaveJSProperty("readyState", 4);
  // The one loaded ahead had failed too.
  await expect(viewer(page).getByText(message)).toHaveCount(0);
});

test("the download button follows the asset, even one that failed", async ({
  page,
  kura,
}) => {
  const months = [{ month: "2025-12", count: 2 }];
  await mockLibrary(page, {
    months,
    list: (month) =>
      generate(months, month).map((item, index) =>
        index === 1
          ? { ...item, state: "failed", v: undefined, thumbhash: undefined }
          : item,
      ),
  });
  await openTimeline(page, kura);
  await cell(page, "2025-12-0").click();
  const button = viewer(page).getByRole("link", { name: "Download" });
  await expect(button).toHaveAttribute(
    "href",
    "/api/v1/assets/2025-12-0/original?download",
  );
  await page.keyboard.press("ArrowRight");
  await expect(slide(page).getByText("Could not be processed")).toBeVisible();
  await expect(button).toHaveAttribute(
    "href",
    "/api/v1/assets/2025-12-1/original?download",
  );
});
