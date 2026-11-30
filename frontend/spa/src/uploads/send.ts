import { toApiError } from "@/errors/api-error";

/** Sends a file; `done` rejects with an `ApiError`. */
export type SendFile = (
  file: File,
  onProgress: (progress: number) => void,
) => { done: Promise<void>; abort: () => void };

/** With `XMLHttpRequest`, the only way to know the progress. */
export const sendFile: SendFile = (file, onProgress) => {
  const request = new XMLHttpRequest();
  const done = new Promise<void>((resolve, reject) => {
    request.upload.addEventListener("progress", ({ loaded }) => {
      onProgress(file.size > 0 ? Math.min(loaded / file.size, 1) : 1);
    });
    request.addEventListener("load", () => {
      if (request.status === 201) {
        resolve();
      } else {
        const { status } = request;
        reject(toApiError(parse(request.responseText), { status }));
      }
    });
    const onNoAnswer = () => reject(toApiError(undefined));
    request.addEventListener("error", onNoAnswer);
    request.addEventListener("abort", onNoAnswer);
    request.open("POST", uploadAddress(file));
    request.setRequestHeader("content-type", "application/octet-stream");
    request.send(file);
  });
  return { done, abort: () => request.abort() };
};

function uploadAddress(file: File): string {
  const { timeZone } = Intl.DateTimeFormat().resolvedOptions();
  const parameters = Object.entries({
    filename: file.name,
    mtime: String(file.lastModified),
    ...(timeZone ? { tz: timeZone } : {}),
  }).map(([name, value]) => `${name}=${encodeURIComponent(value)}`);
  return `/api/v1/assets?${parameters.join("&")}`;
}

function parse(body: string): unknown {
  try {
    return JSON.parse(body);
  } catch {
    // A proxy's page.
    return undefined;
  }
}
