import { useQueryErrorResetBoundary } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { Centered, Page } from "@/components/centered";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";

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
      <p role="alert">{errorMessage(error)}</p>
      <Button variant="outline" onClick={retry}>
        {m.retry()}
      </Button>
    </Centered>
  );
}

export function FailurePage({ error }: { error: unknown }) {
  return (
    <Page>
      <Failure error={error} />
    </Page>
  );
}
