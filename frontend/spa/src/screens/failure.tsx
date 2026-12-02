import { useQueryErrorResetBoundary } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { Centered } from "@/components/centered";
import { ErrorNotice } from "@/components/error-notice";

/** A screen that could not be loaded or drawn. */
export function Failure({ error }: { error: unknown }) {
  const router = useRouter();
  const queries = useQueryErrorResetBoundary();
  const retry = () => {
    // Without it a failed query would throw the same error again.
    queries.reset();
    return router.invalidate();
  };
  return (
    <Centered>
      <ErrorNotice error={error} onRetry={retry} />
    </Centered>
  );
}
