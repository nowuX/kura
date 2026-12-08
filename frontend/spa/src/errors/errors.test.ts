import { afterEach, expect, test, vi } from "vitest";
import { me } from "@/api/sdk.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { configureApi } from "../query";
import { ApiError } from "./api-error";
import { entryMessage, errorMessage } from "./messages";

const onUnauthorized = vi.fn();

overwriteGetLocale(() => "en");
afterEach(() => {
  overwriteGetLocale(() => "en");
  onUnauthorized.mockClear();
});

/** What a screen receives when `api` gives this answer. */
async function failure(answer: () => Promise<Response>) {
  configureApi(onUnauthorized);
  const options = { baseUrl: "https://photos.example.com", fetch: answer };
  return me({ ...options, throwOnError: true }).then(
    () => undefined,
    (error: unknown) => error,
  );
}

test("the code of the answer is translated", async () => {
  const body = { errors: [{ code: "auth.busy", message: "busy" }] };
  const error = await failure(async () => Response.json(body, { status: 429 }));
  expect(error).toBeInstanceOf(ApiError);
  expect(error).toMatchObject({ status: 429, entries: body.errors });
  expect(errorMessage(error)).toBe("Too many attempts, wait a moment.");
  overwriteGetLocale(() => "es");
  expect(errorMessage(error)).toBe("Demasiados intentos, espera un momento.");
});

test.each([
  "server.storage_full",
  "asset.too_large",
  "asset.too_many_pixels",
  "asset.too_many_uploads",
  "asset.upload_stalled",
])("the upload code %s is translated in every language", (code) => {
  for (const locale of ["en", "es"] as const) {
    overwriteGetLocale(() => locale);
    expect(entryMessage({ code, message: "" })).not.toContain(code);
  }
});

test.each([
  "album.name_invalid",
  "album.name_too_long",
  "album.name_taken",
  "album.limit_reached",
])("the album code %s is translated in every language", (code) => {
  for (const locale of ["en", "es"] as const) {
    overwriteGetLocale(() => locale);
    expect(entryMessage({ code, message: "" })).not.toContain(code);
  }
});

test("an internal error shows its reference", () => {
  const entry = { code: "server.internal", message: "", request_id: "0193" };
  expect(entryMessage(entry)).toContain("0193");
});

test.each(["asset.not_yet_known", "toString"])(
  "the unknown code %s shows the generic message with the code",
  (code) => {
    expect(entryMessage({ code, message: "" })).toBe(
      `Something went wrong (${code}). Try again.`,
    );
  },
);

test.each([
  ["no body", "", 401],
  ["the page of a proxy", "<html>Bad gateway</html>", 502],
  ["JSON of something else", '{"errors":"many"}', 500],
  ["entries of something else", '{"errors":[null,{"code":1}]}', 500],
  ["a bare string", '"no"', 500],
])("an answer with %s has no code", async (_, body, status) => {
  const error = await failure(async () => new Response(body, { status }));
  expect(error).toMatchObject({ status, entries: [] });
  expect(errorMessage(error)).toBe("Something went wrong. Try again.");
});

test("no answer says there is no connection", async () => {
  const error = await failure(() => Promise.reject(new TypeError("failed")));
  expect(error).toMatchObject({ status: null });
  expect(errorMessage(error)).toBe("Could not reach the server.");
});

test("a canceled request is not an error of the server", async () => {
  const canceled = new DOMException("canceled", "AbortError");
  expect(await failure(() => Promise.reject(canceled))).toBe(canceled);
});

test("anything else thrown shows the generic message", () => {
  expect(errorMessage(new Error("bug"))).toBe(
    "Something went wrong. Try again.",
  );
});

test("a 429 without a code is the limit of a proxy", async () => {
  const error = await failure(async () => new Response("", { status: 429 }));
  expect(errorMessage(error)).toBe("Too many attempts, wait a moment.");
});

test("only a 401 without a code means there is no session", async () => {
  await failure(async () => new Response("", { status: 401 }));
  expect(onUnauthorized).toHaveBeenCalledOnce();
  const errors = [{ code: "auth.invalid_credentials", message: "" }];
  await failure(async () => Response.json({ errors }, { status: 401 }));
  await failure(async () => new Response("", { status: 404 }));
  await failure(() => Promise.reject(new TypeError("failed")));
  expect(onUnauthorized).toHaveBeenCalledOnce();
});
