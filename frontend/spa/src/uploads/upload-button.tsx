import { useMatch } from "@tanstack/react-router";
import { Upload } from "lucide-react";
import { useRef } from "react";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";
import type { Uploads } from "./uploads";

/**
 * The supported formats (design/ingest.md), by MIME type and extension. An iPhone
 * sends a HEIC as it is only where the list has it, and else a JPEG made from it.
 */
const ACCEPT = [
  "image/jpeg",
  "image/png",
  "image/webp",
  "image/heic",
  "image/heif",
  "image/avif",
  "video/mp4",
  "video/quicktime",
  ".jpg",
  ".jpeg",
  ".jpe",
  ".jfif",
  ".png",
  ".webp",
  ".heic",
  ".heif",
  ".hif",
  ".avif",
  ".mp4",
  ".m4v",
  ".mov",
].join(",");

/** On an album's page its files also go into the album (design/frontend-grid.md). */
export function UploadButton({ uploads }: { uploads: Uploads }) {
  const input = useRef<HTMLInputElement>(null);
  const album = useMatch({
    from: "/shell/albums/$albumId/page",
    shouldThrow: false,
  })?.params.albumId;
  return (
    <>
      <Button onClick={() => input.current?.click()}>
        <Upload aria-hidden />
        {m.upload()}
      </Button>
      <input
        ref={input}
        type="file"
        multiple
        accept={ACCEPT}
        hidden
        onChange={({ currentTarget }) => {
          uploads.add([...(currentTarget.files ?? [])], album);
          // So the same files can be chosen again.
          currentTarget.value = "";
        }}
      />
    </>
  );
}
