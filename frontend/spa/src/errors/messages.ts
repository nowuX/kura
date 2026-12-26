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
  [
    "auth.too_many_attempts",
    (entry) =>
      waitMessage(
        entry,
        m["error.auth.too_many_attempts.seconds"],
        m["error.auth.too_many_attempts.minutes"],
      ),
  ],
  ["auth.locked", (entry) => waitMessage(entry, null, m["error.auth.locked"])],
  ["auth.busy", () => m["error.auth.busy"]()],
  ["auth.wrong_password", () => m["error.auth.wrong_password"]()],
  ["token.limit_reached", () => m["error.token.limit_reached"]()],
  ["token.name_invalid", () => m["error.token.name_invalid"]()],
  ["token.name_too_long", () => m["error.token.name_too_long"]()],
  ["user.name_taken", () => m["error.user.name_taken"]()],
  ["user.name_invalid", () => m["error.user.name_invalid"]()],
  ["user.name_too_long", () => m["error.user.name_too_long"]()],
  ["user.password_too_short", () => m["error.user.password_too_short"]()],
  ["user.password_too_long", () => m["error.user.password_too_long"]()],
  ["user.password_unchanged", () => m["error.user.password_unchanged"]()],
  ["user.owner_only", () => m["error.user.owner_only"]()],
  ["user.deleting", () => m["error.user.deleting"]()],
  ["asset.empty", () => m["error.asset.empty"]()],
  ["asset.too_large", () => m["error.asset.too_large"]()],
  ["asset.upload_stalled", () => m["error.asset.upload_stalled"]()],
  ["asset.duplicate", () => m["error.asset.duplicate"]()],
  ["asset.duplicate_in_trash", () => m["error.asset.duplicate_in_trash"]()],
  ["asset.unsupported_format", () => m["error.asset.unsupported_format"]()],
  ["asset.too_many_pixels", () => m["error.asset.too_many_pixels"]()],
  ["asset.too_many_uploads", () => m["error.asset.too_many_uploads"]()],
  ["asset.filename_too_long", () => m["error.asset.filename_too_long"]()],
  ["asset.hash_mismatch", () => m["error.asset.hash_mismatch"]()],
  ["album.name_invalid", () => m["error.album.name_invalid"]()],
  ["album.name_too_long", () => m["error.album.name_too_long"]()],
  ["album.name_taken", () => m["error.album.name_taken"]()],
  ["album.limit_reached", () => m["error.album.limit_reached"]()],
]);

/**
 * How long to wait, in seconds under a minute and then in minutes, rounded up;
 * always in minutes without `inSeconds`.
 */
function waitMessage(
  { retry_after }: ErrorEntry,
  inSeconds: ((inputs: { count: number }) => string) | null,
  inMinutes: (inputs: { count: number }) => string,
): string {
  if (typeof retry_after !== "number") {
    return m["error.auth.busy"]();
  }
  return inSeconds && retry_after < 60
    ? inSeconds({ count: retry_after })
    : inMinutes({ count: Math.ceil(retry_after / 60) });
}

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

/**
 * What to show when an action that asks for the user's password fails: its
 * waits and locks are not those of the sign-in (design/frontend-screens.md).
 */
export function reauthenticationMessage(error: unknown): string {
  const entry = error instanceof ApiError ? error.entries[0] : undefined;
  return entry?.code === "auth.too_many_attempts" ||
    entry?.code === "auth.locked"
    ? waitMessage(
        entry,
        m["error.wrong_passwords.seconds"],
        m["error.wrong_passwords.minutes"],
      )
    : errorMessage(error);
}
