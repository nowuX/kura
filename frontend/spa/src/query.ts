import { QueryClient } from "@tanstack/react-query";
import { client } from "@/api/client.gen";
import { ApiError, isUnauthorized, toApiError } from "./errors/api-error";

const MAX_RETRIES = 3;

declare module "@tanstack/react-query" {
  interface Register {
    defaultError: ApiError;
  }
}

/**
 * Makes every failed request throw an `ApiError`. `onUnauthorized` hears of
 * each one `api` refused for want of a valid session.
 */
export function configureApi(onUnauthorized: () => void) {
  client.interceptors.error.clear();
  client.interceptors.error.use((thrown, response) => {
    const error = toApiError(thrown, response);
    if (isUnauthorized(error)) {
      onUnauthorized();
    }
    return error;
  });
}

/** Whether a failed query is worth repeating: not when `api` refused it. */
export function shouldRetry(failures: number, error: unknown): boolean {
  const refused =
    error instanceof ApiError && error.status !== null && error.status < 500;
  return !refused && failures < MAX_RETRIES;
}

export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: shouldRetry,
        // Events say what to refetch (design/events.md).
        staleTime: Number.POSITIVE_INFINITY,
        // `api` is often on the same network, with no internet.
        networkMode: "always",
      },
      mutations: { networkMode: "always" },
    },
  });
}
