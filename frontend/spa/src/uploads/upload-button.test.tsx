import { renderToString } from "react-dom/server";
import { expect, test, vi } from "vitest";
import { UploadButton } from "./upload-button";
import type { Uploads } from "./uploads";

vi.mock("@tanstack/react-router", () => ({ useMatch: () => undefined }));

test("the file picker offers HEIC and AVIF by media type and extension", () => {
  const html = renderToString(<UploadButton uploads={{} as Uploads} />);
  const accept = /accept="([^"]*)"/.exec(html)?.[1]?.split(",");
  expect(accept).toEqual(
    expect.arrayContaining([
      ...["image/heic", "image/heif", "image/avif"],
      ...[".heic", ".heif", ".hif", ".avif"],
    ]),
  );
});
