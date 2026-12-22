import { afterEach, expect, test, vi } from "vitest";
import { me } from "@/api/sdk.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { configureApi } from "../query";
import { ApiError } from "./api-error";
import {
  entryMessage,
  errorMessage,
  reauthenticationMessage,
} from "./messages";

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

test.each([
  "auth.wrong_password",
  "token.limit_reached",
  "token.name_invalid",
  "token.name_too_long",
  "user.name_taken",
  "user.password_unchanged",
  "user.owner_only",
  "user.deleting",
])("the account code %s is translated in every language", (code) => {
  for (const locale of ["en", "es"] as const) {
    overwriteGetLocale(() => locale);
    expect(entryMessage({ code, message: "" })).not.toContain(code);
  }
});

test.each([
  ["auth.too_many_attempts", 1, "Try again in 1 second.", "1 second."],
  ["auth.too_many_attempts", 59, "Try again in 59 seconds.", "59 seconds."],
  ["auth.too_many_attempts", 60, "Try again in 1 minute.", "1 minute."],
  ["auth.too_many_attempts", 61, "Try again in 2 minutes.", "2 minutes."],
  ["auth.locked", 900, "Try again in 15 minutes, or ask", "15 minutes."],
  ["auth.locked", 20, "Try again in 1 minute, or ask", "20 seconds."],
])(
  "%s with %i s left says how long, at the sign-in and for the password",
  (code, retry_after, signIn, password) => {
    const entry = { code, message: "", retry_after };
    const error = new ApiError(429, [entry]);
    expect(errorMessage(error)).toContain(signIn);
    expect(reauthenticationMessage(error)).toBe(
      `Too many wrong passwords. Try again in ${password}`,
    );
  },
);

test("a wait of unknown length asks to wait a moment", () => {
  const entry = { code: "auth.too_many_attempts", message: "" };
  expect(entryMessage(entry)).toBe("Too many attempts, wait a moment.");
});

test("any other failure of a password action is told as usual", () => {
  const busy = new ApiError(429, [{ code: "auth.busy", message: "" }]);
  expect(reauthenticationMessage(busy)).toBe(errorMessage(busy));
  const offline = new ApiError(null, []);
  expect(reauthenticationMessage(offline)).toBe("Could not reach the server.");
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
