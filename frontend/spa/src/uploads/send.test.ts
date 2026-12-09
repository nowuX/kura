import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { sendFile } from "./send";

class FakeRequest extends EventTarget {
  upload = new EventTarget();
  open = vi.fn();
  setRequestHeader = vi.fn();
  send = vi.fn();
  status = 0;
  responseText = "";
  constructor() {
    super();
    request = this;
  }
  abort() {
    this.dispatchEvent(new Event("abort"));
  }
  answer(status: number, body: string) {
    this.status = status;
    this.responseText = body;
    this.dispatchEvent(new Event("load"));
  }
}

let request: FakeRequest;

beforeEach(() => vi.stubGlobal("XMLHttpRequest", FakeRequest));
afterEach(() => vi.unstubAllGlobals());

function file(name = "a.jpg") {
  return new File(["12345678"], name, { lastModified: 1766224800000 });
}

test("the file is the body, and its name and date go in the address", async () => {
  const sent = file("café + té&1.jpg");
  const { done } = sendFile(sent, () => {});
  const [method, address] = request.open.mock.calls[0] ?? [];
  expect(method).toBe("POST");
  expect(address).toContain(
    "/api/v1/assets?filename=caf%C3%A9%20%2B%20t%C3%A9%261.jpg&mtime=1766224800000&tz=",
  );
  expect(request.send).toHaveBeenCalledExactlyOnceWith(sent);
  request.answer(201, '{"id":"0193","state":"processing"}');
  await expect(done).resolves.toBe("0193");
});

test("an answer that does not tell the asset gives none", async () => {
  const { done } = sendFile(file(), () => {});
  request.answer(201, "<html>A proxy</html>");
  await expect(done).resolves.toBeUndefined();
});

test("the progress is a part of the file", () => {
  const onProgress = vi.fn();
  sendFile(file(), onProgress).done.catch(() => {});
  request.upload.dispatchEvent(
    Object.assign(new Event("progress"), { loaded: 4 }),
  );
  expect(onProgress).toHaveBeenCalledExactlyOnceWith(0.5);
});

test.each([
  [409, '{"errors":[{"code":"asset.duplicate","message":""}]}', 1],
  [401, "", 0],
  [502, "<html>Bad gateway</html>", 0],
])("a %d is an error of the server", async (status, body, entries) => {
  const { done } = sendFile(file(), () => {});
  request.answer(status, body);
  const error = await done.catch((error: unknown) => error);
  expect(error).toMatchObject({ status });
  expect((error as { entries: unknown[] }).entries).toHaveLength(entries);
});

test("no answer, or an abort, is an error with no status", async () => {
  const lost = sendFile(file(), () => {});
  request.dispatchEvent(new Event("error"));
  await expect(lost.done).rejects.toMatchObject({ status: null });
  const aborted = sendFile(file(), () => {});
  aborted.abort();
  await expect(aborted.done).rejects.toMatchObject({ status: null });
});
