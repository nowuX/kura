import { renderToString } from "react-dom/server";
import { beforeEach, expect, test, vi } from "vitest";
import type { Asset } from "@/api/types.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { Thumbnail } from "./thumbnail";

vi.mock("@/preferences/language", () => ({
  currentFormatLocale: () => "en-US",
}));

const THUMBHASH = "3OcRJYB4d3h/iIeHeEh3eIhw+j3A";

beforeEach(() => overwriteGetLocale(() => "en"));

function draw(asset: Partial<Asset>): string {
  return renderToString(
    <Thumbnail
      asset={{
        id: "0193",
        captured_at: "2026-09-22T10:00:00.000",
        width: 3,
        height: 2,
        type: "photo",
        state: "ready",
        ...asset,
      }}
    />,
  );
}

test("a ready photo is an image over its ThumbHash", () => {
  const html = draw({ thumbhash: THUMBHASH, v: "k3" });
  expect(html).toContain('src="/api/v1/assets/0193/thumb?v=k3"');
  expect(html).toMatch(/alt="Photo, September 22, 2026 at 10:00\sAM"/);
  expect(html).toContain("background-image:url(data:image/png;base64,");
});

test("what is not a ThumbHash leaves a plain background", () => {
  expect(draw({ thumbhash: "**" })).not.toContain("background-image");
  expect(draw({})).not.toContain("background-image");
});

test("a photo with no thumbnail shows its state", () => {
  const processing = draw({ state: "processing" });
  expect(processing).toContain('aria-label="Processing"');
  expect(processing).not.toContain("<img");
  const failed = draw({ state: "failed" });
  expect(failed).toContain('aria-label="Could not be processed"');
  expect(failed).not.toContain("<img");
});

test("a video has a play badge, with its duration when known", () => {
  const html = draw({ type: "video", duration: 83_400, v: "k3" });
  expect(html).toMatch(/alt="Video, September 22, 2026 at 10:00\sAM"/);
  expect(html).toContain("1:23</span>");
  expect(draw({ type: "video", state: "failed" })).toContain("lucide-play");
  expect(draw({ type: "video" })).not.toMatch(/\d:\d\d<\/span>/);
  expect(draw({ v: "k3" })).not.toContain("lucide-play");
});
