import type { ErrorEntry } from "@/api/types.gen";

/** A request that did not succeed. */
export class ApiError extends Error {
  /** The HTTP status; `null` when no answer arrived. */
  readonly status: number | null;
  /** What `api` reported; empty for an answer without a code. */
  readonly entries: readonly ErrorEntry[];

  constructor(status: number | null, entries: readonly ErrorEntry[]) {
    super(entries[0]?.message ?? `request failed (${status ?? "no answer"})`);
    this.name = "ApiError";
    this.status = status;
    this.entries = entries;
  }
}

/** Whether there is no valid session; a wrong password has a code. */
export function isUnauthorized(error: unknown): boolean {
  return (
    error instanceof ApiError &&
    error.status === 401 &&
    error.entries.length === 0
  );
}

/**
 * What the client throws in place of `thrown`: the parsed body of an error
 * answer, or why no answer arrived. A canceled request stays as it is.
 */
export function toApiError(
  thrown: unknown,
  response?: { status: number },
): unknown {
  const isCanceled =
    thrown instanceof DOMException && thrown.name === "AbortError";
  if (isCanceled || thrown instanceof ApiError) {
    return thrown;
  }
  return new ApiError(response?.status ?? null, entriesOf(thrown));
}

/** The entries of an error body; a proxy's answer has none. */
function entriesOf(body: unknown): ErrorEntry[] {
  if (typeof body !== "object" || body === null || !("errors" in body)) {
    return [];
  }
  return Array.isArray(body.errors) ? body.errors.filter(isEntry) : [];
}

function isEntry(value: unknown): value is ErrorEntry {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    typeof value.code === "string"
  );
}
