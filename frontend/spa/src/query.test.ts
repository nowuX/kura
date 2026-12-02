import { expect, test } from "vitest";
import { ApiError } from "./errors/api-error";
import { shouldRetry } from "./query";

test("a query is repeated when the server failed or did not answer", () => {
  for (const status of [null, 500, 503]) {
    expect(shouldRetry(0, new ApiError(status, []))).toBe(true);
    expect(shouldRetry(2, new ApiError(status, []))).toBe(true);
    expect(shouldRetry(3, new ApiError(status, []))).toBe(false);
  }
});

test("a query that was refused is not repeated", () => {
  for (const status of [400, 401, 404, 429]) {
    expect(shouldRetry(0, new ApiError(status, []))).toBe(false);
  }
});
