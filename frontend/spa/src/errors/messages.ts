import type { ErrorEntry } from "@/api/types.gen";
import { m } from "@/paraglide/messages";
import { ApiError } from "./api-error";

/** The translation of each code `api` answers (design/errors.md). */
const translations = new Map<string, (entry: ErrorEntry) => string>([
  ["request.body_too_large", () => m["error.request.body_too_large"]()],
  ["request.invalid", () => m["error.request.invalid"]()],
  ["request.length_required", () => m["error.request.length_required"]()],
  ["request.origin_invalid", () => m["error.request.origin_invalid"]()],
  [
    "server.internal",
    ({ request_id }) =>
      m["error.server.internal"]({ request_id: request_id ?? "" }),
  ],
  ["server.storage_full", () => m["error.server.storage_full"]()],
  ["setup.invalid_code", () => m["error.setup.invalid_code"]()],
  ["auth.invalid_credentials", () => m["error.auth.invalid_credentials"]()],
  ["auth.busy", () => m["error.auth.busy"]()],
  ["user.name_invalid", () => m["error.user.name_invalid"]()],
  ["user.name_too_long", () => m["error.user.name_too_long"]()],
  ["user.password_too_short", () => m["error.user.password_too_short"]()],
  ["user.password_too_long", () => m["error.user.password_too_long"]()],
  ["asset.empty", () => m["error.asset.empty"]()],
  ["asset.too_large", () => m["error.asset.too_large"]()],
  ["asset.upload_stalled", () => m["error.asset.upload_stalled"]()],
  ["asset.duplicate", () => m["error.asset.duplicate"]()],
  ["asset.duplicate_in_trash", () => m["error.asset.duplicate_in_trash"]()],
  ["asset.unsupported_format", () => m["error.asset.unsupported_format"]()],
  ["asset.too_many_pixels", () => m["error.asset.too_many_pixels"]()],
  ["asset.too_many_uploads", () => m["error.asset.too_many_uploads"]()],
  ["asset.filename_too_long", () => m["error.asset.filename_too_long"]()],
  ["album.name_invalid", () => m["error.album.name_invalid"]()],
  ["album.name_too_long", () => m["error.album.name_too_long"]()],
  ["album.name_taken", () => m["error.album.name_taken"]()],
  ["album.limit_reached", () => m["error.album.limit_reached"]()],
]);

/** One entry in the UI language; an unknown code shows the generic message. */
export function entryMessage(entry: ErrorEntry): string {
  const translate = translations.get(entry.code);
  return translate
    ? translate(entry)
    : m["error.unknown_code"]({ code: entry.code });
}

/** What `api` reported for one field of a form, in the UI language. */
export function fieldMessage(
  error: unknown,
  field: string,
): string | undefined {
  if (!(error instanceof ApiError)) {
    return undefined;
  }
  const entry = error.entries.find((entry) => entry.field === field);
  return entry && entryMessage(entry);
}

/** What to show for anything thrown by a request or while drawing a screen. */
export function errorMessage(error: unknown): string {
  if (!(error instanceof ApiError)) {
    return m["error.unknown"]();
  }
  if (error.status === null) {
    return m["error.no_connection"]();
  }
  const [entry] = error.entries;
  if (entry) {
    return entryMessage(entry);
  }
  // Without a code, a proxy's own limit.
  return error.status === 429 ? m["error.auth.busy"]() : m["error.unknown"]();
}
